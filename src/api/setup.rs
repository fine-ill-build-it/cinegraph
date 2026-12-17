// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::api::{ApiError, AppState};
use crate::config::{AppConfig, PublicStatusConfig, SecretString, url_origin_key};

const META_ONBOARDING_KEY: &str = "onboarding_completed";

#[derive(Debug, Serialize)]
pub struct SetupStatusResponse {
    pub onboarding_completed: bool,
    pub catalog_empty: bool,
    pub total_movies: i64,
    pub has_any_connector: bool,
    pub has_enrichment_key: bool,
    pub config_writable: bool,
    pub config: PublicStatusConfig,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct RadarrPatch {
    pub enabled: Option<bool>,
    pub url: Option<String>,
    pub api_key: Option<String>,
    pub clear_api_key: bool,
    pub quality_profile_id: Option<i64>,
    pub root_folder_path: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ScryerPatch {
    pub enabled: Option<bool>,
    pub url: Option<String>,
    pub api_key: Option<String>,
    pub clear_api_key: bool,
    pub quality_profile_id: Option<String>,
    pub root_folder_path: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct JellyfinPatch {
    pub enabled: Option<bool>,
    pub url: Option<String>,
    pub api_key: Option<String>,
    pub clear_api_key: bool,
    pub user_id: Option<String>,
    pub public_url: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PlexPatch {
    pub enabled: Option<bool>,
    pub url: Option<String>,
    pub token: Option<String>,
    pub clear_token: bool,
    pub public_url: Option<String>,
    pub section_ids: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct EmbyPatch {
    pub enabled: Option<bool>,
    pub url: Option<String>,
    pub api_key: Option<String>,
    pub clear_api_key: bool,
    pub user_id: Option<String>,
    pub public_url: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct TransfersPatch {
    pub remote_url: Option<String>,
    pub profile_mappings: Option<crate::engine::transfers::TransferProfileMappings>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SetupConfigPatch {
    pub imdb_min_votes: Option<i64>,
    pub tmdb_api_key: Option<String>,
    pub clear_tmdb_api_key: bool,
    pub tmdb_paid: Option<bool>,
    pub omdb_api_key: Option<String>,
    pub clear_omdb_api_key: bool,
    pub omdb_paid: Option<bool>,
    pub radarr: Option<RadarrPatch>,
    pub scryer: Option<ScryerPatch>,
    pub jellyfin: Option<JellyfinPatch>,
    pub plex: Option<PlexPatch>,
    pub emby: Option<EmbyPatch>,
    pub transfers: Option<TransfersPatch>,
}

#[derive(Debug, Serialize)]
pub struct SetupSaveResponse {
    pub saved: bool,
    pub persisted_to_disk: bool,
    pub config: PublicStatusConfig,
}

#[derive(Debug, Deserialize)]
pub struct SetupCompleteRequest {
    #[serde(default = "crate::api::default_true")]
    pub completed: bool,
}

/// Prevents credential exfiltration by rejecting connector URL origin changes (including
/// clearing a URL or assigning a new URL onto a pre-populated key) when no new API key is supplied.
fn ensure_url_swap_not_exfiltrating_key(
    name: &str,
    old_url: &str,
    new_url: &str,
    had_existing_key: bool,
    supplied_new_key: bool,
    clearing_key: bool,
) -> Result<(), ApiError> {
    if !had_existing_key || supplied_new_key || clearing_key {
        return Ok(());
    }
    let old_trimmed = old_url.trim();
    let new_trimmed = new_url.trim();
    if old_trimmed.is_empty() && new_trimmed.is_empty() {
        return Ok(());
    }
    if old_trimmed.is_empty()
        || new_trimmed.is_empty()
        || url_origin_key(old_trimmed) != url_origin_key(new_trimmed)
    {
        return Err(ApiError::bad_request(format!(
            "Changing or clearing {name} URL requires re-entering or clearing its API key"
        )));
    }
    Ok(())
}

fn apply_patch(target: &mut AppConfig, patch: &SetupConfigPatch) -> Result<(), ApiError> {
    if let Some(votes) = patch.imdb_min_votes {
        if votes < 100 {
            return Err(ApiError::bad_request("imdb_min_votes must be >= 100"));
        }
        target.imdb.min_votes = votes;
    }

    if patch.clear_tmdb_api_key {
        target.tmdb.api_key = SecretString::default();
    } else if let Some(key) = patch.tmdb_api_key.as_deref().map(str::trim)
        && !key.is_empty()
    {
        target.tmdb.api_key = SecretString::new(key);
    }
    if let Some(paid) = patch.tmdb_paid {
        target.tmdb.paid = paid;
    }

    if patch.clear_omdb_api_key {
        target.omdb.api_key = SecretString::default();
    } else if let Some(key) = patch.omdb_api_key.as_deref().map(str::trim)
        && !key.is_empty()
    {
        target.omdb.api_key = SecretString::new(key);
    }
    if let Some(paid) = patch.omdb_paid {
        target.omdb.paid = paid;
    }

    if let Some(r) = &patch.radarr {
        let new_key = r
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(url) = &r.url {
            let trimmed = url.trim();
            ensure_url_swap_not_exfiltrating_key(
                "Radarr",
                &target.radarr.url,
                trimmed,
                !target.radarr.api_key.is_empty(),
                new_key.is_some(),
                r.clear_api_key,
            )?;
            target.radarr.url = trimmed.to_string();
        }
        if let Some(en) = r.enabled {
            target.radarr.enabled = en;
        }
        if r.clear_api_key {
            target.radarr.api_key = SecretString::default();
        } else if let Some(key) = new_key {
            target.radarr.api_key = SecretString::new(key);
        }
        if let Some(qp) = r.quality_profile_id {
            if qp <= 0 {
                return Err(ApiError::bad_request(
                    "radarr.quality_profile_id must be > 0",
                ));
            }
            target.radarr.quality_profile_id = qp;
        }
        if let Some(rf) = &r.root_folder_path
            && !rf.trim().is_empty()
        {
            target.radarr.root_folder_path = rf.trim().to_string();
        }
    }

    if let Some(s) = &patch.scryer {
        let new_key = s
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(url) = &s.url {
            let trimmed = url.trim();
            ensure_url_swap_not_exfiltrating_key(
                "Scryer",
                &target.scryer.url,
                trimmed,
                !target.scryer.api_key.is_empty(),
                new_key.is_some(),
                s.clear_api_key,
            )?;
            target.scryer.url = trimmed.to_string();
        }
        if let Some(en) = s.enabled {
            target.scryer.enabled = en;
        }
        if s.clear_api_key {
            target.scryer.api_key = SecretString::default();
        } else if let Some(key) = new_key {
            target.scryer.api_key = SecretString::new(key);
        }
        if let Some(qp) = &s.quality_profile_id
            && !qp.trim().is_empty()
        {
            target.scryer.quality_profile_id = qp.trim().to_string();
        }
        if let Some(rf) = &s.root_folder_path
            && !rf.trim().is_empty()
        {
            target.scryer.root_folder_path = rf.trim().to_string();
        }
    }

    if let Some(j) = &patch.jellyfin {
        let new_key = j
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(url) = &j.url {
            let trimmed = url.trim();
            ensure_url_swap_not_exfiltrating_key(
                "Jellyfin",
                &target.jellyfin.url,
                trimmed,
                !target.jellyfin.api_key.is_empty(),
                new_key.is_some(),
                j.clear_api_key,
            )?;
            target.jellyfin.url = trimmed.to_string();
        }
        if let Some(en) = j.enabled {
            target.jellyfin.enabled = en;
        }
        if j.clear_api_key {
            target.jellyfin.api_key = SecretString::default();
        } else if let Some(key) = new_key {
            target.jellyfin.api_key = SecretString::new(key);
        }
        if let Some(uid) = &j.user_id {
            let trimmed = uid.trim();
            if !trimmed.is_empty()
                && (trimmed.len() > 128
                    || !trimmed
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
            {
                return Err(ApiError::bad_request("invalid Jellyfin user_id format"));
            }
            target.jellyfin.user_id = trimmed.to_string();
        }
        if let Some(pub_url) = &j.public_url {
            target.jellyfin.public_url = pub_url.trim().to_string();
        }
    }

    if let Some(p) = &patch.plex {
        let new_token = p.token.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if let Some(url) = &p.url {
            let trimmed = url.trim();
            ensure_url_swap_not_exfiltrating_key(
                "Plex",
                &target.plex.url,
                trimmed,
                !target.plex.token.is_empty(),
                new_token.is_some(),
                p.clear_token,
            )?;
            target.plex.url = trimmed.to_string();
        }
        if let Some(en) = p.enabled {
            target.plex.enabled = en;
        }
        if p.clear_token {
            target.plex.token = SecretString::default();
        } else if let Some(tok) = new_token {
            target.plex.token = SecretString::new(tok);
        }
        if let Some(pub_url) = &p.public_url {
            target.plex.public_url = pub_url.trim().to_string();
        }
        if let Some(secs) = &p.section_ids {
            target.plex.section_ids = secs
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
    }

    if let Some(e) = &patch.emby {
        let new_key = e
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(url) = &e.url {
            let trimmed = url.trim();
            ensure_url_swap_not_exfiltrating_key(
                "Emby",
                &target.emby.url,
                trimmed,
                !target.emby.api_key.is_empty(),
                new_key.is_some(),
                e.clear_api_key,
            )?;
            target.emby.url = trimmed.to_string();
        }
        if let Some(en) = e.enabled {
            target.emby.enabled = en;
        }
        if e.clear_api_key {
            target.emby.api_key = SecretString::default();
        } else if let Some(key) = new_key {
            target.emby.api_key = SecretString::new(key);
        }
        if let Some(uid) = &e.user_id {
            let trimmed = uid.trim();
            if !trimmed.is_empty()
                && (trimmed.len() > 128
                    || !trimmed
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
            {
                return Err(ApiError::bad_request("invalid Emby user_id format"));
            }
            target.emby.user_id = trimmed.to_string();
        }
        if let Some(pub_url) = &e.public_url {
            target.emby.public_url = pub_url.trim().to_string();
        }
    }

    if let Some(t) = &patch.transfers {
        if let Some(url) = &t.remote_url {
            target.transfers.remote_url = url.trim().to_string();
        }
        if let Some(pm) = &t.profile_mappings {
            let norm = |opt: &Option<String>| {
                opt.as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
            };
            target.transfers.profile_mappings.botched_4k_profile_id =
                norm(&pm.botched_4k_profile_id);
            target.transfers.profile_mappings.no_official_4k_profile_id =
                norm(&pm.no_official_4k_profile_id);
            target
                .transfers
                .profile_mappings
                .space_saver_1080p_profile_id = norm(&pm.space_saver_1080p_profile_id);
            target.transfers.profile_mappings.reference_4k_profile_id =
                norm(&pm.reference_4k_profile_id);
            target.transfers.profile_mappings.worth_it_4k_profile_id =
                norm(&pm.worth_it_4k_profile_id);
            target.transfers.profile_mappings.upscale_hdr_profile_id =
                norm(&pm.upscale_hdr_profile_id);
            target.transfers.profile_mappings.hd_1080p_profile_id = norm(&pm.hd_1080p_profile_id);
        }
    }

    target
        .validate()
        .map_err(|err| ApiError::bad_request(err.to_string()))?;
    Ok(())
}

pub async fn get_setup_status(
    State(state): State<AppState>,
) -> Result<Json<SetupStatusResponse>, ApiError> {
    let cfg = state.config();
    let db = state.db.clone();
    let config_path = state.config_path.clone();

    let (onboarding_raw, stats, config_writable) =
        tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            let onboarding = db.get_meta(META_ONBOARDING_KEY)?;
            let stats = db.get_stats()?;
            let writable = AppConfig::is_path_writable(&config_path);
            Ok((onboarding, stats, writable))
        })
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("setup status task failed: {e}")))??;

    let onboarding_completed = onboarding_raw.as_deref() == Some("true");
    let has_any_connector = cfg.radarr.is_configured()
        || cfg.scryer.is_configured()
        || cfg.jellyfin.is_configured()
        || cfg.plex.is_configured()
        || cfg.emby.is_configured();
    let has_enrichment_key = !cfg.tmdb.api_key.is_empty() || !cfg.omdb.api_key.is_empty();

    Ok(Json(SetupStatusResponse {
        onboarding_completed,
        catalog_empty: stats.total_movies == 0,
        total_movies: stats.total_movies,
        has_any_connector,
        has_enrichment_key,
        config_writable,
        config: cfg.public_status(),
    }))
}

pub async fn save_setup_config(
    State(state): State<AppState>,
    Json(patch): Json<SetupConfigPatch>,
) -> Result<Json<SetupSaveResponse>, ApiError> {
    // Serialize concurrent setup updates across read -> validate -> persist -> live swap
    let _setup_guard = state.setup_lock.lock().await;

    let mut next_live = (*state.config()).clone();
    apply_patch(&mut next_live, &patch)?;

    // Persist strictly on top of the on-disk TOML base so env-injected secrets are never dumped to disk
    let path = state.config_path.clone();
    let mut disk_base = tokio::task::spawn_blocking({
        let p = path.clone();
        move || AppConfig::load_file_only(&p)
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("config load task failed: {e}")))?
    .unwrap_or_default();

    let persisted_to_disk = match apply_patch(&mut disk_base, &patch) {
        Ok(()) => {
            tokio::task::spawn_blocking(move || match disk_base.save_to_file(&path) {
                Ok(()) => true,
                Err(err) => {
                    warn!(path = %path.display(), error = %err, "live config updated in memory but could not persist to config.toml");
                    false
                }
            })
            .await
            .unwrap_or(false)
        }
        Err(_) => false,
    };

    let public = next_live.public_status();
    let should_kick_enrich = (!next_live.tmdb.api_key.is_empty()
        || !next_live.omdb.api_key.is_empty())
        && (patch.tmdb_api_key.is_some() || patch.omdb_api_key.is_some());
    state.replace_config(next_live);

    if should_kick_enrich {
        let state_bg = state.clone();
        tokio::spawn(async move {
            let db = state_bg.db.clone();
            if let Ok(Ok(stats)) = tokio::task::spawn_blocking(move || db.get_stats()).await
                && stats.total_movies > 0
            {
                crate::api::actions::spawn_auto_enrich_if_configured(state_bg, true, 500, 75);
            }
        });
    }

    Ok(Json(SetupSaveResponse {
        saved: true,
        persisted_to_disk,
        config: public,
    }))
}

pub async fn complete_setup(
    State(state): State<AppState>,
    body: Option<Json<SetupCompleteRequest>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let completed = body.map(|Json(r)| r.completed).unwrap_or(true);
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        db.set_meta(
            META_ONBOARDING_KEY,
            if completed { "true" } else { "false" },
        )
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("setup complete task failed: {e}")))??;

    Ok(Json(
        serde_json::json!({ "onboarding_completed": completed }),
    ))
}
