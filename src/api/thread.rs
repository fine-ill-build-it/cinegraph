// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Deserialize;
use tracing::warn;

use crate::api::{ApiError, AppState, validate_opt_finite};
use crate::db::credits::MovieDetail;
use crate::db::library::parse_valid_imdb_id;
use crate::engine::thread::{ThreadQuery, ThreadResponse, ThreadWeights, pull_the_thread};
use crate::ingest::omdb::OmdbClient;
use crate::ingest::tmdb::TmdbClient;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct MovieDetailParams {
    /// If true and TMDB/OMDb keys are configured, enriches on demand when missing/stale
    pub enrich: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ThreadParams {
    pub w_director: Option<f64>,
    pub w_cinematographer: Option<f64>,
    pub w_composer: Option<f64>,
    pub w_writer_cast: Option<f64>,
    pub w_dna: Option<f64>,
    pub w_critic: Option<f64>,
    pub hide_owned: bool,
    pub only_unwatched: bool,
    pub bridge_mode: bool,
    pub limit: Option<usize>,
    pub enrich_seed: bool,
}

pub async fn get_movie(
    State(state): State<AppState>,
    Path(raw_imdb_id): Path<String>,
    Query(params): Query<MovieDetailParams>,
) -> Result<Json<MovieDetail>, ApiError> {
    let imdb_id = parse_valid_imdb_id(&raw_imdb_id)
        .ok_or_else(|| ApiError::bad_request("invalid imdb_id format (expected ttNNNNNNN)"))?;

    if params.enrich {
        let db_check = state.db.clone();
        let id_check = imdb_id.clone();
        let exists = tokio::task::spawn_blocking(move || db_check.movie_exists(&id_check))
            .await
            .map_err(|e| ApiError::internal(anyhow::anyhow!("movie exists check failed: {e}")))??;
        if exists {
            enrich_single_if_configured(&state, &imdb_id).await;
        }
    }

    let cfg = state.config();
    let db = state.db.clone();
    let scoring = cfg.scoring.clone();
    let jf_url = cfg.jellyfin.effective_public_url();
    let id_clone = imdb_id.clone();

    let detail = tokio::task::spawn_blocking(move || {
        db.get_movie_detail(&id_clone, &scoring, jf_url.as_deref())
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("movie detail task failed: {e}")))??;

    match detail {
        Some(m) => Ok(Json(m)),
        None => Err(ApiError::not_found(format!(
            "Movie {imdb_id} not found in catalog"
        ))),
    }
}

pub async fn get_thread(
    State(state): State<AppState>,
    Path(raw_imdb_id): Path<String>,
    Query(params): Query<ThreadParams>,
) -> Result<Json<ThreadResponse>, ApiError> {
    let imdb_id = parse_valid_imdb_id(&raw_imdb_id)
        .ok_or_else(|| ApiError::bad_request("invalid imdb_id format (expected ttNNNNNNN)"))?;

    let w_director = validate_opt_finite("w_director", params.w_director)?;
    let w_cinematographer = validate_opt_finite("w_cinematographer", params.w_cinematographer)?;
    let w_composer = validate_opt_finite("w_composer", params.w_composer)?;
    let w_writer_cast = validate_opt_finite("w_writer_cast", params.w_writer_cast)?;
    let w_dna = validate_opt_finite("w_dna", params.w_dna)?;
    let w_critic = validate_opt_finite("w_critic", params.w_critic)?;

    if params.enrich_seed {
        let db_check = state.db.clone();
        let id_check = imdb_id.clone();
        let exists = tokio::task::spawn_blocking(move || db_check.movie_exists(&id_check))
            .await
            .map_err(|e| ApiError::internal(anyhow::anyhow!("movie exists check failed: {e}")))??;
        if exists {
            enrich_single_if_configured(&state, &imdb_id).await;
        }
    }

    let defaults = ThreadWeights::default();
    let weights = ThreadWeights {
        director: w_director.unwrap_or(defaults.director).max(0.0),
        cinematographer: w_cinematographer
            .unwrap_or(defaults.cinematographer)
            .max(0.0),
        composer: w_composer.unwrap_or(defaults.composer).max(0.0),
        writer_cast: w_writer_cast.unwrap_or(defaults.writer_cast).max(0.0),
        dna: w_dna.unwrap_or(defaults.dna).max(0.0),
        critic_coendorsement: w_critic.unwrap_or(defaults.critic_coendorsement).max(0.0),
    };

    let query = ThreadQuery {
        weights,
        hide_owned: params.hide_owned,
        only_unwatched: params.only_unwatched,
        bridge_mode: params.bridge_mode,
        limit: params.limit.unwrap_or(12).clamp(1, 30),
    };

    let cfg = state.config();
    let db = state.db.clone();
    let scoring = cfg.scoring.clone();
    let jf_url = cfg.jellyfin.effective_public_url();
    let id_clone = imdb_id.clone();

    let result = tokio::task::spawn_blocking(move || {
        pull_the_thread(&db, &id_clone, &query, &scoring, jf_url.as_deref())
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("thread task failed: {e}")))??;

    match result {
        Some(resp) => Ok(Json(resp)),
        None => Err(ApiError::not_found(format!(
            "Seed movie {imdb_id} not found"
        ))),
    }
}

async fn enrich_single_if_configured(state: &AppState, imdb_id: &str) {
    let cfg = state.config();
    let tmdb = TmdbClient::new(state.connector_http.clone(), &cfg.tmdb);
    if tmdb.is_configured() {
        let db = state.db.clone();
        let id = imdb_id.to_string();
        let known_tmdb = match tokio::task::spawn_blocking(move || db.lookup_tmdb_id(&id)).await {
            Ok(Ok(tid)) => tid,
            Ok(Err(err)) => {
                warn!(imdb_id = imdb_id, error = %err, "lookup_tmdb_id failed before on-demand enrich");
                None
            }
            Err(err) => {
                warn!(imdb_id = imdb_id, error = %err, "lookup_tmdb_id task join failed");
                None
            }
        };
        if let Err(err) = tmdb
            .enrich_one(&state.db, &cfg.scoring, imdb_id, known_tmdb)
            .await
        {
            warn!(imdb_id = imdb_id, error = %format!("{err:#}"), "on-demand TMDB enrichment failed");
        }
    }

    let omdb = OmdbClient::new(state.connector_http.clone(), &cfg.omdb);
    if omdb.is_configured()
        && let Err(err) = omdb
            .enrich_one_cached(&state.db, &cfg.scoring, imdb_id)
            .await
    {
        warn!(imdb_id = imdb_id, error = %format!("{err:#}"), "on-demand OMDb enrichment failed");
    }
}
