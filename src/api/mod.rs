// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

pub mod actions;
pub mod browse;
pub mod calibrate;
pub mod collections;
pub mod export;
pub mod franchises;
pub mod genome;
pub mod library_browse;
pub mod people;
pub mod setup;
pub mod sse;
pub mod thread;
pub mod transfers;

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use reqwest::Client;
use serde_json::json;

use crate::config::AppConfig;
use crate::connectors::ArrClient;
use crate::connectors::radarr::RadarrClient;
use crate::connectors::scryer::ScryerClient;
use crate::db::Database;
use crate::ingest::JobHub;

#[derive(Clone)]
pub struct AppState {
    config_store: Arc<RwLock<Arc<AppConfig>>>,
    pub setup_lock: Arc<tokio::sync::Mutex<()>>,
    pub config_path: PathBuf,
    pub db: Database,
    /// Streaming HTTP client (for large IMDb gzipped downloads).
    pub http: Client,
    /// Hardened no-redirect, bounded-timeout HTTP client for connectors & metadata APIs.
    pub connector_http: Client,
    pub jobs: JobHub,
}

impl AppState {
    pub fn new(
        config: AppConfig,
        config_path: PathBuf,
        db: Database,
        http: Client,
        connector_http: Client,
        jobs: JobHub,
    ) -> Self {
        Self {
            config_store: Arc::new(RwLock::new(Arc::new(config))),
            setup_lock: Arc::new(tokio::sync::Mutex::new(())),
            config_path,
            db,
            http,
            connector_http,
            jobs,
        }
    }

    /// Returns a lock-free snapshot of the current runtime configuration.
    pub fn config(&self) -> Arc<AppConfig> {
        let guard = self.config_store.read().unwrap_or_else(|e| e.into_inner());
        Arc::clone(&guard)
    }

    /// Atomically swaps the active runtime configuration (used by the Setup Wizard).
    pub fn replace_config(&self, next: AppConfig) {
        let mut guard = self.config_store.write().unwrap_or_else(|e| e.into_inner());
        *guard = Arc::new(next);
        self.db.cache().invalidate_radarr_profile_names();
        self.db.bump_library();
    }

    /// Returns cached Radarr quality profile metadata (5-minute TTL), populating both
    /// full capability profiles and name-only lookup map in a single Radarr request.
    pub(crate) async fn radarr_profiles(
        &self,
    ) -> Arc<HashMap<String, crate::connectors::radarr::RadarrQualityProfile>> {
        let cfg = self.config();
        if !cfg.radarr.is_configured() {
            return Arc::new(HashMap::new());
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        cfg.radarr.url.hash(&mut hasher);
        let fp = hasher.finish();
        if let Some(cached) = self.db.cache().get_radarr_profiles(fp) {
            return cached;
        }
        let client = RadarrClient::new(self.connector_http.clone(), &cfg.radarr);
        let mut profiles = HashMap::new();
        let mut names = HashMap::new();
        if let Ok(opts) = client.fetch_options().await {
            for p in opts.quality_profiles {
                let id_str = p.id.to_string();
                names.insert(id_str.clone(), p.name.clone());
                profiles.insert(id_str, p);
            }
            self.db.cache().set_radarr_profile_names(fp, names);
            self.db.cache().set_radarr_profiles(fp, profiles)
        } else {
            Arc::new(profiles)
        }
    }

    /// Returns cached Radarr quality profile names (5-minute TTL) so interactive Library Browse
    /// and Transfer Audit clicks never block on an external Radarr HTTP round-trip.
    pub(crate) async fn radarr_profile_names(&self) -> Arc<HashMap<String, String>> {
        let cfg = self.config();
        if !cfg.radarr.is_configured() {
            return Arc::new(HashMap::new());
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        cfg.radarr.url.hash(&mut hasher);
        let fp = hasher.finish();
        if let Some(cached) = self.db.cache().get_radarr_profile_names(fp) {
            return cached;
        }
        let profiles = self.radarr_profiles().await;
        if let Some(cached) = self.db.cache().get_radarr_profile_names(fp) {
            return cached;
        }
        Arc::new(
            profiles
                .iter()
                .map(|(k, v)| (k.clone(), v.name.clone()))
                .collect(),
        )
    }

    /// Resolves the requested (`"radarr"` or `"scryer"`) or default configured `*arr` client.
    pub(crate) fn arr_client(&self, target: Option<&str>) -> Result<Box<dyn ArrClient>, ApiError> {
        let cfg = self.config();
        match target {
            Some("radarr") => {
                if !cfg.radarr.is_configured() {
                    return Err(ApiError::bad_request("Radarr is not configured/enabled"));
                }
                Ok(Box::new(RadarrClient::new(
                    self.connector_http.clone(),
                    &cfg.radarr,
                )))
            }
            Some("scryer") => {
                if !cfg.scryer.is_configured() {
                    return Err(ApiError::bad_request("Scryer is not configured/enabled"));
                }
                Ok(Box::new(ScryerClient::new(
                    self.connector_http.clone(),
                    &cfg.scryer,
                )))
            }
            Some(other) => Err(ApiError::bad_request(format!(
                "unsupported target '{other}'; expected 'radarr' or 'scryer'"
            ))),
            None => {
                if cfg.scryer.is_configured() {
                    Ok(Box::new(ScryerClient::new(
                        self.connector_http.clone(),
                        &cfg.scryer,
                    )))
                } else if cfg.radarr.is_configured() {
                    Ok(Box::new(RadarrClient::new(
                        self.connector_http.clone(),
                        &cfg.radarr,
                    )))
                } else {
                    Err(ApiError::bad_request(
                        "No *arr connector (Scryer or Radarr) is configured/enabled",
                    ))
                }
            }
        }
    }
}

pub(crate) fn default_true() -> bool {
    true
}

pub(crate) fn validate_finite(name: &str, val: f64) -> Result<f64, ApiError> {
    if val.is_finite() {
        Ok(val)
    } else {
        Err(ApiError::bad_request(format!(
            "parameter '{name}' must be a finite number"
        )))
    }
}

pub(crate) fn validate_opt_finite(name: &str, val: Option<f64>) -> Result<Option<f64>, ApiError> {
    match val {
        Some(v) => Ok(Some(validate_finite(name, v)?)),
        None => Ok(None),
    }
}

pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

impl ApiError {
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: msg.into(),
        }
    }

    pub fn conflict(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: msg.into(),
        }
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: msg.into(),
        }
    }

    pub fn internal(err: anyhow::Error) -> Self {
        tracing::error!(error = %format!("{err:#}"), "internal api error");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "Internal server error".to_string(),
        }
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(value: anyhow::Error) -> Self {
        Self::internal(value)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/status", get(actions::status))
        .route("/setup/status", get(setup::get_setup_status))
        .route("/setup/config", post(setup::save_setup_config))
        .route("/setup/complete", post(setup::complete_setup))
        .route("/genres", get(browse::genres))
        .route("/views", get(browse::list_views).post(browse::create_view))
        .route("/views/{id}", delete(browse::delete_view))
        .route("/movies", get(browse::list_movies))
        .route("/movies/{imdb_id}", get(thread::get_movie))
        .route("/thread/{imdb_id}", get(thread::get_thread))
        .route("/sync/imdb", post(actions::trigger_imdb_sync))
        .route("/sync/library", post(actions::trigger_library_sync))
        .route("/sync/enrich", post(actions::trigger_enrich_sync))
        .route("/sync/critics", post(actions::trigger_critics_sync))
        .route("/actions/grab", post(actions::grab_movie))
        .route("/actions/grab-batch", post(actions::grab_batch))
        .route(
            "/actions/apply-profile",
            post(transfers::apply_quality_profile),
        )
        .route(
            "/actions/set-monitored",
            post(transfers::set_monitored_batch),
        )
        .route(
            "/actions/search-missing",
            post(transfers::search_missing_movies),
        )
        .route(
            "/actions/rescan-movies",
            post(transfers::rescan_library_movies),
        )
        .route(
            "/actions/releases",
            get(transfers::list_interactive_releases),
        )
        .route(
            "/actions/grab-release",
            post(transfers::grab_interactive_release),
        )
        .route("/library/browse", get(library_browse::browse_library))
        .route("/library/events", get(transfers::list_library_events))
        .route("/transfers", get(transfers::browse_transfers))
        .route("/transfers/audit", get(transfers::audit_transfers))
        .route("/transfers/sync", post(transfers::sync_transfers))
        .route("/transfers/{imdb_id}", get(transfers::get_transfer_by_imdb))
        .route("/people/{tmdb_id}", get(people::get_person_detail))
        .route(
            "/franchises/incomplete",
            get(franchises::list_incomplete_franchises),
        )
        .route(
            "/collections/jellyfin",
            get(collections::list_jellyfin_collections)
                .put(collections::upsert_jellyfin_collection),
        )
        .route(
            "/collections/jellyfin/remote",
            get(collections::list_remote_jellyfin_collections),
        )
        .route(
            "/collections/jellyfin/import",
            post(collections::import_remote_jellyfin_collection),
        )
        .route(
            "/collections/jellyfin/sync-all",
            post(collections::sync_all_jellyfin_collections),
        )
        .route(
            "/collections/jellyfin/add-items",
            post(collections::add_items_to_jellyfin_collection),
        )
        .route(
            "/collections/jellyfin/{id}",
            delete(collections::delete_jellyfin_collection),
        )
        .route(
            "/collections/jellyfin/{id}/sync",
            post(collections::sync_single_jellyfin_collection),
        )
        .route("/export/backup.json", get(export::export_backup_json))
        .route("/export/letterboxd.csv", get(export::export_letterboxd_csv))
        .route("/connectors/test", post(actions::test_connectors))
        .route("/connectors/radarr/options", get(actions::radarr_options))
        .route("/calibrate/next", get(calibrate::next_pick))
        .route("/calibrate/rate", post(calibrate::rate_movie))
        .route("/calibrate/skip", post(calibrate::skip_movie))
        .route("/calibrate/critics", get(calibrate::matched_critics))
        .route(
            "/calibrate/critics/{critic_id}/mute",
            post(calibrate::toggle_mute_critic),
        )
        .route(
            "/calibrate/import-jellyfin",
            post(calibrate::import_jellyfin_ratings),
        )
        .route(
            "/calibrate/import-letterboxd",
            post(calibrate::import_letterboxd_user),
        )
        .route("/calibrate/outliers", get(calibrate::list_outliers))
        .route("/following", get(calibrate::following_feed))
        .route("/critics/import", post(calibrate::import_critics))
        .route("/critics/registry", get(calibrate::list_critics_registry))
        .route(
            "/critics/registry/toggle",
            post(calibrate::toggle_registry_critic),
        )
        .route(
            "/autopull/rules",
            get(calibrate::list_auto_pull_rules).post(calibrate::create_auto_pull_rule),
        )
        .route(
            "/autopull/rules/{id}",
            delete(calibrate::delete_auto_pull_rule),
        )
        .route("/autopull/run", post(calibrate::run_auto_pull))
        .route("/genome", get(genome::get_genome))
        .route("/genome/overrides", put(genome::upsert_genome_override))
        .route(
            "/genome/overrides/{feature_key}",
            delete(genome::delete_genome_override),
        )
        .route("/tonight", get(genome::get_tonight))
        .route("/canons", get(genome::list_canons))
        .route("/canons/{pack_id}", get(genome::get_canon))
        .route("/jobs/stream", get(sse::job_stream))
        .fallback(api_not_found)
        .with_state(state)
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({
        "ok": true,
        "name": "cinegraph",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn api_not_found() -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "API endpoint not found" })),
    )
}
