// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! CineGraph core library: HTTP/SSE/MCP server, SQLite WAL/FTS5 persistence,
//! deterministic discovery/calibration/graph/transfer engines, `*arr`/media connectors,
//! and untrusted-input parsers.

#![forbid(unsafe_code)]

pub mod api;
pub mod canons;
pub mod config;
pub mod connectors;
pub mod db;
pub mod engine;
pub mod ingest;
pub mod mcp;

use std::time::Duration;

use anyhow::{Context, Result};
use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use reqwest::redirect::Policy;
use reqwest::{Client, Url};
use rust_embed::RustEmbed;
use serde_json::json;
use tower_http::compression::CompressionLayer;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::trace::TraceLayer;
use tracing::warn;

use crate::api::AppState;
use crate::api::actions::{spawn_auto_enrich_if_configured, spawn_critics_sync_if_idle};
use crate::config::is_forbidden_untangled_host;

#[derive(RustEmbed)]
#[folder = "frontend/dist"]
struct FrontendAssets;

const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; img-src 'self' data: https://image.tmdb.org https://images.metahub.space; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'";
const PERMISSIONS_POLICY: &str = "camera=(), microphone=(), geolocation=(), payment=(), usb=()";
const HEADER_COOP: HeaderName = HeaderName::from_static("cross-origin-opener-policy");
const HEADER_CORP: HeaderName = HeaderName::from_static("cross-origin-resource-policy");
const HEADER_PERMISSIONS_POLICY: HeaderName = HeaderName::from_static("permissions-policy");

/// Builds the streaming HTTP client (bounded redirects, Untangled blocked) and the hardened
/// connector HTTP client (no redirects, 120s upper bound).
pub fn build_http_clients() -> Result<(Client, Client)> {
    let user_agent = format!("CineGraph/{}", env!("CARGO_PKG_VERSION"));
    let http = Client::builder()
        .user_agent(&user_agent)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                return attempt.error("too many redirects");
            }
            let url = attempt.url();
            if !matches!(url.scheme(), "http" | "https") {
                return attempt.error("disallowed redirect scheme");
            }
            if let Some(host) = url.host_str()
                && is_forbidden_untangled_host(host)
            {
                return attempt.error("redirect to forbidden host");
            }
            attempt.follow()
        }))
        .build()
        .context("failed to build streaming HTTP client")?;
    let connector_http = Client::builder()
        .user_agent(&user_agent)
        .connect_timeout(Duration::from_secs(15))
        // Per-request timeouts enforce 25s on fast API calls while allowing up to 120s for
        // slow Radarr interactive indexer searches & FlareSolverr/Prowlarr release grabs.
        .timeout(Duration::from_secs(120))
        .redirect(Policy::none())
        .build()
        .context("failed to build connector HTTP client")?;
    Ok((http, connector_http))
}

/// Resolves the local loopback healthcheck probe URL from server bind settings.
pub fn resolve_healthcheck_url(host: &str, port: u16) -> String {
    let probe_host = match host.trim() {
        "" | "0.0.0.0" => "127.0.0.1".to_string(),
        "::" | "[::]" => "[::1]".to_string(),
        h if h.contains(':') && !h.starts_with('[') => format!("[{h}]"),
        h => h.to_string(),
    };
    format!("http://{probe_host}:{port}/api/v1/health")
}

fn build_cors_layer(allowed_origins: &[String]) -> Option<CorsLayer> {
    let mut parsed: Vec<HeaderValue> = Vec::new();
    for origin in allowed_origins {
        let trimmed = origin.trim();
        if trimmed.is_empty() {
            continue;
        }
        match HeaderValue::from_str(trimmed) {
            Ok(hv) => parsed.push(hv),
            Err(err) => warn!(origin = trimmed, error = %err, "ignoring invalid CORS origin"),
        }
    }

    #[cfg(debug_assertions)]
    if parsed.is_empty() {
        parsed.push(HeaderValue::from_static("http://127.0.0.1:5173"));
        parsed.push(HeaderValue::from_static("http://localhost:5173"));
    }

    if parsed.is_empty() {
        return None;
    }

    Some(
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(parsed))
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::DELETE,
                Method::OPTIONS,
            ])
            .allow_headers([header::CONTENT_TYPE, header::ACCEPT]),
    )
}

/// Validates a browser `Origin` header against the explicit allowlist or strict same-authority `Host`.
pub fn is_allowed_origin(
    origin: &str,
    host_header: Option<&str>,
    allowed_origins: &[String],
) -> bool {
    let trimmed = origin.trim();
    if trimmed.is_empty() {
        return false;
    }
    if allowed_origins
        .iter()
        .any(|o| o.trim().eq_ignore_ascii_case(trimmed))
    {
        return true;
    }
    #[cfg(debug_assertions)]
    if allowed_origins.is_empty()
        && (trimmed.eq_ignore_ascii_case("http://127.0.0.1:5173")
            || trimmed.eq_ignore_ascii_case("http://localhost:5173"))
    {
        return true;
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let Some(origin_host) = parsed.host_str() else {
        return false;
    };
    let origin_authority = match parsed.port() {
        Some(p) => format!("{origin_host}:{p}"),
        None => origin_host.to_string(),
    };
    if let Some(host) = host_header {
        let host_trimmed = host.trim();
        let default_port_suffix = if parsed.scheme() == "https" {
            ":443"
        } else {
            ":80"
        };
        let normalized_host = host_trimmed
            .strip_suffix(default_port_suffix)
            .unwrap_or(host_trimmed);
        return origin_authority.eq_ignore_ascii_case(host_trimmed)
            || origin_authority.eq_ignore_ascii_case(normalized_host);
    }
    false
}

/// Applies strict HTTP security headers and blocks cross-site browser CSRF / simple POST mutations.
async fn security_middleware(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let is_mutation = matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::DELETE | Method::PATCH
    );
    let path = req.uri().path();
    let is_api_or_mcp = path.starts_with("/api/") || path == "/mcp" || path.starts_with("/mcp/");

    let mut resp = if is_mutation && is_api_or_mcp {
        if let Some(raw_sfs) = req.headers().get("sec-fetch-site") {
            match raw_sfs.to_str() {
                Err(_) => (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": "Invalid Sec-Fetch-Site header" })),
                )
                    .into_response(),
                Ok(sec_fetch_site) if sec_fetch_site.eq_ignore_ascii_case("cross-site") => (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": "Cross-site mutation blocked" })),
                )
                    .into_response(),
                Ok(_) => check_origin_or_run(&state, req, next).await,
            }
        } else {
            check_origin_or_run(&state, req, next).await
        }
    } else {
        next.run(req).await
    };

    let headers = resp.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    headers.insert(HEADER_COOP, HeaderValue::from_static("same-origin"));
    headers.insert(HEADER_CORP, HeaderValue::from_static("same-origin"));
    headers.insert(
        HEADER_PERMISSIONS_POLICY,
        HeaderValue::from_static(PERMISSIONS_POLICY),
    );
    resp
}

async fn check_origin_or_run(state: &AppState, req: Request, next: Next) -> Response {
    if let Some(raw_origin) = req.headers().get(header::ORIGIN) {
        let Ok(origin) = raw_origin.to_str() else {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({ "error": "Invalid Origin header" })),
            )
                .into_response();
        };
        let host = req
            .headers()
            .get(header::HOST)
            .and_then(|v| v.to_str().ok());
        let allowed = &state.config().server.cors_allowed_origins;
        if !is_allowed_origin(origin, host, allowed) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({ "error": "Origin not allowed" })),
            )
                .into_response();
        }
    }
    next.run(req).await
}

/// Builds the full CineGraph Axum router (`/api/v1/*`, `/mcp`, embedded SPA fallback, and security middleware).
pub fn build_app(state: AppState) -> Router {
    let cors = build_cors_layer(&state.config().server.cors_allowed_origins);
    let mut app = Router::new()
        .nest("/api/v1", api::router(state.clone()))
        .route("/mcp", post(mcp::http_handler).with_state(state.clone()))
        .fallback(serve_embedded_ui)
        .layer(middleware::from_fn_with_state(state, security_middleware))
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http());

    if let Some(cors_layer) = cors {
        app = app.layer(cors_layer);
    }

    app
}

/// Continuous server-side background maintenance (zero browser dependency):
/// - After startup settle (8s), auto-syncs built-in prominent critics if empty (and refreshes every 24h).
/// - Phase 1: Continuously enriches 100% of the user's library (owned/monitored) in concurrent 500-film
///   TMDB batches (~20 req/s) with only a 15s pause between waves until every library film has full
///   posters, backdrops, cast/crew, keywords, and TMDB recommendations.
/// - Phase 2: Once the library is complete, quietly enriches top unowned catalog films (250 every 2 min,
///   up to top 5,000) while keeping OMDb strictly within its safe 900/day free-tier budget.
///
/// Executes one pass of the background maintenance scheduler and returns the recommended
/// delay until the next tick (`15s` while draining library enrichment, `120s` when idle).
pub async fn run_maintenance_tick(state: &AppState) -> Duration {
    let cfg = state.config();
    let omdb_days = cfg.omdb.recent_refresh_days;
    let db = state.db.clone();
    let check = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let stats = db.get_stats()?;
        let critics_count = db.load_all_critics()?.len();
        let last_critics = db.get_meta("last_critics_sync_at")?;
        let lib_tmdb_pending = !db.list_library_movies_needing_tmdb(1)?.is_empty();
        let lib_omdb_pending = !db
            .list_library_movies_needing_omdb(1, omdb_days)?
            .is_empty();
        let (omdb_used, omdb_daily_limit) = crate::ingest::omdb::omdb_daily_usage(&db);
        let total_tmdb_enriched: i64 = db
            .conn()?
            .query_row(
                "SELECT COUNT(*) FROM movies WHERE tmdb_enriched_at IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        Ok((
            stats.total_movies,
            critics_count,
            last_critics,
            lib_tmdb_pending,
            lib_omdb_pending,
            total_tmdb_enriched as usize,
            omdb_used < omdb_daily_limit,
        ))
    })
    .await;

    let mut next_sleep = Duration::from_secs(120);

    if let Ok(Ok((
        total_movies,
        critics_count,
        last_critics,
        has_lib_tmdb_pending,
        has_lib_omdb_pending,
        total_tmdb_enriched,
        omdb_within_free_budget,
    ))) = check
        && total_movies > 0
    {
        let needs_critics_refresh = if critics_count == 0 {
            true
        } else if let Some(ts) = last_critics {
            is_timestamp_stale_24h(&ts, jiff::Timestamp::now())
        } else {
            false
        };

        if needs_critics_refresh {
            spawn_critics_sync_if_idle(state.clone());
        }

        let has_tmdb = !cfg.tmdb.api_key.is_empty();
        let has_omdb = !cfg.omdb.api_key.is_empty();
        let tmdb_paid = cfg.tmdb.paid;
        let omdb_paid = cfg.omdb.paid;

        // Phase 1: Drain 100% of library (TMDB & OMDb run in independent lanes!)
        if has_tmdb && has_lib_tmdb_pending {
            let wave = if tmdb_paid { 1000 } else { 500 };
            spawn_auto_enrich_if_configured(state.clone(), true, wave, 0);
            next_sleep = Duration::from_secs(15);
        } else if has_tmdb && (tmdb_paid || total_tmdb_enriched < 5000) {
            let wave = if tmdb_paid { 500 } else { 250 };
            spawn_auto_enrich_if_configured(state.clone(), false, wave, 0);
        }

        let omdb_can_run = has_omdb && (omdb_paid || omdb_within_free_budget);
        if omdb_can_run && has_lib_omdb_pending {
            let wave = if omdb_paid { 500 } else { 75 };
            spawn_auto_enrich_if_configured(state.clone(), true, 0, wave);
            if omdb_paid {
                next_sleep = next_sleep.min(Duration::from_secs(15));
            }
        } else if omdb_can_run {
            let wave = if omdb_paid { 250 } else { 50 };
            spawn_auto_enrich_if_configured(state.clone(), false, 0, wave);
        }
    }

    next_sleep
}

pub fn spawn_background_scheduler(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(8)).await;
        loop {
            let next_sleep = run_maintenance_tick(&state).await;
            tokio::time::sleep(next_sleep).await;
        }
    });
}

fn is_static_asset_request(path: &str) -> bool {
    if path.starts_with("assets/") {
        return true;
    }
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "js" | "mjs"
            | "css"
            | "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "svg"
            | "ico"
            | "woff"
            | "woff2"
            | "ttf"
            | "map"
            | "json"
            | "txt"
            | "xml"
    )
}

async fn serve_embedded_ui(method: Method, uri: Uri) -> Response {
    let raw_path = uri.path().trim_start_matches('/');

    // Never serve index.html for unknown /api* or /mcp* paths
    if raw_path == "api"
        || raw_path.starts_with("api/")
        || raw_path == "mcp"
        || raw_path.starts_with("mcp/")
    {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Endpoint not found" })),
        )
            .into_response();
    }

    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }

    let candidate = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };

    if let Some(file) = FrontendAssets::get(candidate) {
        return asset_response(candidate, file.data.into_owned());
    }

    // SPA fallback for Vue Router paths (skip missing static assets)
    if !is_static_asset_request(candidate)
        && let Some(index) = FrontendAssets::get("index.html")
    {
        return asset_response("index.html", index.data.into_owned());
    }

    (
        StatusCode::NOT_FOUND,
        "Frontend bundle not found. Run scripts/build.sh or use scripts/dev.sh.",
    )
        .into_response()
}

fn asset_response(path: &str, bytes: Vec<u8>) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };

    let mut resp = Response::new(axum::body::Body::from(bytes));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime.as_ref())
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    resp
}

/// Returns true if an RFC 3339 timestamp (`...Z` or `...+00:00` from earlier builds)
/// is at least 24 hours older than `now`.
pub fn is_timestamp_stale_24h(ts: &str, now: jiff::Timestamp) -> bool {
    ts.parse::<jiff::Timestamp>()
        .map(|dt| now.duration_since(dt).as_hours() >= 24)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Instant;

    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use tempfile::tempdir;
    use tower::ServiceExt;

    use super::*;
    use crate::config::AppConfig;
    use crate::db::Database;
    use crate::db::movies::{BrowseFilter, ImdbMovieInput, SortBy};
    use crate::ingest::JobHub;

    fn test_app() -> Router {
        let state = AppState::new(
            AppConfig::default(),
            PathBuf::from("/nonexistent-test-dir/config.toml"),
            Database::open_in_memory().unwrap(),
            Client::new(),
            Client::new(),
            JobHub::new(),
        );
        build_app(state)
    }

    #[tokio::test]
    async fn unknown_api_and_mcp_paths_return_404_json_never_spa_html() {
        let app = test_app();

        for path in ["/api/bad", "/api/v1/does-not-exist", "/mcp/bad"] {
            let resp = app
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "path {path}");
            let ct = resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            assert!(
                ct.contains("application/json"),
                "expected JSON content-type for {path}, got {ct}"
            );
        }
    }

    #[tokio::test]
    async fn cors_rejects_untrusted_origin() {
        let app = test_app();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/health")
                    .header(header::ORIGIN, "https://evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(
            resp.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none(),
            "untrusted origin must not receive Access-Control-Allow-Origin"
        );
    }

    #[tokio::test]
    async fn api_validation_guards_nan_non_object_view_invalid_grab_and_autopull_dry_run_default() {
        let app = test_app();

        // 1. balance=NaN -> 400
        let nan_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/movies?balance=NaN")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(nan_resp.status(), StatusCode::BAD_REQUEST);

        // 2. POST /api/v1/views with non-object filter -> 400
        let view_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/views")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"Bad","filter":"not-an-object"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(view_resp.status(), StatusCode::BAD_REQUEST);

        // 3. POST /api/v1/actions/grab with invalid imdb_id -> 400
        let grab_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/actions/grab")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"imdb_id":"bad-id","title":"Test"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(grab_resp.status(), StatusCode::BAD_REQUEST);

        // 4. POST /api/v1/autopull/run with {} -> defaults to dry_run: true (fail-safe!)
        let autopull_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/autopull/run")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(autopull_resp.status(), StatusCode::OK);
        let bytes = to_bytes(autopull_resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["dry_run"], json!(true));
    }

    #[tokio::test]
    async fn setup_wizard_endpoints_persist_config_without_leaking_secrets() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let state = AppState::new(
            AppConfig::default(),
            cfg_path.clone(),
            Database::open_in_memory().unwrap(),
            Client::new(),
            Client::new(),
            JobHub::new(),
        );
        let app = build_app(state);

        // 1. Initial setup status reports onboarding incomplete & writable config
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/setup/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let status_json: serde_json::Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(status_json["onboarding_completed"], json!(false));
        assert_eq!(status_json["config_writable"], json!(true));

        // 2. Reject Untangled URL cleanly
        let bad_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/setup/config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"radarr":{"enabled":true,"url":"https://movies.slidebean.com","api_key":"k"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

        // 3. Save valid Radarr + TMDB config, assert persisted to disk and secret NOT returned
        let save_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/setup/config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"tmdb_api_key":"SUPER_SECRET_TMDB","radarr":{"enabled":true,"url":"http://radarr.local:7878","api_key":"SUPER_SECRET_RADARR"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_resp.status(), StatusCode::OK);
        let save_body = String::from_utf8(
            to_bytes(save_resp.into_body(), 65536)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(!save_body.contains("SUPER_SECRET_TMDB"));
        assert!(!save_body.contains("SUPER_SECRET_RADARR"));
        let save_json: serde_json::Value = serde_json::from_str(&save_body).unwrap();
        assert_eq!(save_json["persisted_to_disk"], json!(true));
        assert_eq!(save_json["config"]["tmdb_configured"], json!(true));
        assert_eq!(save_json["config"]["radarr"]["configured"], json!(true));
        assert!(cfg_path.is_file());

        // 4. Reject URL origin swap without re-entering API key (prevents credential exfiltration!)
        let swap_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/setup/config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"radarr":{"enabled":true,"url":"http://attacker.example:7878"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(swap_resp.status(), StatusCode::BAD_REQUEST);

        // 4b. Reject 2-step URL-clear bypass (clearing URL while keeping API key)
        let clear_url_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/setup/config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"radarr":{"enabled":false,"url":""}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(clear_url_resp.status(), StatusCode::BAD_REQUEST);

        // 4c. Cross-port same-host CSRF Origin must be blocked (strict authority comparison)
        assert!(!is_allowed_origin(
            "http://media.home.lan:8080",
            Some("media.home.lan"),
            &[],
        ));
        assert!(!is_allowed_origin(
            "ftp://media.home.lan",
            Some("media.home.lan"),
            &[],
        ));
        assert!(is_allowed_origin(
            "https://media.home.lan",
            Some("media.home.lan"),
            &[],
        ));
        assert!(is_allowed_origin(
            "https://media.home.lan",
            Some("media.home.lan:443"),
            &[],
        ));

        // 5. Reject cross-site CSRF mutation via Sec-Fetch-Site: cross-site
        let csrf_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/setup/complete")
                    .header("sec-fetch-site", "cross-site")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(csrf_resp.status(), StatusCode::FORBIDDEN);

        // 6. Complete onboarding and verify strict HTTP security headers
        let done_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/setup/complete")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"completed":true}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(done_resp.status(), StatusCode::OK);
        assert_eq!(
            done_resp.headers().get(header::X_CONTENT_TYPE_OPTIONS),
            Some(&HeaderValue::from_static("nosniff"))
        );
        assert_eq!(
            done_resp.headers().get(header::X_FRAME_OPTIONS),
            Some(&HeaderValue::from_static("DENY"))
        );
        assert!(
            done_resp
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .is_some()
        );
    }

    #[test]
    fn perf_cache_and_parallel_serendipity_scale_cleanly_over_5k_catalog() {
        let db = Database::open_in_memory().unwrap();
        let cfg = AppConfig::default();

        let movies: Vec<ImdbMovieInput> = (0..5_000)
            .map(|i| ImdbMovieInput {
                imdb_id: format!("tt{:07}", 1_000_000 + i),
                title: format!("Synthetic Film {i}"),
                original_title: None,
                year: Some(1960 + (i % 65) as i32),
                runtime_min: Some(85 + (i % 70) as i32),
                genres: vec![
                    ["Drama", "Sci-Fi", "Thriller", "Crime", "Comedy"][i % 5].to_string(),
                    ["Mystery", "Action", "Horror", "Romance"][i % 4].to_string(),
                ],
                imdb_rating: 5.5 + ((i % 40) as f64) * 0.1,
                imdb_votes: 1_000 + (i as i64 * 137),
            })
            .collect();

        db.bulk_upsert_imdb_movies(&movies, &cfg.scoring).unwrap();

        // Warm & measure cached list_genres + get_stats
        let cold_start = Instant::now();
        let g1 = db.list_genres().unwrap();
        let s1 = db.get_stats().unwrap();
        let cold_us = cold_start.elapsed().as_micros();

        let hot_start = Instant::now();
        let g2 = db.list_genres().unwrap();
        let s2 = db.get_stats().unwrap();
        let hot_us = hot_start.elapsed().as_micros();

        assert_eq!(g1, g2);
        assert_eq!(s1.total_movies, 5_000);
        assert_eq!(s2.total_movies, 5_000);
        assert!(
            hot_us < cold_us || hot_us < 500,
            "cached stats+genres should be sub-millisecond (cold={cold_us}us, hot={hot_us}us)"
        );

        // Parallel Rayon Serendipity query across 5,000 rows
        let filter = BrowseFilter {
            serendipity: 0.65,
            sort_by: SortBy::Composite,
            limit: 25,
            offset: 0,
            weights: cfg.scoring.default_weights(),
            imdb_prior_votes: cfg.scoring.imdb_prior_votes,
            tmdb_prior_votes: cfg.scoring.tmdb_prior_votes,
            global_mean: cfg.scoring.global_mean,
            ..Default::default()
        };
        let res = db.browse_movies(&filter, None).unwrap();
        assert_eq!(res.total, 5_000);
        assert_eq!(res.items.len(), 25);

        // 1. Default-weights Discover fast-path vs custom-weight dynamic SQL over 5,000 films
        let default_filter = BrowseFilter {
            sort_by: SortBy::Composite,
            limit: 50,
            offset: 0,
            weights: cfg.scoring.default_weights(),
            imdb_prior_votes: cfg.scoring.imdb_prior_votes,
            tmdb_prior_votes: cfg.scoring.tmdb_prior_votes,
            global_mean: cfg.scoring.global_mean,
            ..Default::default()
        };
        let mut custom_weights = cfg.scoring.default_weights();
        custom_weights.imdb = 0.55;
        let dynamic_filter = BrowseFilter {
            weights: custom_weights,
            ..default_filter.clone()
        };

        let dyn_start = Instant::now();
        let dyn_res = db.browse_movies(&dynamic_filter, None).unwrap();
        let dyn_us = dyn_start.elapsed().as_micros();

        let idx_start = Instant::now();
        let idx_res = db.browse_movies(&default_filter, None).unwrap();
        let idx_us = idx_start.elapsed().as_micros();
        assert_eq!(dyn_res.items.len(), 50);
        assert_eq!(idx_res.items.len(), 50);

        // Verify EXPLAIN QUERY PLAN uses idx_movies_composite_votes with ZERO temp B-tree sort
        {
            let conn = db.conn().unwrap();
            let mut stmt = conn
                .prepare(
                    "EXPLAIN QUERY PLAN
                     SELECT m.imdb_id FROM movies m
                     ORDER BY m.composite_score DESC, m.imdb_votes DESC, m.imdb_id ASC
                     LIMIT 50",
                )
                .unwrap();
            let details: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(3))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            let joined = details.join(" | ");
            assert!(
                joined.contains("idx_movies_composite_votes"),
                "expected idx_movies_composite_votes in plan, got: {joined}"
            );
            assert!(
                !joined.to_ascii_uppercase().contains("TEMP B-TREE"),
                "unexpected TEMP B-TREE in plan: {joined}"
            );
        }

        // 2. Seed 2,500 library movies and benchmark cold vs cached library_browse + A-Z jump + quality sort
        let arr_items: Vec<crate::connectors::ArrLibraryItem> = (0..2_500)
            .map(|i| crate::connectors::ArrLibraryItem {
                imdb_id: Some(format!("tt{:07}", 1_000_000 + i)),
                arr_id: format!("{}", i + 1),
                monitored: true,
                has_file: i % 10 != 0,
                resolution: Some(if i % 3 == 0 { "2160p" } else { "1080p" }.into()),
                quality_name: Some(
                    if i % 3 == 0 {
                        "Remux-2160p"
                    } else if i % 3 == 1 {
                        "Bluray-1080p"
                    } else {
                        "WEBDL-1080p"
                    }
                    .into(),
                ),
                quality_rank: if i % 10 == 0 {
                    0
                } else if i % 3 == 0 {
                    100
                } else if i % 3 == 1 {
                    60
                } else {
                    50
                },
                size_on_disk_bytes: Some((12 + (i % 50) as i64) * 1024 * 1024 * 1024),
                ..Default::default()
            })
            .collect();
        db.sync_arr_library("radarr", &arr_items).unwrap();

        let mappings = crate::engine::transfers::TransferProfileMappings::default();
        let profiles = std::collections::HashMap::new();
        let lib_cold_start = Instant::now();
        let lib_cold = crate::api::library_browse::query_library_browse(
            &db,
            &crate::api::library_browse::LibraryBrowseParams {
                sort: Some("quality".into()),
                dir: Some("asc".into()),
                limit: Some(60),
                ..Default::default()
            },
            &mappings,
            &profiles,
            None,
            None,
            None,
        )
        .unwrap();
        let lib_cold_us = lib_cold_start.elapsed().as_micros();

        let lib_warm_start = Instant::now();
        let lib_warm = crate::api::library_browse::query_library_browse(
            &db,
            &crate::api::library_browse::LibraryBrowseParams {
                sort: Some("quality".into()),
                dir: Some("desc".into()),
                letter: Some("S".into()),
                limit: Some(60),
                ..Default::default()
            },
            &mappings,
            &profiles,
            None,
            None,
            None,
        )
        .unwrap();
        let lib_warm_us = lib_warm_start.elapsed().as_micros();

        assert_eq!(lib_cold.total, 2_500);
        assert_eq!(lib_warm.total, 2_500);
        eprintln!(
            "PERF_BENCH_5K: discover_dynamic={dyn_us}us discover_indexed={idx_us}us | library_browse_2.5k_cold={lib_cold_us}us library_browse_2.5k_warm={lib_warm_us}us | stats_cold={cold_us}us stats_warm={hot_us}us"
        );
    }

    #[test]
    fn rfc3339_staleness_check_accepts_both_z_and_offset_timestamps() {
        let now: jiff::Timestamp = "2026-04-16T12:00:00Z".parse().unwrap();

        // New jiff-formatted UTC (`Z`) timestamps
        assert!(is_timestamp_stale_24h("2026-04-15T12:00:00Z", now));
        assert!(is_timestamp_stale_24h("2026-04-14T23:59:59.123456Z", now));
        assert!(!is_timestamp_stale_24h("2026-04-15T12:00:01Z", now));

        // Legacy explicit-offset (`+00:00` and non-UTC offset) RFC 3339 timestamps
        assert!(is_timestamp_stale_24h("2026-04-15T12:00:00+00:00", now));
        assert!(is_timestamp_stale_24h(
            "2026-04-15T11:59:59.987654321+00:00",
            now
        ));
        assert!(!is_timestamp_stale_24h(
            "2026-04-16T10:30:00.500000+00:00",
            now
        ));
        assert!(is_timestamp_stale_24h("2026-04-15T07:00:00-05:00", now));

        // Invalid or empty timestamps safely fail closed
        assert!(!is_timestamp_stale_24h("", now));
        assert!(!is_timestamp_stale_24h("not-a-timestamp", now));
    }

    #[test]
    fn healthcheck_url_normalizes_wildcard_and_ipv6_hosts() {
        assert_eq!(
            resolve_healthcheck_url("0.0.0.0", 7424),
            "http://127.0.0.1:7424/api/v1/health"
        );
        assert_eq!(
            resolve_healthcheck_url("", 7424),
            "http://127.0.0.1:7424/api/v1/health"
        );
        assert_eq!(
            resolve_healthcheck_url("::", 7424),
            "http://[::1]:7424/api/v1/health"
        );
        assert_eq!(
            resolve_healthcheck_url("::1", 7424),
            "http://[::1]:7424/api/v1/health"
        );
        assert_eq!(
            resolve_healthcheck_url("127.0.0.1", 8080),
            "http://127.0.0.1:8080/api/v1/health"
        );
        assert!(build_http_clients().is_ok());
    }

    #[tokio::test]
    async fn security_headers_and_embedded_ui_routing_work_strictly() {
        let dir = tempdir().unwrap();
        let db = Database::open(&dir.path().join("sec.db")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.server.cors_allowed_origins = vec![
            "https://cinegraph.example.com".to_string(),
            "   ".to_string(),
            "bad\norigin".to_string(),
        ];
        let state = AppState::new(
            cfg,
            dir.path().join("config.toml"),
            db,
            Client::new(),
            Client::new(),
            JobHub::new(),
        );
        let app = build_app(state);

        // Verify all strict HTTP security headers on /api/v1/health
        let health_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(health_resp.status(), StatusCode::OK);
        let h = health_resp.headers();
        assert_eq!(h.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
        assert_eq!(h.get(header::X_FRAME_OPTIONS).unwrap(), "DENY");
        assert_eq!(h.get(header::REFERRER_POLICY).unwrap(), "no-referrer");
        assert!(
            h.get(header::CONTENT_SECURITY_POLICY)
                .unwrap()
                .to_str()
                .unwrap()
                .contains("script-src 'self'")
        );
        assert_eq!(h.get("cross-origin-opener-policy").unwrap(), "same-origin");
        assert_eq!(
            h.get("cross-origin-resource-policy").unwrap(),
            "same-origin"
        );
        assert_eq!(
            h.get("permissions-policy").unwrap(),
            "camera=(), microphone=(), geolocation=(), payment=(), usb=()"
        );

        // Origin default-port normalization & scheme/missing-host edge cases
        assert!(!is_allowed_origin("not a url", Some("127.0.0.1:7424"), &[]));
        assert!(!is_allowed_origin(
            "ftp://example.com",
            Some("example.com"),
            &[]
        ));
        assert!(is_allowed_origin(
            "https://cine.home",
            Some("cine.home:443"),
            &[]
        ));
        assert!(is_allowed_origin(
            "http://cine.home",
            Some("cine.home:80"),
            &[]
        ));
        assert!(!is_allowed_origin("http://cine.home", None, &[]));

        // Sec-Fetch-Site: cross-site blocked (and still carries strict HTTP security headers)
        let sfs_block = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/sync/imdb")
                    .header("sec-fetch-site", "cross-site")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sfs_block.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            sfs_block
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .unwrap(),
            "nosniff"
        );
        assert_eq!(
            sfs_block
                .headers()
                .get("cross-origin-opener-policy")
                .unwrap(),
            "same-origin"
        );

        // Invalid UTF-8 bytes in Sec-Fetch-Site and Origin fail closed with 403
        let bad_sfs = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/sync/imdb")
                    .header("sec-fetch-site", HeaderValue::from_bytes(&[0xff]).unwrap())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_sfs.status(), StatusCode::FORBIDDEN);

        let bad_origin = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/sync/imdb")
                    .header(header::ORIGIN, HeaderValue::from_bytes(&[0xff]).unwrap())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

        // Embedded UI fallback routing: deterministically verify based on whether index.html is embedded
        let has_index = FrontendAssets::get("index.html").is_some();
        for uri in ["/", "/library"] {
            let resp = app
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            if has_index {
                assert_eq!(resp.status(), StatusCode::OK, "expected 200 OK for {uri}");
                assert!(
                    resp.headers()
                        .get(header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|ct| ct.starts_with("text/html")),
                    "expected text/html content-type for {uri}"
                );
            } else {
                assert_eq!(resp.status(), StatusCode::NOT_FOUND);
            }
        }

        let missing_asset = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/assets/definitely-missing-bundle.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing_asset.status(), StatusCode::NOT_FOUND);
        assert!(is_static_asset_request("assets/app.js"));
        assert!(is_static_asset_request("favicon.svg"));
        assert!(!is_static_asset_request("library"));

        let post_ui = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/library")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(post_ui.status(), StatusCode::METHOD_NOT_ALLOWED);

        let asset = asset_response("assets/main.js", b"console.log(1);".to_vec());
        assert_eq!(
            asset.headers().get(header::CACHE_CONTROL).unwrap(),
            "public, max-age=31536000, immutable"
        );
        let html = asset_response("index.html", b"<!doctype html>".to_vec());
        assert_eq!(
            html.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-cache"
        );
    }

    #[tokio::test]
    async fn maintenance_tick_selects_expected_intervals_across_phases() {
        let dir = tempdir().unwrap();
        let db = Database::open(&dir.path().join("maint.db")).unwrap();

        // Empty DB -> idle 120s without spawning work
        let state_empty = AppState::new(
            AppConfig::default(),
            dir.path().join("config.toml"),
            db.clone(),
            Client::new(),
            Client::new(),
            JobHub::new(),
        );
        assert_eq!(
            run_maintenance_tick(&state_empty).await,
            Duration::from_secs(120)
        );

        // Seed 1 movie + 1 owned library movie + 1 existing critic with fresh timestamp
        // (so critics sync is NOT triggered offline)
        db.bulk_upsert_imdb_movies(
            &[crate::db::movies::ImdbMovieInput {
                imdb_id: "tt0133093".into(),
                title: "The Matrix".into(),
                original_title: None,
                year: Some(1999),
                runtime_min: Some(136),
                genres: vec!["Sci-Fi".into()],
                imdb_rating: 8.7,
                imdb_votes: 2_000_000,
            }],
            &crate::engine::scoring::ScoringConfig::default(),
        )
        .unwrap();
        db.sync_arr_library(
            "radarr",
            &[crate::connectors::ArrLibraryItem {
                imdb_id: Some("tt0133093".into()),
                tmdb_id: Some(603),
                title: Some("The Matrix".into()),
                year: Some(1999),
                arr_id: "1".into(),
                monitored: true,
                has_file: true,
                is_downloading: false,
                resolution: Some("1080p".into()),
                quality_profile_id: Some("1".into()),
                quality_profile_name: Some("HD-1080p".into()),
                relative_path: Some("The Matrix (1999).mkv".into()),
                size_on_disk_bytes: Some(12_000_000_000),
                quality_name: Some("Bluray-1080p".into()),
                quality_rank: 60,
                audio_languages: vec!["en".into()],
                subtitle_languages: vec!["en".into()],
                is_available: Some(true),
                ..Default::default()
            }],
        )
        .unwrap();
        db.import_critic_corpus(
            &[crate::db::critics::CriticInput {
                critic_id: "c1".into(),
                name: "Critic One".into(),
                publication: None,
                feed_url: None,
            }],
            &[crate::db::critics::CriticReviewInput {
                critic_id: "c1".into(),
                imdb_id: "tt0133093".into(),
                score_0_100: 90.0,
                original_grade: Some("4.5/5".into()),
                review_url: None,
                published_at: None,
            }],
        )
        .unwrap();
        db.set_meta("last_critics_sync_at", &jiff::Timestamp::now().to_string())
            .unwrap();

        // With keys unconfigured, still returns 120s
        assert_eq!(
            run_maintenance_tick(&state_empty).await,
            Duration::from_secs(120)
        );

        // Hold job guards so background lanes are idle-checked without hitting external hosts,
        // while verifying Phase 1 returns 15s when library TMDB enrichment is pending.
        let hub = JobHub::new();
        let _g1 = hub.try_acquire_job("tmdb_enrich").unwrap();
        let _g2 = hub.try_acquire_job("omdb_enrich").unwrap();
        let _g3 = hub.try_acquire_job("critics_sync").unwrap();
        let mut cfg_paid = AppConfig::default();
        cfg_paid.tmdb.api_key = crate::config::SecretString::new("test-tmdb");
        cfg_paid.tmdb.paid = true;
        cfg_paid.omdb.api_key = crate::config::SecretString::new("test-omdb");
        cfg_paid.omdb.paid = true;
        let state_paid = AppState::new(
            cfg_paid,
            dir.path().join("config.toml"),
            db.clone(),
            Client::new(),
            Client::new(),
            hub.clone(),
        );
        assert_eq!(
            run_maintenance_tick(&state_paid).await,
            Duration::from_secs(15)
        );

        // Mark library movie enriched -> drops into Phase 2 (120s)
        db.conn()
            .unwrap()
            .execute(
                "UPDATE movies SET tmdb_enriched_at = '2026-01-01T00:00:00Z', omdb_enriched_at = '2026-01-01T00:00:00Z' WHERE imdb_id = 'tt0133093'",
                [],
            )
            .unwrap();
        db.set_meta("last_critics_sync_at", "2020-01-01T00:00:00Z")
            .unwrap();
        assert_eq!(
            run_maintenance_tick(&state_paid).await,
            Duration::from_secs(120)
        );
    }
}
