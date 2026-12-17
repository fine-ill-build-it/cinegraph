// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::collections::HashSet;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::{error, warn};

use crate::api::{ApiError, AppState, default_true, validate_finite, validate_opt_finite};
use crate::connectors::AddMovieRequest;
use crate::db::critics::{AutoPullRuleRow, AutoPullRuleSpec, CriticImportSummary, CriticInput};
use crate::db::library::parse_valid_imdb_id;
use crate::engine::calibration::{
    CalibrationPool, build_following_feed, extract_anti_critics, filter_for_auto_pull,
    get_cached_critic_state, pick_next_calibration_movie_for_pool,
};
use crate::ingest::critics::{
    import_rss_critic_feed, import_user_letterboxd_ratings, load_builtin_critics_registry,
    parse_critic_corpus,
};

const MAX_CORPUS_BYTES: usize = 20 * 1024 * 1024;
const MAX_RULE_NAME_CHARS: usize = 120;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct NextPickParams {
    pub min_critics: Option<i64>,
    pub pool: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RateMovieRequest {
    pub imdb_id: String,
    pub score_0_100: f64,
    pub source: Option<String>,
    pub pool: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SkipMovieRequest {
    pub imdb_id: String,
    pub pool: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MuteCriticRequest {
    pub muted: bool,
}

#[derive(Debug, Deserialize)]
pub struct ImportLetterboxdRequest {
    pub username: String,
}

#[derive(Debug, Deserialize)]
pub struct ToggleRegistryCriticRequest {
    pub critic_id: String,
    pub enabled: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct OutliersParams {
    pub min_critics: Option<i64>,
    pub limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct FollowingParams {
    pub min_critic_score: Option<f64>,
    pub not_in_library: bool,
    pub unwatched: bool,
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct ImportCriticsRequest {
    /// Raw JSON or YAML critic corpus content
    pub content: Option<String>,
    /// Optional public RSS/Atom critic feed URL
    pub rss_url: Option<String>,
    pub critic_id: Option<String>,
    pub critic_name: Option<String>,
    pub publication: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateAutoPullRuleRequest {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub rule: AutoPullRuleSpec,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct RunAutoPullRequest {
    #[serde(default = "default_true")]
    pub dry_run: bool,
}

impl Default for RunAutoPullRequest {
    fn default() -> Self {
        Self { dry_run: true }
    }
}

#[derive(Debug, Serialize)]
pub struct AutoPullRunResult {
    pub dry_run: bool,
    pub matched_candidates: Vec<AutoPullCandidateSummary>,
    pub grabbed: usize,
    pub errors: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct AutoPullCandidateSummary {
    pub rule_name: String,
    pub imdb_id: String,
    pub title: String,
    pub year: Option<i32>,
    pub predicted_score: f64,
    pub grabbed: bool,
}

pub async fn next_pick(
    State(state): State<AppState>,
    Query(params): Query<NextPickParams>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let min_critics = params.min_critics.unwrap_or(5).max(2);
    let pool = CalibrationPool::parse(params.pool.as_deref());
    let db = state.db.clone();
    let jf_url = state.config().jellyfin.effective_public_url();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let pick = pick_next_calibration_movie_for_pool(&db, pool, min_critics)?;
        let ratings = db.list_user_ratings()?;
        let rated_count = ratings
            .iter()
            .filter(|r| !r.skipped && r.score_0_100.is_some())
            .count();
        let skipped_count = ratings.iter().filter(|r| r.skipped).count();
        let critics = db.load_all_critics()?;
        let pool_counts = db.count_unrated_outliers_by_pool(2)?;
        let unseen_outliers = db.list_unseen_polarizing_outliers(2, 8, jf_url.as_deref())?;
        Ok(json!({
            "pick": pick,
            "rated_count": rated_count,
            "skipped_count": skipped_count,
            "critic_count": critics.len(),
            "pool_counts": pool_counts,
            "unseen_outliers": unseen_outliers,
        }))
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("next pick task failed: {e}")))??;

    Ok(Json(res))
}

pub async fn rate_movie(
    State(state): State<AppState>,
    Json(req): Json<RateMovieRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let imdb_id = parse_valid_imdb_id(&req.imdb_id)
        .ok_or_else(|| ApiError::bad_request("invalid imdb_id format (expected ttNNNNNNN)"))?;
    let score = validate_finite("score_0_100", req.score_0_100)?;
    if !(0.0..=100.0).contains(&score) {
        return Err(ApiError::bad_request(
            "score_0_100 must be between 0 and 100",
        ));
    }

    let pool = CalibrationPool::parse(req.pool.as_deref());
    let db = state.db.clone();
    let source = req
        .source
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.len() <= 32)
        .unwrap_or_else(|| "quiz".to_string());
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        db.save_user_rating(&imdb_id, score, &source)?;
        let cached = get_cached_critic_state(&db)?;
        let ratings = db.list_user_ratings()?;
        let next = pick_next_calibration_movie_for_pool(&db, pool, 5)?;
        let pool_counts = db.count_unrated_outliers_by_pool(2)?;
        let rated_count = ratings
            .iter()
            .filter(|r| !r.skipped && r.score_0_100.is_some())
            .count();
        Ok(json!({
            "saved": true,
            "rated_count": rated_count,
            "top_critics": cached.matched.iter().take(15).cloned().collect::<Vec<_>>(),
            "next_pick": next,
            "pool_counts": pool_counts,
        }))
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("rate task failed: {e}")))??;

    Ok(Json(res))
}

pub async fn skip_movie(
    State(state): State<AppState>,
    Json(req): Json<SkipMovieRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let imdb_id = parse_valid_imdb_id(&req.imdb_id)
        .ok_or_else(|| ApiError::bad_request("invalid imdb_id format (expected ttNNNNNNN)"))?;

    let pool = CalibrationPool::parse(req.pool.as_deref());
    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        db.skip_user_movie(&imdb_id)?;
        let next = pick_next_calibration_movie_for_pool(&db, pool, 5)?;
        let pool_counts = db.count_unrated_outliers_by_pool(2)?;
        Ok(json!({
            "skipped": true,
            "next_pick": next,
            "pool_counts": pool_counts,
        }))
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("skip task failed: {e}")))??;

    Ok(Json(res))
}

pub async fn toggle_mute_critic(
    State(state): State<AppState>,
    Path(critic_id): Path<String>,
    Json(req): Json<MuteCriticRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let cid = critic_id.trim().to_string();
    if cid.is_empty() || cid.len() > 128 {
        return Err(ApiError::bad_request("invalid critic_id"));
    }
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || db.set_critic_muted(&cid, req.muted))
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("mute critic task failed: {e}")))??;
    Ok(Json(json!({ "ok": true, "muted": req.muted })))
}

pub async fn import_jellyfin_ratings(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.db.clone();
    let imported = tokio::task::spawn_blocking(move || db.import_jellyfin_favorites_as_ratings())
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("jellyfin import failed: {e}")))??;
    Ok(Json(json!({ "imported": imported })))
}

pub async fn import_letterboxd_user(
    State(state): State<AppState>,
    Json(req): Json<ImportLetterboxdRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let imported = import_user_letterboxd_ratings(&state.db, &req.username)
        .await
        .map_err(|err| {
            error!(error = %format!("{err:#}"), "letterboxd user import failed");
            ApiError::bad_request("Could not import ratings from that Letterboxd username (check that the profile is public)")
        })?;
    Ok(Json(json!({ "imported": imported })))
}

pub async fn list_critics_registry(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let disabled = db.get_disabled_registry_critics()?;
        let db_critics = db.load_all_critics()?;
        let counts: std::collections::HashMap<String, i64> = db_critics
            .iter()
            .map(|c| (c.critic_id.clone(), c.scored_count))
            .collect();
        let builtin: Vec<serde_json::Value> = load_builtin_critics_registry()
            .into_iter()
            .map(|entry| {
                let scored_count = counts.get(&entry.critic_id).copied().unwrap_or(0);
                let enabled = entry.enabled && !disabled.contains(&entry.critic_id);
                json!({
                    "critic_id": entry.critic_id,
                    "name": entry.name,
                    "publication": entry.publication,
                    "feed_url": entry.feed_url,
                    "kind": entry.kind,
                    "enabled": enabled,
                    "scored_count": scored_count,
                })
            })
            .collect();
        Ok(json!({
            "builtin": builtin,
            "total_critics_in_db": db_critics.len(),
        }))
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("registry query failed: {e}")))??;
    Ok(Json(res))
}

pub async fn toggle_registry_critic(
    State(state): State<AppState>,
    Json(req): Json<ToggleRegistryCriticRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let cid = req.critic_id.trim().to_string();
    if cid.is_empty() || cid.len() > 128 {
        return Err(ApiError::bad_request("invalid critic_id"));
    }
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || db.set_registry_critic_enabled(&cid, req.enabled))
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("toggle critic failed: {e}")))??;
    Ok(Json(json!({ "ok": true, "enabled": req.enabled })))
}

pub async fn matched_critics(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.db.clone();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let cached = get_cached_critic_state(&db)?;
        let ratings = db.list_user_ratings()?;
        let anti_critics = extract_anti_critics(&cached.matched);
        Ok(json!({
            "user_mean": (cached.user_mean * 10.0).round() / 10.0,
            "user_stddev": (cached.user_std * 10.0).round() / 10.0,
            "rated_count": ratings.iter().filter(|r| !r.skipped && r.score_0_100.is_some()).count(),
            "critics": cached.matched,
            "anti_critics": anti_critics,
            "ratings": ratings,
        }))
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("matched critics task failed: {e}")))??;

    Ok(Json(res))
}

pub async fn list_outliers(
    State(state): State<AppState>,
    Query(params): Query<OutliersParams>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let min_critics = params.min_critics.unwrap_or(20).max(2);
    let limit = params.limit.unwrap_or(50).clamp(1, 250);
    let db = state.db.clone();

    let items = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let mut rows = db.list_outlier_movies(min_critics, limit)?;
        if rows.is_empty() && min_critics > 2 {
            rows = db.list_outlier_movies(2, limit)?;
        }
        Ok(rows)
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("outliers task failed: {e}")))??;

    Ok(Json(json!({ "items": items })))
}

pub async fn following_feed(
    State(state): State<AppState>,
    Query(params): Query<FollowingParams>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let min_critic_score = validate_opt_finite("min_critic_score", params.min_critic_score)?
        .unwrap_or(80.0)
        .clamp(0.0, 100.0);
    let limit = params.limit.unwrap_or(50).clamp(1, 200);
    let db = state.db.clone();
    let jf_url = state.config().jellyfin.effective_public_url();

    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let (matched, items) = build_following_feed(
            &db,
            min_critic_score,
            params.not_in_library,
            params.unwatched,
            limit,
            jf_url.as_deref(),
        )?;
        Ok(json!({
            "matched_critics_count": matched.iter().filter(|c| c.weight > 0.15).count(),
            "items": items,
        }))
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("following feed task failed: {e}")))??;

    Ok(Json(res))
}

pub async fn import_critics(
    State(state): State<AppState>,
    Json(req): Json<ImportCriticsRequest>,
) -> Result<Json<CriticImportSummary>, ApiError> {
    if let Some(rss_url) = req
        .rss_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let critic_id = req
            .critic_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ApiError::bad_request("critic_id is required for RSS import"))?;
        if critic_id.chars().count() > 128 {
            return Err(ApiError::bad_request("critic_id is too long"));
        }

        let name = req
            .critic_name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| critic_id.clone());
        let critic = CriticInput {
            critic_id,
            name,
            publication: req.publication,
            feed_url: Some(rss_url.to_string()),
        };
        let summary = import_rss_critic_feed(&state.db, &critic, rss_url)
            .await
            .map_err(|err| {
                error!(error = %format!("{err:#}"), "RSS critic feed import failed");
                ApiError::bad_request("Failed to validate, fetch, or parse public RSS critic feed")
            })?;
        return Ok(Json(summary));
    }

    let content = req.content.ok_or_else(|| {
        ApiError::bad_request("either 'content' (JSON/YAML) or 'rss_url' is required")
    })?;
    if content.len() > MAX_CORPUS_BYTES {
        return Err(ApiError::bad_request(
            "critic corpus payload exceeds 20 MiB limit",
        ));
    }

    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<CriticImportSummary, ApiError> {
        let (critics, reviews) = parse_critic_corpus(&content)
            .map_err(|e| ApiError::bad_request(format!("failed to parse critic corpus: {e}")))?;
        db.import_critic_corpus(&critics, &reviews)
            .map_err(ApiError::internal)
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("critic import task failed: {e}")))??;

    Ok(Json(result))
}

pub async fn list_auto_pull_rules(
    State(state): State<AppState>,
) -> Result<Json<Vec<AutoPullRuleRow>>, ApiError> {
    let db = state.db.clone();
    let rules = tokio::task::spawn_blocking(move || db.list_auto_pull_rules())
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("rules query failed: {e}")))??;
    Ok(Json(rules))
}

pub async fn create_auto_pull_rule(
    State(state): State<AppState>,
    Json(mut req): Json<CreateAutoPullRuleRequest>,
) -> Result<Json<AutoPullRuleRow>, ApiError> {
    let name = req.name.trim().to_string();
    if name.is_empty() || name.chars().count() > MAX_RULE_NAME_CHARS {
        return Err(ApiError::bad_request(format!(
            "rule name is required and must be at most {MAX_RULE_NAME_CHARS} characters"
        )));
    }
    let min_pred = validate_finite("min_predicted_score", req.rule.min_predicted_score)?;
    let min_crit = validate_finite("min_critic_score", req.rule.min_critic_score)?;
    if !(0.0..=100.0).contains(&min_pred) || !(0.0..=100.0).contains(&min_crit) {
        return Err(ApiError::bad_request(
            "rule score thresholds must be between 0 and 100",
        ));
    }
    if req.rule.max_grabs_per_run > 50 {
        return Err(ApiError::bad_request(
            "max_grabs_per_run must be at most 50",
        ));
    }
    if let Some(y) = req.rule.min_year
        && !(1880..=2100).contains(&y)
    {
        return Err(ApiError::bad_request(
            "min_year must be between 1880 and 2100",
        ));
    }
    req.rule.min_predicted_score = min_pred;
    req.rule.min_critic_score = min_crit;

    let db = state.db.clone();
    let created = tokio::task::spawn_blocking(move || {
        db.create_auto_pull_rule(&name, req.enabled, &req.rule)
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("create rule task failed: {e}")))??;
    Ok(Json(created))
}

pub async fn delete_auto_pull_rule(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let db = state.db.clone();
    let deleted = tokio::task::spawn_blocking(move || db.delete_auto_pull_rule(id))
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("delete rule task failed: {e}")))??;
    if deleted {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found(format!(
            "Auto-pull rule {id} not found"
        )))
    }
}

/// Evaluates enabled Auto-Pull rules (`dry_run: true` by default) and, when live, grabs matched
/// unwatched films into Radarr/Scryer under a single-flight lock to prevent duplicate grabs.
pub async fn run_auto_pull(
    State(state): State<AppState>,
    body: Option<Json<RunAutoPullRequest>>,
) -> Result<Json<AutoPullRunResult>, ApiError> {
    let dry_run = body.map(|Json(r)| r.dry_run).unwrap_or(true);
    let _autopull_guard = if !dry_run {
        Some(
            state
                .jobs
                .try_acquire_job("autopull")
                .ok_or_else(|| ApiError::conflict("Auto-Pull is already running"))?,
        )
    } else {
        None
    };
    let db = state.db.clone();

    let (rules, feed) = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let rules = db.list_auto_pull_rules()?;
        let (_, feed) = build_following_feed(&db, 70.0, false, false, 200, None)?;
        Ok((rules, feed))
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("auto-pull prep failed: {e}")))??;

    let arr_client = if !dry_run {
        Some(state.arr_client(None).map_err(|_| {
            ApiError::bad_request(
                "No *arr connector configured for live Auto-Pull (use dry_run=true to preview)",
            )
        })?)
    } else {
        None
    };

    let mut matched_candidates = Vec::new();
    let mut grabbed_ids: HashSet<String> = HashSet::new();
    let mut grabbed = 0usize;
    let mut errors = Vec::new();

    for rule_row in rules.into_iter().filter(|r| r.enabled) {
        let picks = filter_for_auto_pull(&feed, &rule_row.rule);
        for item in picks {
            if grabbed_ids.contains(&item.imdb_id) {
                continue;
            }
            let mut did_grab = false;
            if let Some(client) = &arr_client {
                let mapped_profile = {
                    let cfg = state.config();
                    let db_tg = state.db.clone();
                    let id_tg = item.imdb_id.clone();
                    match tokio::task::spawn_blocking(move || db_tg.get_transfer_guide(&id_tg))
                        .await
                    {
                        Ok(Ok(Some(guide))) => cfg
                            .transfers
                            .profile_mappings
                            .profile_for_tier(guide.video_tier)
                            .map(String::from),
                        _ => None,
                    }
                };
                let req = AddMovieRequest {
                    imdb_id: item.imdb_id.clone(),
                    tmdb_id: item.tmdb_id,
                    title: item.title.clone(),
                    year: item.year,
                    search_now: true,
                    quality_profile_override: mapped_profile,
                };
                match client.add_movie(&req).await {
                    Ok(added) => {
                        did_grab = true;
                        grabbed += 1;
                        grabbed_ids.insert(item.imdb_id.clone());
                        let db_mark = state.db.clone();
                        let id = item.imdb_id.clone();
                        let tmdb = item.tmdb_id;
                        let profile_names = state.radarr_profile_names().await;
                        let applied_pid = added.quality_profile_id.clone();
                        let applied_pname = applied_pid
                            .as_deref()
                            .and_then(|pid| profile_names.get(pid).cloned());
                        match tokio::task::spawn_blocking(move || {
                            db_mark.mark_arr_grabbed(
                                &id,
                                tmdb,
                                &added.source,
                                &added.arr_id,
                                added.monitored,
                                applied_pid.as_deref(),
                                applied_pname.as_deref(),
                            )
                        })
                        .await
                        {
                            Ok(Ok(())) => {}
                            Ok(Err(err)) => {
                                warn!(imdb_id = %item.imdb_id, error = %err, "mark_arr_grabbed failed after auto-pull");
                            }
                            Err(err) => {
                                warn!(imdb_id = %item.imdb_id, error = %err, "mark_arr_grabbed task join failed");
                            }
                        }
                    }
                    Err(err) => {
                        error!(
                            imdb_id = %item.imdb_id,
                            title = %item.title,
                            error = %format!("{err:#}"),
                            "auto-pull add_movie failed"
                        );
                        errors.push(format!(
                            "{} ({}): failed to add to *arr (see server logs)",
                            item.title, item.imdb_id
                        ));
                    }
                }
            }

            matched_candidates.push(AutoPullCandidateSummary {
                rule_name: rule_row.name.clone(),
                imdb_id: item.imdb_id.clone(),
                title: item.title.clone(),
                year: item.year,
                predicted_score: item.predicted_score,
                grabbed: did_grab,
            });
        }

        if !dry_run {
            let db_touch = state.db.clone();
            let rid = rule_row.id;
            match tokio::task::spawn_blocking(move || db_touch.mark_auto_pull_rule_run(rid)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    warn!(rule_id = rid, error = %err, "mark_auto_pull_rule_run failed");
                }
                Err(err) => {
                    warn!(rule_id = rid, error = %err, "mark_auto_pull_rule_run task join failed");
                }
            }
        }
    }

    Ok(Json(AutoPullRunResult {
        dry_run,
        matched_candidates,
        grabbed,
        errors,
    }))
}
