// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Built-in Model Context Protocol (MCP) server exposed over both `stdio` (`cinegraph mcp`) and HTTP (`POST /mcp`).

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tracing::error;

use crate::api::AppState;
use crate::canons::{get_canon_detail, summarize_canons};
use crate::db::library::parse_valid_imdb_id;
use crate::db::movies::{BrowseFilter, SortBy};
use crate::engine::calibration::{
    build_following_feed, extract_anti_critics, get_cached_critic_state,
    pick_next_calibration_movie,
};
use crate::engine::genome::compute_taste_genome;
use crate::engine::scoring::ScoringWeights;
use crate::engine::thread::{ThreadQuery, ThreadWeights, pull_the_thread};
use crate::engine::tonight::{TonightQuery, TonightScope, TonightTone, pick_tonight_movies};
use crate::engine::transfers::audit_library_transfers;

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

enum ToolError {
    User(String),
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for ToolError {
    fn from(value: anyhow::Error) -> Self {
        Self::Internal(value)
    }
}

impl From<tokio::task::JoinError> for ToolError {
    fn from(value: tokio::task::JoinError) -> Self {
        Self::Internal(anyhow::anyhow!("task failed: {value}"))
    }
}

impl From<serde_json::Error> for ToolError {
    fn from(value: serde_json::Error) -> Self {
        Self::Internal(anyhow::anyhow!("json serialization failed: {value}"))
    }
}

fn opt_finite_f64(args: &Value, key: &str) -> Result<Option<f64>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64() {
            Some(f) if f.is_finite() => Ok(Some(f)),
            _ => Err(ToolError::User(format!(
                "argument '{key}' must be a finite number"
            ))),
        },
    }
}

fn opt_i32(args: &Value, key: &str) -> Result<Option<i32>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_i64().and_then(|n| i32::try_from(n).ok()) {
            Some(n) => Ok(Some(n)),
            None => Err(ToolError::User(format!(
                "argument '{key}' must be a 32-bit integer"
            ))),
        },
    }
}

#[derive(Debug, Deserialize)]
pub struct JsonRpcRequest {
    #[allow(dead_code)]
    pub jsonrpc: Option<String>,
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: &'static str,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
}

impl JsonRpcResponse {
    fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    fn err(id: Value, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
            }),
        }
    }
}

/// HTTP MCP endpoint (`POST /mcp`).
pub async fn http_handler(
    State(state): State<AppState>,
    Json(req): Json<JsonRpcRequest>,
) -> Response {
    match handle_rpc(&state, req).await {
        Some(resp) => (StatusCode::OK, Json(resp)).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// Stdio MCP server loop (`cinegraph mcp`). Reads newline-delimited JSON-RPC on stdin
/// and writes pure JSON-RPC responses on stdout.
pub async fn run_stdio(state: AppState) -> anyhow::Result<()> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<JsonRpcRequest>(trimmed) {
            Ok(req) => handle_rpc(&state, req).await,
            Err(err) => Some(JsonRpcResponse::err(
                Value::Null,
                -32700,
                format!("Parse error: {err}"),
            )),
        };

        if let Some(reply) = resp {
            let mut encoded = serde_json::to_string(&reply)?;
            encoded.push('\n');
            stdout.write_all(encoded.as_bytes()).await?;
            stdout.flush().await?;
        }
    }

    Ok(())
}

pub async fn handle_rpc(state: &AppState, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
    // JSON-RPC notifications have no `id` and expect no response.
    let id = req.id?;

    match req.method.as_str() {
        "initialize" => Some(JsonRpcResponse::ok(
            id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "cinegraph",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        )),
        "ping" => Some(JsonRpcResponse::ok(id, json!({}))),
        "tools/list" => Some(JsonRpcResponse::ok(
            id,
            json!({ "tools": tool_definitions() }),
        )),
        "tools/call" => {
            let name = req.params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            match call_tool(state, name, &args).await {
                Ok(payload) => Some(JsonRpcResponse::ok(
                    id,
                    json!({
                        "content": [{
                            "type": "text",
                            "text": serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into())
                        }]
                    }),
                )),
                Err(ToolError::User(msg)) => Some(JsonRpcResponse::ok(
                    id,
                    json!({
                        "isError": true,
                        "content": [{
                            "type": "text",
                            "text": format!("Tool '{name}' failed: {msg}")
                        }]
                    }),
                )),
                Err(ToolError::Internal(err)) => {
                    error!(tool = name, error = %format!("{err:#}"), "MCP tool internal error");
                    Some(JsonRpcResponse::ok(
                        id,
                        json!({
                            "isError": true,
                            "content": [{
                                "type": "text",
                                "text": format!("Tool '{name}' failed due to an internal error")
                            }]
                        }),
                    ))
                }
            }
        }
        other => Some(JsonRpcResponse::err(
            id,
            -32601,
            format!("Method not found: {other}"),
        )),
    }
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "discover_movies",
            "description": "Search and rank movies with configurable Bayesian multi-source weights and real boolean library filters (not_in_library, missing_not_downloading, unwatched).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "q": { "type": "string", "description": "FTS5 title/credits search query" },
                    "genre": { "type": "string" },
                    "year_min": { "type": "integer" },
                    "year_max": { "type": "integer" },
                    "min_votes": { "type": "integer" },
                    "min_score": { "type": "number" },
                    "balance": { "type": "number", "description": "0.0 = 100% audience, 1.0 = 100% critic" },
                    "serendipity": { "type": "number", "description": "Anti-popularity gem dial alpha in [0.0, 1.5]" },
                    "not_in_library": { "type": "boolean" },
                    "in_library": { "type": "boolean" },
                    "missing_not_downloading": { "type": "boolean" },
                    "unwatched": { "type": "boolean" },
                    "limit": { "type": "integer", "default": 20 }
                }
            }
        },
        {
            "name": "pull_the_thread",
            "description": "Deterministic 6-edge film graph traversal from a seed movie across director, cinematographer (DP), composer, writer/top cast, DNA (keywords + genres + Jellyfin custom tags), and critic co-endorsement.",
            "inputSchema": {
                "type": "object",
                "required": ["imdb_id"],
                "properties": {
                    "imdb_id": { "type": "string", "description": "Seed movie IMDb ID (e.g. tt1856101)" },
                    "hide_owned": { "type": "boolean", "default": false },
                    "only_unwatched": { "type": "boolean", "default": false },
                    "bridge_mode": { "type": "boolean", "default": false, "description": "2-hop Bridge/Stretch filter-bubble breaker" },
                    "limit": { "type": "integer", "default": 12 }
                }
            }
        },
        {
            "name": "get_movie_detail",
            "description": "Returns full movie metadata, credits (director, DP, composer, writers, cast), keywords, multi-source ratings, critic polarization stats, and live library state.",
            "inputSchema": {
                "type": "object",
                "required": ["imdb_id"],
                "properties": {
                    "imdb_id": { "type": "string" }
                }
            }
        },
        {
            "name": "calibration_status",
            "description": "Returns Top-K matched critics via Z-score shrinkage Pearson correlation and the next Watched-First active-learning calibration movie.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "min_critics": { "type": "integer", "default": 20 }
                }
            }
        },
        {
            "name": "following_feed",
            "description": "Returns personalized Following feed of films endorsed (>=80) by your Top-K matched critics, ranked by personalized predicted score y_hat.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "min_critic_score": { "type": "number", "default": 80.0 },
                    "not_in_library": { "type": "boolean", "default": false },
                    "unwatched": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "default": 20 }
                }
            }
        },
        {
            "name": "library_diff",
            "description": "Returns library stats plus top missing-not-downloading films and top unwatched library films.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "default": 15 }
                }
            }
        },
        {
            "name": "taste_genome",
            "description": "Returns the inspectable TF-IDF Taste Genome, Filmography Completion Gaps, Blindspot Radar, and hidden-gem discoveries.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "serendipity": { "type": "number", "default": 0.35 },
                    "limit": { "type": "integer", "default": 15 }
                }
            }
        },
        {
            "name": "tonight_picker",
            "description": "Deterministic 10 PM Tonight Picker returning 3 explained picks with plain-English receipts over Unwatched Library or Discover.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string", "enum": ["library_unwatched", "discover"], "default": "library_unwatched" },
                    "max_runtime_min": { "type": "integer" },
                    "tone": { "type": "string", "enum": ["any", "tense_bleak", "hypnotic_vibes", "kinetic_fun"], "default": "any" },
                    "serendipity": { "type": "number", "default": 0.25 },
                    "offset": { "type": "integer", "default": 0 }
                }
            }
        },
        {
            "name": "canon_progress",
            "description": "Returns Owned % and Watched % across bundled & drop-in Craft & Festival Canon Packs (Oscars, Cannes, Venice, Berlin, Criterion, Sight & Sound, Movements), or full entries for a specific pack_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pack_id": { "type": "string", "description": "Optional specific canon pack ID for full entry details" }
                }
            }
        },
        {
            "name": "get_transfer_guide",
            "description": "Returns the verified Transfer & Edition Guide entry for a movie (4K reference vs botched 4K DNR warning, HDR/Dolby Vision, Atmos/original mix, mandatory cut/edition traps, IMAX switching ratio, native 3D verdict), or lists/filters transfer guide entries when imdb_id is omitted.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "imdb_id": { "type": "string", "description": "Optional IMDb ID (e.g. tt0103064) for a single film verdict" },
                    "video_tier": { "type": "string", "enum": ["4k_reference", "4k_worth_it", "upscale_2k_di_great_hdr", "4k_botched_stay_1080p", "1080p_best_available"] },
                    "has_edition_trap": { "type": "boolean", "default": false },
                    "in_library": { "type": "boolean", "default": false },
                    "search": { "type": "string" }
                }
            }
        },
        {
            "name": "audit_library_transfers",
            "description": "Deterministically audits owned/monitored Radarr/Scryer/media-server library movies against the Transfer & Edition Guide, flagging botched 4K files/profiles, edition/cut mismatches, 4K reference upgrades, and audio/HDR/IMAX notes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "flag": { "type": "string", "enum": ["botched_4k", "edition_mismatch", "upgrade_worthy", "audio_or_hdr_note"], "description": "Optional filter to a single audit flag category" }
                }
            }
        }
    ])
}

async fn call_tool(state: &AppState, name: &str, args: &Value) -> Result<Value, ToolError> {
    let cfg = state.config();
    let db = state.db.clone();
    let scoring = cfg.scoring.clone();
    let jf_url = cfg.jellyfin.effective_public_url();

    match name {
        "discover_movies" => {
            let balance = opt_finite_f64(args, "balance")?;
            let min_score = opt_finite_f64(args, "min_score")?;
            let serendipity = opt_finite_f64(args, "serendipity")?
                .unwrap_or(0.0)
                .clamp(0.0, 1.5);
            let year_min = opt_i32(args, "year_min")?;
            let year_max = opt_i32(args, "year_max")?;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(20)
                .clamp(1, 250) as usize;

            let weights = ScoringWeights::resolve(&scoring, balance, None, None, None, None, None);
            let filter = BrowseFilter {
                search: args
                    .get("q")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
                genre: args
                    .get("genre")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
                year_min,
                year_max,
                min_votes: args.get("min_votes").and_then(Value::as_i64),
                min_score,
                not_in_library: args
                    .get("not_in_library")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                in_library: args
                    .get("in_library")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                missing_not_downloading: args
                    .get("missing_not_downloading")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                unwatched: args
                    .get("unwatched")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                sort_by: SortBy::Composite,
                serendipity,
                limit,
                offset: 0,
                weights,
                imdb_prior_votes: scoring.imdb_prior_votes,
                tmdb_prior_votes: scoring.tmdb_prior_votes,
                global_mean: scoring.global_mean,
                ..Default::default()
            };

            let res =
                tokio::task::spawn_blocking(move || db.browse_movies(&filter, jf_url.as_deref()))
                    .await??;
            Ok(serde_json::to_value(res)?)
        }
        "pull_the_thread" => {
            let imdb_id = args
                .get("imdb_id")
                .and_then(Value::as_str)
                .and_then(parse_valid_imdb_id)
                .ok_or_else(|| {
                    ToolError::User("valid imdb_id (ttNNNNNNN) is required".to_string())
                })?;

            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(12)
                .clamp(1, 30) as usize;
            let query = ThreadQuery {
                weights: ThreadWeights::default(),
                hide_owned: args
                    .get("hide_owned")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                only_unwatched: args
                    .get("only_unwatched")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                bridge_mode: args
                    .get("bridge_mode")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                limit,
            };

            let res = tokio::task::spawn_blocking(move || {
                pull_the_thread(&db, &imdb_id, &query, &scoring, jf_url.as_deref())
            })
            .await??;

            match res {
                Some(t) => Ok(serde_json::to_value(t)?),
                None => Err(ToolError::User("seed movie not found".to_string())),
            }
        }
        "get_movie_detail" => {
            let imdb_id = args
                .get("imdb_id")
                .and_then(Value::as_str)
                .and_then(parse_valid_imdb_id)
                .ok_or_else(|| {
                    ToolError::User("valid imdb_id (ttNNNNNNN) is required".to_string())
                })?;

            let detail = tokio::task::spawn_blocking(move || {
                db.get_movie_detail(&imdb_id, &scoring, jf_url.as_deref())
            })
            .await??;

            match detail {
                Some(d) => Ok(serde_json::to_value(d)?),
                None => Err(ToolError::User("movie not found".to_string())),
            }
        }
        "calibration_status" => {
            let min_critics = args
                .get("min_critics")
                .and_then(Value::as_i64)
                .unwrap_or(20)
                .max(2);
            let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let cached = get_cached_critic_state(&db)?;
                let ratings = db.list_user_ratings()?;
                let anti = extract_anti_critics(&cached.matched);
                let next_pick = pick_next_calibration_movie(&db, min_critics)?;
                Ok(json!({
                    "user_mean": cached.user_mean,
                    "user_stddev": cached.user_std,
                    "rated_count": ratings.iter().filter(|r| !r.skipped && r.score_0_100.is_some()).count(),
                    "top_critics": cached.matched.iter().take(15).cloned().collect::<Vec<_>>(),
                    "anti_critics": anti.into_iter().take(10).collect::<Vec<_>>(),
                    "next_pick": next_pick,
                }))
            })
            .await??;
            Ok(res)
        }
        "following_feed" => {
            let min_score = opt_finite_f64(args, "min_critic_score")?
                .unwrap_or(80.0)
                .clamp(0.0, 100.0);
            let not_in_library = args
                .get("not_in_library")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let unwatched = args
                .get("unwatched")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(20)
                .clamp(1, 200) as usize;

            let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let (matched, items) = build_following_feed(
                    &db,
                    min_score,
                    not_in_library,
                    unwatched,
                    limit,
                    jf_url.as_deref(),
                )?;
                Ok(json!({
                    "matched_critics_count": matched.iter().filter(|c| c.weight > 0.15).count(),
                    "items": items,
                }))
            })
            .await??;
            Ok(res)
        }
        "library_diff" => {
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(15)
                .clamp(1, 200) as usize;
            let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let stats = db.get_stats()?;
                let base = BrowseFilter {
                    limit,
                    weights: scoring.default_weights(),
                    imdb_prior_votes: scoring.imdb_prior_votes,
                    tmdb_prior_votes: scoring.tmdb_prior_votes,
                    global_mean: scoring.global_mean,
                    ..Default::default()
                };
                let missing = db.browse_movies(
                    &BrowseFilter {
                        missing_not_downloading: true,
                        ..base.clone()
                    },
                    jf_url.as_deref(),
                )?;
                let unwatched_in_lib = db.browse_movies(
                    &BrowseFilter {
                        in_library: true,
                        unwatched: true,
                        ..base
                    },
                    jf_url.as_deref(),
                )?;
                Ok(json!({
                    "stats": stats,
                    "missing_not_downloading": missing.items,
                    "top_unwatched_in_library": unwatched_in_lib.items,
                }))
            })
            .await??;
            Ok(res)
        }
        "taste_genome" => {
            let alpha = opt_finite_f64(args, "serendipity")?
                .unwrap_or(0.35)
                .clamp(0.0, 1.5);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(15)
                .clamp(1, 100) as usize;
            let report = tokio::task::spawn_blocking(move || {
                compute_taste_genome(&db, alpha, limit, jf_url.as_deref())
            })
            .await??;
            Ok(serde_json::to_value(report)?)
        }
        "tonight_picker" => {
            let scope = match args.get("scope").and_then(Value::as_str) {
                Some("discover") => TonightScope::Discover,
                _ => TonightScope::LibraryUnwatched,
            };
            let tone = match args.get("tone").and_then(Value::as_str) {
                Some("tense_bleak") => TonightTone::TenseBleak,
                Some("hypnotic_vibes") => TonightTone::HypnoticVibes,
                Some("kinetic_fun") => TonightTone::KineticFun,
                _ => TonightTone::Any,
            };
            let max_runtime_min = opt_i32(args, "max_runtime_min")?.filter(|&m| m > 0);
            let serendipity = opt_finite_f64(args, "serendipity")?
                .unwrap_or(0.25)
                .clamp(0.0, 1.5);
            let offset = args
                .get("offset")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(100_000) as usize;
            let query = TonightQuery {
                scope,
                max_runtime_min,
                tone,
                serendipity,
                offset,
            };
            let resp = tokio::task::spawn_blocking(move || {
                pick_tonight_movies(&db, &query, jf_url.as_deref())
            })
            .await??;
            Ok(serde_json::to_value(resp)?)
        }
        "canon_progress" => {
            let canons_dir = cfg.server.canons_dir.clone();
            let pack_id = args
                .get("pack_id")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let res = tokio::task::spawn_blocking(move || -> Result<Value, ToolError> {
                if let Some(pid) = pack_id {
                    match get_canon_detail(&db, canons_dir.as_deref(), &pid, jf_url.as_deref())? {
                        Some(d) => Ok(serde_json::to_value(d)?),
                        None => Err(ToolError::User(format!("canon pack '{pid}' not found"))),
                    }
                } else {
                    Ok(serde_json::to_value(summarize_canons(
                        &db,
                        canons_dir.as_deref(),
                    )?)?)
                }
            })
            .await??;
            Ok(res)
        }
        "get_transfer_guide" => {
            let raw_id = args
                .get("imdb_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            if let Some(id_str) = raw_id {
                let imdb_id = parse_valid_imdb_id(&id_str)
                    .ok_or_else(|| ToolError::User("invalid imdb_id format".to_string()))?;
                let found =
                    tokio::task::spawn_blocking(move || db.get_transfer_guide(&imdb_id)).await??;
                match found {
                    Some(entry) => Ok(serde_json::to_value(entry)?),
                    None => Err(ToolError::User(
                        "no transfer guide entry found for this imdb_id".to_string(),
                    )),
                }
            } else {
                let filter = crate::db::transfers::TransferBrowseFilter {
                    video_tier: args
                        .get("video_tier")
                        .and_then(Value::as_str)
                        .map(String::from),
                    has_edition_trap: args
                        .get("has_edition_trap")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    in_library: args
                        .get("in_library")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    search: args.get("search").and_then(Value::as_str).map(String::from),
                    ..Default::default()
                };
                let items = tokio::task::spawn_blocking(move || {
                    db.browse_transfer_guides(&filter, jf_url.as_deref())
                })
                .await??;
                Ok(serde_json::to_value(items)?)
            }
        }
        "audit_library_transfers" => {
            let mappings = cfg.transfers.profile_mappings.clone();
            let flag_filter = args
                .get("flag")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase());
            let radarr_url = cfg.radarr.is_configured().then(|| cfg.radarr.url.clone());
            let scryer_url = cfg.scryer.is_configured().then(|| cfg.scryer.url.clone());
            let mut report = tokio::task::spawn_blocking(move || {
                audit_library_transfers(
                    &db,
                    &mappings,
                    &std::collections::HashMap::new(),
                    jf_url.as_deref(),
                    radarr_url.as_deref(),
                    scryer_url.as_deref(),
                )
            })
            .await??;
            if let Some(f) = flag_filter {
                let target_flag = match f.as_str() {
                    "botched_4k" => Some(crate::engine::transfers::AuditFlagKind::Botched4k),
                    "edition_mismatch" => {
                        Some(crate::engine::transfers::AuditFlagKind::EditionMismatch)
                    }
                    "upgrade_worthy" => {
                        Some(crate::engine::transfers::AuditFlagKind::UpgradeWorthy)
                    }
                    "audio_or_hdr_note" => {
                        Some(crate::engine::transfers::AuditFlagKind::AudioOrHdrNote)
                    }
                    _ => return Err(ToolError::User(format!("invalid audit flag '{f}'"))),
                };
                if let Some(tf) = target_flag {
                    report.items.retain(|i| i.flags.contains(&tf));
                }
            }
            Ok(serde_json::to_value(report)?)
        }
        other => Err(ToolError::User(format!("Unknown MCP tool: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::db::Database;
    use crate::db::movies::ImdbMovieInput;
    use crate::ingest::JobHub;

    fn test_state() -> AppState {
        let db = Database::open_in_memory().unwrap();
        let cfg = AppConfig::default();
        db.bulk_upsert_imdb_movies(
            &[ImdbMovieInput {
                imdb_id: "tt0133093".into(),
                title: "The Matrix".into(),
                original_title: None,
                year: Some(1999),
                runtime_min: Some(136),
                genres: vec!["Action".into(), "Sci-Fi".into()],
                imdb_rating: 8.7,
                imdb_votes: 2_100_000,
            }],
            &cfg.scoring,
        )
        .unwrap();

        AppState::new(
            cfg,
            std::path::PathBuf::from("config.toml"),
            db,
            reqwest::Client::new(),
            reqwest::Client::new(),
            JobHub::new(),
        )
    }

    async fn rpc_call_tool(state: &AppState, name: &str, arguments: Value) -> Value {
        let resp = handle_rpc(
            state,
            JsonRpcRequest {
                jsonrpc: Some("2.0".into()),
                id: Some(json!(1)),
                method: "tools/call".into(),
                params: json!({ "name": name, "arguments": arguments }),
            },
        )
        .await
        .unwrap();
        resp.result.unwrap()
    }

    #[tokio::test]
    async fn mcp_initialize_list_and_all_tools_work() {
        let state = test_state();

        // 1. initialize
        let init_resp = handle_rpc(
            &state,
            JsonRpcRequest {
                jsonrpc: Some("2.0".into()),
                id: Some(json!(1)),
                method: "initialize".into(),
                params: json!({}),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            init_resp.result.unwrap()["serverInfo"]["name"],
            json!("cinegraph")
        );

        // 2. tools/list
        let list_resp = handle_rpc(
            &state,
            JsonRpcRequest {
                jsonrpc: Some("2.0".into()),
                id: Some(json!(2)),
                method: "tools/list".into(),
                params: json!({}),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            list_resp.result.unwrap()["tools"].as_array().unwrap().len(),
            11
        );

        // 3. discover_movies
        let discover = rpc_call_tool(
            &state,
            "discover_movies",
            json!({ "not_in_library": true, "genre": "Sci-Fi" }),
        )
        .await;
        assert!(
            discover["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("The Matrix")
        );

        // 4. get_movie_detail
        let detail = rpc_call_tool(
            &state,
            "get_movie_detail",
            json!({ "imdb_id": "tt0133093" }),
        )
        .await;
        assert!(detail["isError"].is_null());
        assert!(
            detail["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("The Matrix")
        );

        // 5. pull_the_thread
        let thread =
            rpc_call_tool(&state, "pull_the_thread", json!({ "imdb_id": "tt0133093" })).await;
        assert!(thread["isError"].is_null());

        // 6. calibration_status
        let cal = rpc_call_tool(&state, "calibration_status", json!({ "min_critics": 1 })).await;
        assert!(cal["isError"].is_null());

        // 7. taste_genome
        let genome = rpc_call_tool(&state, "taste_genome", json!({ "serendipity": 0.3 })).await;
        assert!(genome["isError"].is_null());

        // 8. tonight_picker
        let tonight = rpc_call_tool(
            &state,
            "tonight_picker",
            json!({ "scope": "discover", "max_runtime_min": 150, "offset": 0 }),
        )
        .await;
        assert!(tonight["isError"].is_null());
        assert!(
            tonight["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("The Matrix")
        );

        // 9. canon_progress
        let canons = rpc_call_tool(&state, "canon_progress", json!({})).await;
        assert!(canons["isError"].is_null());
        assert!(
            canons["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("oscars-cinematography")
        );

        // 10. get_transfer_guide & audit_library_transfers
        let tg = rpc_call_tool(
            &state,
            "get_transfer_guide",
            json!({ "imdb_id": "tt0103064" }),
        )
        .await;
        assert!(tg["isError"].is_null());
        assert!(
            tg["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("4k_botched_stay_1080p")
        );

        let audit = rpc_call_tool(&state, "audit_library_transfers", json!({})).await;
        assert!(audit["isError"].is_null());
        assert!(
            audit["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("library_movies_audited")
        );

        // 11. Invalid imdb_id rejected cleanly
        let bad = rpc_call_tool(
            &state,
            "get_movie_detail",
            json!({ "imdb_id": "not-an-id" }),
        )
        .await;
        assert_eq!(bad["isError"], json!(true));
    }
}
