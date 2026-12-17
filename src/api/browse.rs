// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::json;

use crate::api::{ApiError, AppState, validate_opt_finite};
use crate::db::movies::{BrowseFilter, BrowseResponse, SavedViewRow, SortBy, built_in_smart_views};
use crate::engine::scoring::ScoringWeights;

const MAX_VIEW_NAME_CHARS: usize = 120;
const MAX_VIEW_DESC_CHARS: usize = 500;
const MAX_VIEW_FILTER_BYTES: usize = 16 * 1024;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct BrowseParams {
    pub q: Option<String>,
    pub search: Option<String>,
    pub genre: Option<String>,
    pub year_min: Option<i32>,
    pub year_max: Option<i32>,
    pub min_votes: Option<i64>,
    pub max_votes: Option<i64>,
    pub runtime_min: Option<i32>,
    pub runtime_max: Option<i32>,
    pub min_score: Option<f64>,
    pub min_metacritic: Option<i32>,
    pub min_critic_stddev: Option<f64>,
    pub min_audience_score: Option<f64>,
    pub min_audience_minus_critic: Option<f64>,
    pub max_polarization: bool,
    pub not_in_library: bool,
    pub in_library: bool,
    pub missing_not_downloading: bool,
    pub downloading: bool,
    pub unwatched: bool,
    pub watched: bool,
    pub has_file: Option<bool>,
    pub balance: Option<f64>,
    pub serendipity: Option<f64>,
    pub w_imdb: Option<f64>,
    pub w_tmdb: Option<f64>,
    pub w_mc: Option<f64>,
    pub w_rt_c: Option<f64>,
    pub w_rt_a: Option<f64>,
    pub sort: Option<SortBy>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

pub async fn list_movies(
    State(state): State<AppState>,
    Query(params): Query<BrowseParams>,
) -> Result<Json<BrowseResponse>, ApiError> {
    let min_score = validate_opt_finite("min_score", params.min_score)?;
    let min_critic_stddev = validate_opt_finite("min_critic_stddev", params.min_critic_stddev)?;
    let min_audience_score = validate_opt_finite("min_audience_score", params.min_audience_score)?;
    let min_audience_minus_critic = validate_opt_finite(
        "min_audience_minus_critic",
        params.min_audience_minus_critic,
    )?;
    let balance = validate_opt_finite("balance", params.balance)?;
    let serendipity = validate_opt_finite("serendipity", params.serendipity)?
        .unwrap_or(0.0)
        .clamp(0.0, 1.5);
    let w_imdb = validate_opt_finite("w_imdb", params.w_imdb)?;
    let w_tmdb = validate_opt_finite("w_tmdb", params.w_tmdb)?;
    let w_mc = validate_opt_finite("w_mc", params.w_mc)?;
    let w_rt_c = validate_opt_finite("w_rt_c", params.w_rt_c)?;
    let w_rt_a = validate_opt_finite("w_rt_a", params.w_rt_a)?;

    let cfg = state.config();
    let scoring = &cfg.scoring;
    let weights = ScoringWeights::resolve(scoring, balance, w_imdb, w_tmdb, w_mc, w_rt_c, w_rt_a);

    let search = params
        .q
        .or(params.search)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let filter = BrowseFilter {
        search,
        genre: params.genre.filter(|g| !g.trim().is_empty()),
        year_min: params.year_min,
        year_max: params.year_max,
        min_votes: params.min_votes,
        max_votes: params.max_votes,
        runtime_min: params.runtime_min,
        runtime_max: params.runtime_max,
        min_score,
        min_metacritic: params.min_metacritic,
        min_critic_stddev,
        min_audience_score,
        min_audience_minus_critic,
        max_polarization: params.max_polarization,
        not_in_library: params.not_in_library,
        in_library: params.in_library,
        missing_not_downloading: params.missing_not_downloading,
        downloading: params.downloading,
        unwatched: params.unwatched,
        watched: params.watched,
        has_file: params.has_file,
        sort_by: params.sort.unwrap_or_default(),
        serendipity,
        limit: params.limit.unwrap_or(50).clamp(1, 250),
        offset: params.offset.unwrap_or(0),
        weights,
        imdb_prior_votes: scoring.imdb_prior_votes,
        tmdb_prior_votes: scoring.tmdb_prior_votes,
        global_mean: scoring.global_mean,
    };

    let db = state.db.clone();
    let jf_url = cfg.jellyfin.effective_public_url();
    let response =
        tokio::task::spawn_blocking(move || db.browse_movies(&filter, jf_url.as_deref()))
            .await
            .map_err(|e| ApiError::internal(anyhow::anyhow!("browse task failed: {e}")))??;

    Ok(Json(response))
}

pub async fn genres(State(state): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.db.clone();
    let list = tokio::task::spawn_blocking(move || db.list_genres())
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("genres task failed: {e}")))??;

    Ok(Json(json!({ "genres": list })))
}

#[derive(Debug, Deserialize)]
pub struct CreateSavedViewRequest {
    pub name: String,
    pub description: Option<String>,
    pub filter: serde_json::Value,
}

pub async fn list_views(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.db.clone();
    let saved = tokio::task::spawn_blocking(move || db.list_saved_views())
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("saved views query failed: {e}")))??;

    Ok(Json(json!({
        "built_in": built_in_smart_views(),
        "saved": saved,
    })))
}

pub async fn create_view(
    State(state): State<AppState>,
    Json(req): Json<CreateSavedViewRequest>,
) -> Result<Json<SavedViewRow>, ApiError> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiError::bad_request("view name is required"));
    }
    if name.chars().count() > MAX_VIEW_NAME_CHARS {
        return Err(ApiError::bad_request(format!(
            "view name must be at most {MAX_VIEW_NAME_CHARS} characters"
        )));
    }
    if let Some(desc) = req.description.as_deref()
        && desc.chars().count() > MAX_VIEW_DESC_CHARS
    {
        return Err(ApiError::bad_request(format!(
            "view description must be at most {MAX_VIEW_DESC_CHARS} characters"
        )));
    }
    if !req.filter.is_object() {
        return Err(ApiError::bad_request("view filter must be a JSON object"));
    }
    let filter_bytes = serde_json::to_vec(&req.filter)
        .map_err(|e| ApiError::bad_request(format!("invalid filter JSON: {e}")))?;
    if filter_bytes.len() > MAX_VIEW_FILTER_BYTES {
        return Err(ApiError::bad_request(format!(
            "view filter exceeds {MAX_VIEW_FILTER_BYTES} bytes limit"
        )));
    }

    let db = state.db.clone();
    let name_owned = name.to_string();
    let desc_owned = req
        .description
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let filter = req.filter;
    let created = tokio::task::spawn_blocking(move || {
        db.create_saved_view(&name_owned, desc_owned.as_deref(), &filter)
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("save view task failed: {e}")))??;
    Ok(Json(created))
}

pub async fn delete_view(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let db = state.db.clone();
    let deleted = tokio::task::spawn_blocking(move || db.delete_saved_view(id))
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("delete view task failed: {e}")))??;
    if deleted {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found(format!("Saved view {id} not found")))
    }
}
