// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::json;

use crate::api::{ApiError, AppState, validate_finite, validate_opt_finite};
use crate::canons::{CanonPackDetail, CanonPackSummary, get_canon_detail, summarize_canons};
use crate::engine::genome::{GenomeOverride, TasteGenomeReport, compute_taste_genome};
use crate::engine::tonight::{
    TonightQuery, TonightResponse, TonightScope, TonightTone, pick_tonight_movies,
};

const VALID_OVERRIDE_FEATURE_TYPES: &[&str] = &[
    "director",
    "cinematographer",
    "composer",
    "writer",
    "genre",
    "decade",
    "country",
    "language",
    "keyword",
    "tag",
];
const MAX_OVERRIDE_TEXT_CHARS: usize = 128;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct GenomeParams {
    pub serendipity: Option<f64>,
    pub limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct TonightParams {
    pub scope: Option<TonightScope>,
    pub max_runtime_min: Option<i32>,
    pub tone: Option<TonightTone>,
    pub serendipity: Option<f64>,
    pub offset: Option<usize>,
}

pub async fn get_genome(
    State(state): State<AppState>,
    Query(params): Query<GenomeParams>,
) -> Result<Json<TasteGenomeReport>, ApiError> {
    let alpha = validate_opt_finite("serendipity", params.serendipity)?
        .unwrap_or(0.35)
        .clamp(0.0, 1.5);
    let limit = params.limit.unwrap_or(24).clamp(1, 100);
    let db = state.db.clone();
    let jf_url = state.config().jellyfin.effective_public_url();

    let report = tokio::task::spawn_blocking(move || {
        compute_taste_genome(&db, alpha, limit, jf_url.as_deref())
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("genome task failed: {e}")))??;

    Ok(Json(report))
}

pub async fn upsert_genome_override(
    State(state): State<AppState>,
    Json(mut ov): Json<GenomeOverride>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ov.feature_key = ov.feature_key.trim().to_string();
    ov.feature_type = ov.feature_type.trim().to_ascii_lowercase();
    ov.label = ov.label.trim().to_string();

    if ov.feature_key.is_empty() || ov.feature_key.chars().count() > MAX_OVERRIDE_TEXT_CHARS {
        return Err(ApiError::bad_request(format!(
            "feature_key is required and must be at most {MAX_OVERRIDE_TEXT_CHARS} characters"
        )));
    }
    if ov.label.chars().count() > MAX_OVERRIDE_TEXT_CHARS {
        return Err(ApiError::bad_request(format!(
            "label must be at most {MAX_OVERRIDE_TEXT_CHARS} characters"
        )));
    }
    if !VALID_OVERRIDE_FEATURE_TYPES.contains(&ov.feature_type.as_str()) {
        return Err(ApiError::bad_request(format!(
            "unsupported feature_type '{}'",
            ov.feature_type
        )));
    }
    let mult = validate_finite("multiplier", ov.multiplier)?;
    if !(0.0..=3.0).contains(&mult) {
        return Err(ApiError::bad_request(
            "multiplier must be between 0.0 and 3.0",
        ));
    }

    let db = state.db.clone();
    tokio::task::spawn_blocking(move || db.upsert_genome_override(&ov))
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("override save task failed: {e}")))??;
    Ok(Json(json!({ "saved": true })))
}

pub async fn delete_genome_override(
    State(state): State<AppState>,
    Path(feature_key): Path<String>,
) -> Result<StatusCode, ApiError> {
    let db = state.db.clone();
    let deleted = tokio::task::spawn_blocking(move || db.delete_genome_override(&feature_key))
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("override delete task failed: {e}")))??;
    if deleted {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("override not found"))
    }
}

pub async fn get_tonight(
    State(state): State<AppState>,
    Query(params): Query<TonightParams>,
) -> Result<Json<TonightResponse>, ApiError> {
    let serendipity = validate_opt_finite("serendipity", params.serendipity)?
        .unwrap_or(0.25)
        .clamp(0.0, 1.5);
    let query = TonightQuery {
        scope: params.scope.unwrap_or_default(),
        max_runtime_min: params.max_runtime_min.filter(|&m| m > 0),
        tone: params.tone.unwrap_or_default(),
        serendipity,
        offset: params.offset.unwrap_or(0),
    };
    let db = state.db.clone();
    let jf_url = state.config().jellyfin.effective_public_url();

    let resp =
        tokio::task::spawn_blocking(move || pick_tonight_movies(&db, &query, jf_url.as_deref()))
            .await
            .map_err(|e| ApiError::internal(anyhow::anyhow!("tonight task failed: {e}")))??;

    Ok(Json(resp))
}

pub async fn list_canons(
    State(state): State<AppState>,
) -> Result<Json<Vec<CanonPackSummary>>, ApiError> {
    let db = state.db.clone();
    let canons_dir = state.config().server.canons_dir.clone();
    let summaries =
        tokio::task::spawn_blocking(move || summarize_canons(&db, canons_dir.as_deref()))
            .await
            .map_err(|e| ApiError::internal(anyhow::anyhow!("canons list task failed: {e}")))??;
    Ok(Json(summaries))
}

pub async fn get_canon(
    State(state): State<AppState>,
    Path(pack_id): Path<String>,
) -> Result<Json<CanonPackDetail>, ApiError> {
    let db = state.db.clone();
    let canons_dir = state.config().server.canons_dir.clone();
    let jf_url = state.config().jellyfin.effective_public_url();

    let detail = tokio::task::spawn_blocking(move || {
        get_canon_detail(&db, canons_dir.as_deref(), &pack_id, jf_url.as_deref())
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("canon detail task failed: {e}")))??;

    match detail {
        Some(d) => Ok(Json(d)),
        None => Err(ApiError::not_found("Canon pack not found")),
    }
}
