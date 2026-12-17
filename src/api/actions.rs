// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};
use tracing::{error, info, warn};

use crate::api::{ApiError, AppState, default_true};
use crate::connectors::emby::EmbyClient;
use crate::connectors::jellyfin::JellyfinClient;
use crate::connectors::plex::PlexClient;
use crate::connectors::radarr::RadarrClient;
use crate::connectors::scryer::ScryerClient;
use crate::connectors::{AddMovieRequest, AddMovieResponse, ArrClient, ConnectorHealth};
use crate::db::library::parse_valid_imdb_id;
use crate::ingest::JobStatus;
use crate::ingest::critics::sync_builtin_critics;
use crate::ingest::imdb::sync_imdb_datasets;
use crate::ingest::omdb::{OmdbClient, omdb_daily_usage};
use crate::ingest::tmdb::TmdbClient;

const MIN_HTTP_IMDB_VOTES: i64 = 100;

#[derive(Debug, Default, Deserialize)]
pub struct TriggerImdbSyncRequest {
    pub min_votes: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct TriggerLibrarySyncRequest {
    /// "all" (default), "radarr", "scryer", or "jellyfin"
    pub target: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct JobStartedResponse {
    pub job_id: String,
    pub kind: String,
    pub queued: bool,
    pub queue_position: usize,
}

pub async fn status(State(state): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.db.clone();
    let (
        stats,
        omdb_used,
        omdb_limit,
        last_critics_sync_at,
        (lib_tmdb_enriched, lib_total),
        (lib_omdb_enriched, _),
    ) = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let stats = db.get_stats()?;
        let (used, limit) = omdb_daily_usage(&db);
        let last_critics = db.get_meta("last_critics_sync_at")?;
        let lib_tmdb = db.count_library_needing_tmdb()?;
        let lib_omdb = db.count_library_needing_omdb()?;
        Ok((stats, used, limit, last_critics, lib_tmdb, lib_omdb))
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("stats task failed: {e}")))??;

    Ok(Json(serde_json::json!({
        "stats": stats,
        "config": state.config().public_status(),
        "recent_jobs": state.jobs.recent_events(),
        "active_queues": state.jobs.queue_snapshot(),
        "enrichment": {
            "omdb_daily_used": omdb_used,
            "omdb_daily_limit": omdb_limit,
            "last_critics_sync_at": last_critics_sync_at,
            "library_tmdb_enriched": lib_tmdb_enriched,
            "library_omdb_enriched": lib_omdb_enriched,
            "library_total": lib_total,
        },
    })))
}

pub async fn trigger_imdb_sync(
    State(state): State<AppState>,
    body: Option<Json<TriggerImdbSyncRequest>>,
) -> Result<Json<JobStartedResponse>, ApiError> {
    let mut imdb_cfg = state.config().imdb.clone();
    if let Some(Json(req)) = body
        && let Some(votes) = req.min_votes
    {
        if votes < MIN_HTTP_IMDB_VOTES {
            return Err(ApiError::bad_request(format!(
                "min_votes must be >= {MIN_HTTP_IMDB_VOTES}"
            )));
        }
        imdb_cfg.min_votes = votes;
    }

    let slot = state
        .jobs
        .reserve_queued_job("imdb_sync", 2)
        .ok_or_else(|| {
            ApiError::conflict("IMDb sync queue is already full (wait for active run)")
        })?;
    let queue_position = slot.queue_position();
    let queued = queue_position > 0;

    let job_id = state.jobs.new_job_id();
    state.jobs.progress(
        &job_id,
        "imdb_sync",
        JobStatus::Queued,
        "queued",
        if queued {
            format!(
                "Queued IMDb sync behind active job (position {queue_position}, min_votes >= {})",
                imdb_cfg.min_votes
            )
        } else {
            format!(
                "Queued IMDb official dataset sync (min_votes >= {})",
                imdb_cfg.min_votes
            )
        },
        0,
        Some(100),
    );

    let state_clone = state.clone();
    let job_id_clone = job_id.clone();
    tokio::spawn(async move {
        let Some(_guard) = slot.acquire_run_guard().await else {
            return;
        };
        let scoring = state_clone.config().scoring.clone();
        if let Err(err) = sync_imdb_datasets(
            &state_clone.http,
            &state_clone.db,
            &imdb_cfg,
            &scoring,
            &state_clone.jobs,
            &job_id_clone,
        )
        .await
        {
            error!(error = %format!("{err:#}"), "IMDb sync job failed");
            state_clone.jobs.progress(
                &job_id_clone,
                "imdb_sync",
                JobStatus::Failed,
                "error",
                "IMDb sync failed (see server logs for details)",
                0,
                None,
            );
        } else {
            spawn_auto_enrich_if_configured(state_clone.clone(), false, 250, 75);
        }
    });

    Ok(Json(JobStartedResponse {
        job_id,
        kind: "imdb_sync".to_string(),
        queued,
        queue_position,
    }))
}

pub async fn trigger_library_sync(
    State(state): State<AppState>,
    body: Option<Json<TriggerLibrarySyncRequest>>,
) -> Result<Json<JobStartedResponse>, ApiError> {
    let target = body
        .and_then(|Json(r)| r.target)
        .unwrap_or_else(|| "all".to_string())
        .to_ascii_lowercase();

    if !matches!(
        target.as_str(),
        "all" | "radarr" | "scryer" | "jellyfin" | "plex" | "emby"
    ) {
        return Err(ApiError::bad_request(
            "target must be one of: all, radarr, scryer, jellyfin, plex, emby",
        ));
    }

    let slot = state
        .jobs
        .reserve_queued_job("library_sync", 3)
        .ok_or_else(|| ApiError::conflict("Library sync queue is full — wait a moment"))?;
    let queue_position = slot.queue_position();
    let queued = queue_position > 0;

    let job_id = state.jobs.new_job_id();
    state.jobs.progress(
        &job_id,
        "library_sync",
        JobStatus::Queued,
        "queued",
        if queued {
            format!("Queued library sync ({target}, position {queue_position} in queue)")
        } else {
            format!("Queued library sync ({target})")
        },
        0,
        Some(100),
    );

    let state_clone = state.clone();
    let job_id_clone = job_id.clone();
    tokio::spawn(async move {
        let Some(_guard) = slot.acquire_run_guard().await else {
            return;
        };
        if let Err(err) = run_library_sync(&state_clone, &target, &job_id_clone).await {
            error!(error = %format!("{err:#}"), "library sync failed");
            state_clone.jobs.progress(
                &job_id_clone,
                "library_sync",
                JobStatus::Failed,
                "error",
                "Library sync failed (see server logs for details)",
                0,
                None,
            );
        } else {
            spawn_auto_enrich_if_configured(state_clone.clone(), true, 500, 75);
        }
    });

    Ok(Json(JobStartedResponse {
        job_id,
        kind: "library_sync".to_string(),
        queued,
        queue_position,
    }))
}

pub async fn run_library_sync(state: &AppState, target: &str, job_id: &str) -> anyhow::Result<()> {
    let mut notes: Vec<String> = Vec::new();
    let mut failures: Vec<String> = Vec::new();

    let cfg = state.config();
    let run_radarr = (target == "all" || target == "radarr") && cfg.radarr.is_configured();
    let run_scryer = (target == "all" || target == "scryer") && cfg.scryer.is_configured();
    let run_jellyfin = (target == "all" || target == "jellyfin") && cfg.jellyfin.is_configured();
    let run_plex = (target == "all" || target == "plex") && cfg.plex.is_configured();
    let run_emby = (target == "all" || target == "emby") && cfg.emby.is_configured();

    if !run_radarr && !run_scryer && !run_jellyfin && !run_plex && !run_emby {
        state.jobs.progress(
            job_id,
            "library_sync",
            JobStatus::Completed,
            "done",
            "No enabled connectors configured in config.toml (Radarr, Scryer, Jellyfin, Plex, or Emby).",
            100,
            Some(100),
        );
        return Ok(());
    }

    state.jobs.progress(
        job_id,
        "library_sync",
        JobStatus::Running,
        "fetching",
        "Fetching enabled connector libraries concurrently...",
        25,
        Some(100),
    );

    // Fetch all enabled connectors concurrently over the network, then apply SQLite commits cleanly
    let radarr_fut = async {
        if !run_radarr {
            return None;
        }
        let client = RadarrClient::new(state.connector_http.clone(), &cfg.radarr);
        Some((client.source_name(), client.fetch_library().await))
    };
    let scryer_fut = async {
        if !run_scryer {
            return None;
        }
        let client = ScryerClient::new(state.connector_http.clone(), &cfg.scryer);
        Some((client.source_name(), client.fetch_library().await))
    };
    let jellyfin_fut = async {
        if !run_jellyfin {
            return None;
        }
        let client = JellyfinClient::new(state.connector_http.clone(), &cfg.jellyfin);
        Some(client.fetch_movies().await)
    };
    let plex_fut = async {
        if !run_plex {
            return None;
        }
        let client = PlexClient::new(state.connector_http.clone(), &cfg.plex);
        Some(client.fetch_movies().await)
    };
    let emby_fut = async {
        if !run_emby {
            return None;
        }
        let client = EmbyClient::new(state.connector_http.clone(), &cfg.emby);
        Some(client.fetch_movies().await)
    };

    let (radarr_res, scryer_res, jellyfin_res, plex_res, emby_res) =
        tokio::join!(radarr_fut, scryer_fut, jellyfin_fut, plex_fut, emby_fut);

    state.jobs.progress(
        job_id,
        "library_sync",
        JobStatus::Running,
        "saving",
        "Persisting synced library & watched states to SQLite...",
        75,
        Some(100),
    );

    if let Some((source, res)) = radarr_res {
        match res {
            Ok(items) => {
                let db = state.db.clone();
                match tokio::task::spawn_blocking(move || db.sync_arr_library(source, &items)).await
                {
                    Ok(Ok(summary)) => {
                        info!(
                            synced = summary.synced_count,
                            skipped = summary.skipped_without_imdb,
                            "Radarr sync complete"
                        );
                        notes.push(format!("Radarr: {} movies", summary.synced_count));
                    }
                    Ok(Err(err)) => {
                        error!(error = %format!("{err:#}"), "Radarr DB sync failed");
                        failures.push("Radarr".to_string());
                    }
                    Err(err) => {
                        error!(error = %err, "Radarr DB sync task panicked");
                        failures.push("Radarr".to_string());
                    }
                }
            }
            Err(err) => {
                error!(error = %format!("{err:#}"), "Radarr library fetch failed");
                failures.push("Radarr".to_string());
            }
        }
    }

    if let Some((source, res)) = scryer_res {
        match res {
            Ok(items) => {
                let db = state.db.clone();
                match tokio::task::spawn_blocking(move || db.sync_arr_library(source, &items)).await
                {
                    Ok(Ok(summary)) => {
                        info!(
                            synced = summary.synced_count,
                            skipped = summary.skipped_without_imdb,
                            "Scryer sync complete"
                        );
                        notes.push(format!("Scryer: {} movies", summary.synced_count));
                    }
                    Ok(Err(err)) => {
                        error!(error = %format!("{err:#}"), "Scryer DB sync failed");
                        failures.push("Scryer".to_string());
                    }
                    Err(err) => {
                        error!(error = %err, "Scryer DB sync task panicked");
                        failures.push("Scryer".to_string());
                    }
                }
            }
            Err(err) => {
                error!(error = %format!("{err:#}"), "Scryer library fetch failed");
                failures.push("Scryer".to_string());
            }
        }
    }

    if let Some(res) = jellyfin_res {
        match res {
            Ok(items) => {
                let db = state.db.clone();
                match tokio::task::spawn_blocking(move || db.sync_jellyfin_library(&items)).await {
                    Ok(Ok(summary)) => {
                        info!(
                            synced = summary.synced_count,
                            skipped = summary.skipped_without_imdb,
                            "Jellyfin sync complete"
                        );
                        notes.push(format!("Jellyfin: {} movies", summary.synced_count));
                    }
                    Ok(Err(err)) => {
                        error!(error = %format!("{err:#}"), "Jellyfin DB sync failed");
                        failures.push("Jellyfin".to_string());
                    }
                    Err(err) => {
                        error!(error = %err, "Jellyfin DB sync task panicked");
                        failures.push("Jellyfin".to_string());
                    }
                }
            }
            Err(err) => {
                error!(error = %format!("{err:#}"), "Jellyfin library fetch failed");
                failures.push("Jellyfin".to_string());
            }
        }
    }

    if let Some(res) = plex_res {
        match res {
            Ok(items) => {
                let db = state.db.clone();
                match tokio::task::spawn_blocking(move || {
                    db.sync_media_server_library("plex", &items)
                })
                .await
                {
                    Ok(Ok(summary)) => {
                        info!(
                            synced = summary.synced_count,
                            skipped = summary.skipped_without_imdb,
                            "Plex sync complete"
                        );
                        notes.push(format!("Plex: {} movies", summary.synced_count));
                    }
                    Ok(Err(err)) => {
                        error!(error = %format!("{err:#}"), "Plex DB sync failed");
                        failures.push("Plex".to_string());
                    }
                    Err(err) => {
                        error!(error = %err, "Plex DB sync task panicked");
                        failures.push("Plex".to_string());
                    }
                }
            }
            Err(err) => {
                error!(error = %format!("{err:#}"), "Plex library fetch failed");
                failures.push("Plex".to_string());
            }
        }
    }

    if let Some(res) = emby_res {
        match res {
            Ok(items) => {
                let db = state.db.clone();
                match tokio::task::spawn_blocking(move || {
                    db.sync_media_server_library("emby", &items)
                })
                .await
                {
                    Ok(Ok(summary)) => {
                        info!(
                            synced = summary.synced_count,
                            skipped = summary.skipped_without_imdb,
                            "Emby sync complete"
                        );
                        notes.push(format!("Emby: {} movies", summary.synced_count));
                    }
                    Ok(Err(err)) => {
                        error!(error = %format!("{err:#}"), "Emby DB sync failed");
                        failures.push("Emby".to_string());
                    }
                    Err(err) => {
                        error!(error = %err, "Emby DB sync task panicked");
                        failures.push("Emby".to_string());
                    }
                }
            }
            Err(err) => {
                error!(error = %format!("{err:#}"), "Emby library fetch failed");
                failures.push("Emby".to_string());
            }
        }
    }

    if notes.is_empty() && !failures.is_empty() {
        anyhow::bail!("all configured connectors failed: {}", failures.join(", "));
    }

    let summary_msg = if failures.is_empty() {
        format!("Library sync complete — {}", notes.join(" | "))
    } else {
        format!(
            "Library sync partial — {} (failed: {}; see server logs)",
            notes.join(" | "),
            failures.join(", ")
        )
    };

    state.jobs.progress(
        job_id,
        "library_sync",
        JobStatus::Completed,
        "done",
        summary_msg,
        100,
        Some(100),
    );
    if run_jellyfin {
        let st_col = state.clone();
        tokio::spawn(async move {
            crate::api::collections::sync_enabled_auto_jellyfin_collections(&st_col).await;
        });
    }
    Ok(())
}

async fn check_connector_health<F, Fut>(
    source: &'static str,
    configured: bool,
    check: F,
) -> ConnectorHealth
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<ConnectorHealth>>,
{
    if !configured {
        return ConnectorHealth {
            source: source.to_string(),
            ok: false,
            version: None,
            message: "Not enabled/configured in config.toml".to_string(),
        };
    }

    match check().await {
        Ok(h) => h,
        Err(err) => {
            warn!(connector = source, error = %format!("{err:#}"), "connector health check failed");
            ConnectorHealth {
                source: source.to_string(),
                ok: false,
                version: None,
                message: "Connection failed (check connector URL, API key, and server logs)"
                    .to_string(),
            }
        }
    }
}

pub async fn test_connectors(
    State(state): State<AppState>,
) -> Result<Json<Vec<ConnectorHealth>>, ApiError> {
    let cfg = state.config();
    let (radarr, scryer, jellyfin, plex, emby, tmdb, omdb) = tokio::join!(
        check_connector_health("radarr", cfg.radarr.is_configured(), || {
            let client = RadarrClient::new(state.connector_http.clone(), &cfg.radarr);
            async move { client.health_check().await }
        }),
        check_connector_health("scryer", cfg.scryer.is_configured(), || {
            let client = ScryerClient::new(state.connector_http.clone(), &cfg.scryer);
            async move { client.health_check().await }
        }),
        check_connector_health("jellyfin", cfg.jellyfin.is_configured(), || {
            let client = JellyfinClient::new(state.connector_http.clone(), &cfg.jellyfin);
            async move { client.health_check().await }
        }),
        check_connector_health("plex", cfg.plex.is_configured(), || {
            let client = PlexClient::new(state.connector_http.clone(), &cfg.plex);
            async move { client.health_check().await }
        }),
        check_connector_health("emby", cfg.emby.is_configured(), || {
            let client = EmbyClient::new(state.connector_http.clone(), &cfg.emby);
            async move { client.health_check().await }
        }),
        check_connector_health("tmdb", !cfg.tmdb.api_key.is_empty(), || {
            let client = TmdbClient::new(state.connector_http.clone(), &cfg.tmdb);
            async move { client.health_check().await }
        }),
        check_connector_health("omdb", !cfg.omdb.api_key.is_empty(), || {
            let client = OmdbClient::new(state.connector_http.clone(), &cfg.omdb);
            async move { client.health_check().await }
        }),
    );

    Ok(Json(vec![radarr, scryer, jellyfin, plex, emby, tmdb, omdb]))
}

pub async fn radarr_options(
    State(state): State<AppState>,
) -> Result<Json<crate::connectors::radarr::RadarrOptions>, ApiError> {
    let cfg = state.config();
    if !cfg.radarr.is_configured() {
        return Err(ApiError::bad_request("Radarr is not configured/enabled"));
    }
    let client = RadarrClient::new(state.connector_http.clone(), &cfg.radarr);
    let options = client.fetch_options().await.map_err(|err| {
        warn!(error = %format!("{err:#}"), "failed to fetch Radarr quality profiles / root folders");
        ApiError::bad_request("Could not fetch quality profiles and root folders from Radarr")
    })?;
    // Warm the shared 5-minute Radarr profile cache so Library & Transfer Audit reuse this fetch
    {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        cfg.radarr.url.hash(&mut hasher);
        let fp = hasher.finish();
        let mut names = std::collections::HashMap::with_capacity(options.quality_profiles.len());
        let mut profiles = std::collections::HashMap::with_capacity(options.quality_profiles.len());
        for p in &options.quality_profiles {
            let id_str = p.id.to_string();
            names.insert(id_str.clone(), p.name.clone());
            profiles.insert(id_str, p.clone());
        }
        state.db.cache().set_radarr_profile_names(fp, names);
        state.db.cache().set_radarr_profiles(fp, profiles);
    }
    Ok(Json(options))
}

#[derive(Debug, Deserialize)]
pub struct GrabMoviePayload {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    #[serde(default = "default_true")]
    pub search_now: bool,
    /// Optional explicit target ("radarr" or "scryer"); defaults to first configured *arr client.
    pub target: Option<String>,
    /// Optional explicit Quality Profile ID chosen by the user in the Grab Guard modal
    /// (takes precedence over automatic Transfer Guide mapping when supplied).
    pub quality_profile_override: Option<String>,
}

/// Adds a single movie to Radarr/Scryer, automatically resolving TMDB IDs and honoring either
/// an explicit `quality_profile_override` or the configured Transfer & Edition Guide mapping.
pub async fn grab_movie(
    State(state): State<AppState>,
    Json(payload): Json<GrabMoviePayload>,
) -> Result<Json<AddMovieResponse>, ApiError> {
    let imdb_id = parse_valid_imdb_id(&payload.imdb_id)
        .ok_or_else(|| ApiError::bad_request("invalid imdb_id format (expected ttNNNNNNN)"))?;
    let title = payload.title.trim().to_string();
    if title.is_empty() {
        return Err(ApiError::bad_request("title is required"));
    }
    if let Some(tid) = payload.tmdb_id
        && tid <= 0
    {
        return Err(ApiError::bad_request("tmdb_id must be a positive integer"));
    }

    let client = state.arr_client(payload.target.as_deref())?;

    // Resolve TMDB ID from local DB or live TMDB /find if available
    let mut resolved_tmdb_id = payload.tmdb_id;
    if resolved_tmdb_id.is_none() {
        let db_lookup = state.db.clone();
        let id_clone = imdb_id.clone();
        resolved_tmdb_id =
            match tokio::task::spawn_blocking(move || db_lookup.lookup_tmdb_id(&id_clone)).await {
                Ok(Ok(tid)) => tid,
                Ok(Err(err)) => {
                    warn!(imdb_id = %imdb_id, error = %err, "lookup_tmdb_id failed during grab");
                    None
                }
                Err(err) => {
                    warn!(imdb_id = %imdb_id, error = %err, "lookup_tmdb_id task join failed");
                    None
                }
            };
    }
    if resolved_tmdb_id.is_none() {
        let cfg = state.config();
        let tmdb = TmdbClient::new(state.connector_http.clone(), &cfg.tmdb);
        if tmdb.is_configured() {
            match tmdb.find_tmdb_id(&imdb_id).await {
                Ok(tid) => resolved_tmdb_id = tid,
                Err(err) => {
                    warn!(imdb_id = %imdb_id, error = %format!("{err:#}"), "TMDB find_tmdb_id failed during grab");
                }
            }
        }
    }

    // Honor explicit user-selected profile override, else fall back to Transfer & Edition Guide mapping
    let explicit_profile = payload
        .quality_profile_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    if client.source_name() == "radarr"
        && let Some(ref raw_prof) = explicit_profile
        && raw_prof.parse::<i64>().ok().filter(|&id| id > 0).is_none()
    {
        return Err(ApiError::bad_request(
            "Radarr quality_profile_override must be a positive integer",
        ));
    }
    let guide_entry = {
        let db_tg = state.db.clone();
        let id_tg = imdb_id.clone();
        tokio::task::spawn_blocking(move || db_tg.get_transfer_guide(&id_tg))
            .await
            .ok()
            .and_then(|r| r.ok())
            .flatten()
    };
    let recommended_edition = guide_entry
        .as_ref()
        .and_then(|g| g.recommended_edition.clone())
        .filter(|e| !e.trim().is_empty() && !e.trim().eq_ignore_ascii_case("theatrical"));
    let (mapped_profile, profile_from_transfer_guide) = if let Some(explicit) = explicit_profile {
        (Some(explicit), false)
    } else if let Some(ref guide) = guide_entry {
        let cfg = state.config();
        let mapped = cfg
            .transfers
            .profile_mappings
            .profile_for_tier(guide.video_tier)
            .map(String::from);
        let from_guide = mapped.is_some();
        (mapped, from_guide)
    } else {
        (None, false)
    };

    let req = AddMovieRequest {
        imdb_id: imdb_id.clone(),
        tmdb_id: resolved_tmdb_id,
        title,
        year: payload.year,
        search_now: payload.search_now,
        quality_profile_override: mapped_profile,
    };

    let mut added = client.add_movie(&req).await?;
    let profile_names = state.radarr_profile_names().await;
    added.profile_from_transfer_guide = profile_from_transfer_guide;
    added.recommended_edition = recommended_edition;
    if let Some(ref pid) = added.quality_profile_id {
        added.quality_profile_name = profile_names.get(pid).cloned();
    }

    // Immediately reflect monitored status + applied Quality Profile in local library_state cache
    let db_mark = state.db.clone();
    let arr_source = added.source.clone();
    let arr_id = added.arr_id.clone();
    let monitored = added.monitored;
    let applied_pid = added.quality_profile_id.clone();
    let applied_pname = added.quality_profile_name.clone();
    let imdb_id_log = imdb_id.clone();
    match tokio::task::spawn_blocking(move || {
        db_mark.mark_arr_grabbed(
            &imdb_id,
            resolved_tmdb_id,
            &arr_source,
            &arr_id,
            monitored,
            applied_pid.as_deref(),
            applied_pname.as_deref(),
        )
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            warn!(imdb_id = %imdb_id_log, error = %err, "mark_arr_grabbed failed after grab");
        }
        Err(err) => {
            warn!(imdb_id = %imdb_id_log, error = %err, "mark_arr_grabbed task join failed");
        }
    }

    Ok(Json(added))
}

const MAX_BATCH_GRAB_ITEMS: usize = 100;

#[derive(Debug, Clone, Deserialize)]
pub struct BatchGrabInputItem {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: Option<String>,
    pub year: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct BatchGrabRequest {
    pub items: Vec<BatchGrabInputItem>,
    pub min_score: Option<f64>,
    pub target: Option<String>,
    #[serde(default = "default_true")]
    pub search_now: bool,
    /// Fail-safe default: `false` returns an interactive preview with resolved Quality Profiles.
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BatchGrabCandidate {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub composite_score: Option<f64>,
    pub video_tier: Option<crate::db::transfers::VideoTier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_edition: Option<String>,
    pub unmapped_restrictive_tier: bool,
    pub effective_profile_id: String,
    pub effective_profile_name: String,
    pub profile_from_transfer_guide: bool,
}

#[derive(Debug, Serialize)]
pub struct BatchGrabResponse {
    pub dry_run: bool,
    pub target: String,
    pub default_profile_id: String,
    pub default_profile_name: String,
    pub candidates: Vec<BatchGrabCandidate>,
    pub skipped_already_in_library: usize,
    pub skipped_below_score: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

pub(crate) fn resolve_batch_grab_candidates(
    db: &crate::db::Database,
    items: &[BatchGrabInputItem],
    min_score: Option<f64>,
    mappings: &crate::engine::transfers::TransferProfileMappings,
    profile_names: &std::collections::HashMap<String, String>,
    default_profile_id: &str,
    default_profile_name: &str,
) -> anyhow::Result<(Vec<BatchGrabCandidate>, usize, usize)> {
    use rusqlite::{OptionalExtension, params};
    use std::collections::HashSet;

    let conn = db.conn()?;
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    let mut skipped_owned = 0usize;
    let mut skipped_score = 0usize;

    let mut stmt = conn.prepare(
        "SELECT m.tmdb_id, m.title, m.year, m.composite_score,
                COALESCE(l.in_arr, 0), COALESCE(l.has_file, 0), tg.video_tier, tg.recommended_edition
         FROM movies m
         LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
         LEFT JOIN transfer_guides tg ON tg.imdb_id = m.imdb_id
         WHERE m.imdb_id = ?1",
    )?;
    let mut tg_only = conn.prepare(
        "SELECT tg.title, tg.year, tg.video_tier, tg.recommended_edition, COALESCE(l.in_arr, 0), COALESCE(l.has_file, 0)
         FROM transfer_guides tg
         LEFT JOIN library_state l ON l.imdb_id = tg.imdb_id
         WHERE tg.imdb_id = ?1",
    )?;

    for raw in items.iter().take(MAX_BATCH_GRAB_ITEMS) {
        let Some(imdb_id) = parse_valid_imdb_id(&raw.imdb_id) else {
            continue;
        };
        if !seen.insert(imdb_id.clone()) {
            continue;
        }

        let row = stmt
            .query_row(params![imdb_id], |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<i32>>(2)?,
                    r.get::<_, Option<f64>>(3)?,
                    r.get::<_, i64>(4)? != 0,
                    r.get::<_, i64>(5)? != 0,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                ))
            })
            .optional()?;

        let (
            tmdb_id,
            title,
            year,
            composite_score,
            in_arr,
            has_file,
            raw_tier,
            recommended_edition,
        ) = if let Some(found) = row {
            (
                raw.tmdb_id.filter(|&id| id > 0).or(found.0),
                raw.title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or(found.1),
                raw.year.or(found.2),
                found.3,
                found.4,
                found.5,
                found.6,
                found.7,
            )
        } else if let Some((t_title, t_year, t_tier, t_ed, in_arr, has_file)) = tg_only
            .query_row(params![imdb_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i32>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, i64>(4)? != 0,
                    r.get::<_, i64>(5)? != 0,
                ))
            })
            .optional()?
        {
            (
                raw.tmdb_id.filter(|&id| id > 0),
                raw.title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or(t_title),
                raw.year.or(t_year),
                None,
                in_arr,
                has_file,
                t_tier,
                t_ed,
            )
        } else {
            let fallback_title = raw
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| imdb_id.clone());
            (
                raw.tmdb_id.filter(|&id| id > 0),
                fallback_title,
                raw.year,
                None,
                false,
                false,
                None,
                None,
            )
        };

        if in_arr || has_file {
            skipped_owned += 1;
            continue;
        }
        if let Some(floor) = min_score
            && composite_score.is_none_or(|s| s < floor)
        {
            skipped_score += 1;
            continue;
        }

        let video_tier = raw_tier
            .as_deref()
            .and_then(crate::db::transfers::VideoTier::parse);
        let mapped_id = video_tier
            .and_then(|vt| mappings.profile_for_tier(vt))
            .map(String::from);
        let profile_from_transfer_guide = mapped_id.is_some();
        let unmapped_restrictive_tier = !profile_from_transfer_guide
            && matches!(
                video_tier,
                Some(
                    crate::db::transfers::VideoTier::FourKBotchedStay1080p
                        | crate::db::transfers::VideoTier::NoOfficial4kStay1080p
                        | crate::db::transfers::VideoTier::Hd1080pSpaceSaver
                )
            );
        let effective_profile_id = mapped_id.unwrap_or_else(|| default_profile_id.to_string());
        let effective_profile_name = profile_names
            .get(&effective_profile_id)
            .cloned()
            .unwrap_or_else(|| {
                if !profile_from_transfer_guide && !default_profile_name.is_empty() {
                    default_profile_name.to_string()
                } else {
                    format!("Profile #{effective_profile_id}")
                }
            });

        candidates.push(BatchGrabCandidate {
            imdb_id,
            tmdb_id,
            title,
            year,
            composite_score,
            video_tier,
            recommended_edition,
            unmapped_restrictive_tier,
            effective_profile_id,
            effective_profile_name,
            profile_from_transfer_guide,
        });
    }

    Ok((candidates, skipped_owned, skipped_score))
}

/// Previews (`confirm: false`) or queues a rate-limited background batch grab (`confirm: true`)
/// of up to 100 missing films into Radarr/Scryer using mapped Transfer Guide profiles.
pub async fn grab_batch(
    State(state): State<AppState>,
    Json(payload): Json<BatchGrabRequest>,
) -> Result<Json<BatchGrabResponse>, ApiError> {
    if payload.items.is_empty() {
        return Err(ApiError::bad_request("items list cannot be empty"));
    }
    if payload.items.len() > MAX_BATCH_GRAB_ITEMS {
        return Err(ApiError::bad_request(format!(
            "at most {MAX_BATCH_GRAB_ITEMS} films may be batch-grabbed per request"
        )));
    }
    if let Some(floor) = payload.min_score
        && !floor.is_finite()
    {
        return Err(ApiError::bad_request("min_score must be a finite number"));
    }
    for item in &payload.items {
        if item.tmdb_id.is_some_and(|id| id <= 0) {
            return Err(ApiError::bad_request("tmdb_id must be a positive integer"));
        }
    }

    let target_name = payload
        .target
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());

    // Validate connector exists before previewing or grabbing
    let _client_check = state.arr_client(target_name.as_deref())?;
    let effective_target = _client_check.source_name().to_string();

    let cfg = state.config();
    let profile_names_arc = if effective_target == "radarr" {
        state.radarr_profile_names().await
    } else {
        std::sync::Arc::new(std::collections::HashMap::new())
    };
    let (default_profile_id, default_profile_name) = if effective_target == "radarr" {
        let pid = cfg.radarr.quality_profile_id.to_string();
        let pname = profile_names_arc
            .get(&pid)
            .cloned()
            .unwrap_or_else(|| format!("Profile #{pid}"));
        (pid, pname)
    } else {
        let pid = cfg.scryer.quality_profile_id.clone();
        (pid.clone(), pid)
    };

    let db = state.db.clone();
    let items_clone = payload.items.clone();
    let min_score = payload.min_score;
    let mappings = cfg.transfers.profile_mappings.clone();
    let names_clone = (*profile_names_arc).clone();
    let def_id = default_profile_id.clone();
    let def_name = default_profile_name.clone();

    let (candidates, skipped_owned, skipped_score) = tokio::task::spawn_blocking(move || {
        resolve_batch_grab_candidates(
            &db,
            &items_clone,
            min_score,
            &mappings,
            &names_clone,
            &def_id,
            &def_name,
        )
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("batch grab resolution panicked: {e}")))??;

    if !payload.confirm || candidates.is_empty() {
        return Ok(Json(BatchGrabResponse {
            dry_run: true,
            target: effective_target,
            default_profile_id,
            default_profile_name,
            candidates,
            skipped_already_in_library: skipped_owned,
            skipped_below_score: skipped_score,
            job_id: None,
        }));
    }

    let slot = state
        .jobs
        .reserve_queued_job("batch_grab", 2)
        .ok_or_else(|| ApiError::conflict("Batch grab queue is already full"))?;
    let job_id = state.jobs.new_job_id();
    let total = candidates.len();
    state.jobs.progress(
        &job_id,
        "batch_grab",
        JobStatus::Queued,
        "queued",
        format!("Queued batch grab for {total} film(s) into {effective_target}…"),
        0,
        Some(total as u64),
    );

    let state_bg = state.clone();
    let job_id_bg = job_id.clone();
    let target_bg = effective_target.clone();
    let search_now = payload.search_now;
    let cands_bg = candidates.clone();

    tokio::spawn(async move {
        let Some(_guard) = slot.acquire_run_guard().await else {
            return;
        };
        let client = match state_bg.arr_client(Some(&target_bg)) {
            Ok(c) => c,
            Err(err) => {
                state_bg.jobs.progress(
                    &job_id_bg,
                    "batch_grab",
                    JobStatus::Failed,
                    "error",
                    format!("Batch grab failed: {}", err.message),
                    0,
                    Some(total as u64),
                );
                return;
            }
        };

        let mut added_ok = 0usize;
        let mut failed_cnt = 0usize;
        let tmdb_client = {
            let cfg_bg = state_bg.config();
            let c = TmdbClient::new(state_bg.connector_http.clone(), &cfg_bg.tmdb);
            c.is_configured().then_some(c)
        };

        for (idx, item) in cands_bg.iter().enumerate() {
            let mut resolved_tmdb = item.tmdb_id;
            if resolved_tmdb.is_none()
                && let Some(ref tc) = tmdb_client
            {
                resolved_tmdb = tc.find_tmdb_id(&item.imdb_id).await.ok().flatten();
            }

            let req = AddMovieRequest {
                imdb_id: item.imdb_id.clone(),
                tmdb_id: resolved_tmdb,
                title: item.title.clone(),
                year: item.year,
                search_now,
                quality_profile_override: item
                    .profile_from_transfer_guide
                    .then(|| item.effective_profile_id.clone()),
            };

            match client.add_movie(&req).await {
                Ok(added) => {
                    added_ok += 1;
                    let db_mark = state_bg.db.clone();
                    let imdb_owned = item.imdb_id.clone();
                    let src = added.source.clone();
                    let aid = added.arr_id.clone();
                    let mon = added.monitored;
                    let eff_pid = added
                        .quality_profile_id
                        .clone()
                        .or_else(|| Some(item.effective_profile_id.clone()));
                    let eff_pname = Some(item.effective_profile_name.clone());
                    let imdb_log = imdb_owned.clone();
                    match tokio::task::spawn_blocking(move || {
                        db_mark.mark_arr_grabbed(
                            &imdb_owned,
                            resolved_tmdb,
                            &src,
                            &aid,
                            mon,
                            eff_pid.as_deref(),
                            eff_pname.as_deref(),
                        )
                    })
                    .await
                    {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => {
                            warn!(imdb_id = %imdb_log, error = %err, "mark_arr_grabbed failed during batch grab");
                        }
                        Err(err) => {
                            warn!(imdb_id = %imdb_log, error = %err, "mark_arr_grabbed task panicked during batch grab");
                        }
                    }
                }
                Err(err) => {
                    failed_cnt += 1;
                    warn!(imdb_id = %item.imdb_id, error = %format!("{err:#}"), "batch grab item failed");
                }
            }

            state_bg.jobs.progress(
                &job_id_bg,
                "batch_grab",
                JobStatus::Running,
                "grabbing",
                format!(
                    "Batch grabbed {}/{} ({} added, {} failed): {}",
                    idx + 1,
                    total,
                    added_ok,
                    failed_cnt,
                    item.title
                ),
                (idx + 1) as u64,
                Some(total as u64),
            );

            // Polite pacing between *arr writes (never fire unbounded concurrent mutations)
            if idx + 1 < total {
                tokio::time::sleep(std::time::Duration::from_millis(350)).await;
            }
        }

        state_bg.jobs.progress(
            &job_id_bg,
            "batch_grab",
            JobStatus::Completed,
            "done",
            format!("Batch grab complete — {added_ok}/{total} added to {target_bg} (failed: {failed_cnt})"),
            total as u64,
            Some(total as u64),
        );
    });

    Ok(Json(BatchGrabResponse {
        dry_run: false,
        target: effective_target,
        default_profile_id,
        default_profile_name,
        candidates,
        skipped_already_in_library: skipped_owned,
        skipped_below_score: skipped_score,
        job_id: Some(job_id),
    }))
}

#[derive(Debug, Default, Deserialize)]
pub struct TriggerEnrichRequest {
    /// "all" (default), "tmdb", or "omdb"
    pub source: Option<String>,
    /// "catalog" (default, max 500) or "library" (enriches all owned/monitored library films, max 10,000)
    pub scope: Option<String>,
    /// Optional single movie IMDb ID for immediate on-demand enrichment
    pub imdb_id: Option<String>,
    /// Batch size when enriching catalog movies (default 50, max 500; for scope="library" default 5000, max 10000)
    pub limit: Option<usize>,
}

pub async fn trigger_enrich_sync(
    State(state): State<AppState>,
    body: Option<Json<TriggerEnrichRequest>>,
) -> Result<Json<JobStartedResponse>, ApiError> {
    let req = body.map(|Json(r)| r).unwrap_or_default();
    let source = req
        .source
        .unwrap_or_else(|| "all".to_string())
        .to_ascii_lowercase();
    if !matches!(source.as_str(), "all" | "tmdb" | "omdb") {
        return Err(ApiError::bad_request(
            "source must be one of: all, tmdb, omdb",
        ));
    }

    let scope = req
        .scope
        .unwrap_or_else(|| "catalog".to_string())
        .to_ascii_lowercase();
    if !matches!(scope.as_str(), "catalog" | "library") {
        return Err(ApiError::bad_request(
            "scope must be one of: catalog, library",
        ));
    }
    let library_only = scope == "library";
    let limit = if library_only {
        req.limit.unwrap_or(5000).clamp(1, 10_000)
    } else {
        req.limit.unwrap_or(50).clamp(1, 500)
    };
    let single_imdb =
        match req
            .imdb_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => Some(parse_valid_imdb_id(raw).ok_or_else(|| {
                ApiError::bad_request("invalid imdb_id format (expected ttNNNNNNN)")
            })?),
            None => None,
        };

    let cfg = state.config();
    let want_tmdb = (source == "all" || source == "tmdb") && !cfg.tmdb.api_key.is_empty();
    let want_omdb = (source == "all" || source == "omdb") && !cfg.omdb.api_key.is_empty();

    if !want_tmdb && !want_omdb {
        return Err(ApiError::bad_request(
            "Requested metadata provider is not configured in Settings",
        ));
    }

    let tmdb_slot = if want_tmdb {
        Some(
            state
                .jobs
                .reserve_queued_job("tmdb_enrich", 4)
                .ok_or_else(|| {
                    ApiError::conflict("TMDB enrichment queue is full — wait a moment")
                })?,
        )
    } else {
        None
    };

    let omdb_slot = if want_omdb {
        Some(
            state
                .jobs
                .reserve_queued_job("omdb_enrich", 4)
                .ok_or_else(|| {
                    ApiError::conflict("OMDb enrichment queue is full — wait a moment")
                })?,
        )
    } else {
        None
    };

    let queue_position = tmdb_slot
        .as_ref()
        .map_or(0, |s| s.queue_position())
        .max(omdb_slot.as_ref().map_or(0, |s| s.queue_position()));
    let queued = queue_position > 0;
    let job_id = state.jobs.new_job_id();
    let primary_kind = if want_tmdb && !want_omdb {
        "tmdb_enrich"
    } else if want_omdb && !want_tmdb {
        "omdb_enrich"
    } else {
        "enrich"
    };

    if let Some(slot) = tmdb_slot {
        let pos = slot.queue_position();
        let tid = if want_omdb {
            state.jobs.new_job_id()
        } else {
            job_id.clone()
        };
        state.jobs.progress(
            &tid,
            "tmdb_enrich",
            JobStatus::Queued,
            "queued",
            match (&single_imdb, library_only, pos > 0) {
                (Some(id), _, _) => format!("Queued TMDB enrichment for {id}"),
                (None, true, true) => format!("Queued full-library TMDB sync (position {pos})…"),
                (None, true, false) => "Starting full-library TMDB enrichment…".to_string(),
                (None, false, true) => {
                    format!("Queued TMDB batch ({limit} films, position {pos})…")
                }
                (None, false, false) => format!("Starting TMDB batch ({limit} films)…"),
            },
            0,
            Some(100),
        );
        let state_clone = state.clone();
        let single_clone = single_imdb.clone();
        tokio::spawn(async move {
            let Some(_guard) = slot.acquire_run_guard().await else {
                return;
            };
            if let Err(err) = run_tmdb_lane(
                &state_clone,
                library_only,
                single_clone.as_deref(),
                limit,
                &tid,
                true,
            )
            .await
            {
                error!(error = %format!("{err:#}"), "TMDB enrichment job failed");
                state_clone.jobs.progress(
                    &tid,
                    "tmdb_enrich",
                    JobStatus::Failed,
                    "error",
                    "TMDB enrichment failed (see server logs for details)",
                    0,
                    None,
                );
            }
        });
    }

    if let Some(slot) = omdb_slot {
        let pos = slot.queue_position();
        let oid = if want_tmdb {
            state.jobs.new_job_id()
        } else {
            job_id.clone()
        };
        state.jobs.progress(
            &oid,
            "omdb_enrich",
            JobStatus::Queued,
            "queued",
            match (&single_imdb, library_only, pos > 0) {
                (Some(id), _, _) => format!("Queued OMDb enrichment for {id}"),
                (None, true, true) => format!("Queued full-library OMDb sync (position {pos})…"),
                (None, true, false) => "Starting full-library OMDb enrichment…".to_string(),
                (None, false, true) => {
                    format!("Queued OMDb batch ({limit} films, position {pos})…")
                }
                (None, false, false) => format!("Starting OMDb batch ({limit} films)…"),
            },
            0,
            Some(100),
        );
        let state_clone = state.clone();
        let single_clone = single_imdb.clone();
        tokio::spawn(async move {
            let Some(_guard) = slot.acquire_run_guard().await else {
                return;
            };
            if let Err(err) = run_omdb_lane(
                &state_clone,
                library_only,
                single_clone.as_deref(),
                limit,
                &oid,
                true,
            )
            .await
            {
                error!(error = %format!("{err:#}"), "OMDb enrichment job failed");
                state_clone.jobs.progress(
                    &oid,
                    "omdb_enrich",
                    JobStatus::Failed,
                    "error",
                    "OMDb enrichment failed (see server logs for details)",
                    0,
                    None,
                );
            }
        });
    }

    Ok(Json(JobStartedResponse {
        job_id,
        kind: primary_kind.to_string(),
        queued,
        queue_position,
    }))
}

async fn run_tmdb_lane(
    state: &AppState,
    library_only: bool,
    single_imdb: Option<&str>,
    limit: usize,
    job_id: &str,
    emit_if_empty: bool,
) -> anyhow::Result<()> {
    let cfg = state.config();
    let tmdb = TmdbClient::new(state.connector_http.clone(), &cfg.tmdb);
    if !tmdb.is_configured() {
        return Ok(());
    }
    let note = if let Some(id) = single_imdb {
        let db_lookup = state.db.clone();
        let id_owned = id.to_string();
        let known_tmdb =
            tokio::task::spawn_blocking(move || db_lookup.lookup_tmdb_id(&id_owned)).await??;
        let ok = tmdb
            .enrich_one(&state.db, &cfg.scoring, id, known_tmdb)
            .await?;
        format!("TMDB({id}): {}", if ok { "ok" } else { "not found" })
    } else {
        let stats = tmdb
            .enrich_batch_scoped(
                &state.db,
                &cfg.scoring,
                library_only,
                limit,
                &state.jobs,
                job_id,
            )
            .await?;
        if stats.attempted == 0 && !emit_if_empty {
            return Ok(());
        }
        format!(
            "TMDB enriched {}/{} (failed: {})",
            stats.enriched, stats.attempted, stats.failed
        )
    };
    state.jobs.progress(
        job_id,
        "tmdb_enrich",
        JobStatus::Completed,
        "done",
        note,
        100,
        Some(100),
    );
    Ok(())
}

async fn run_omdb_lane(
    state: &AppState,
    library_only: bool,
    single_imdb: Option<&str>,
    limit: usize,
    job_id: &str,
    emit_if_empty: bool,
) -> anyhow::Result<()> {
    let cfg = state.config();
    let omdb = OmdbClient::new(state.connector_http.clone(), &cfg.omdb);
    if !omdb.is_configured() {
        return Ok(());
    }
    let note = if let Some(id) = single_imdb {
        let ok = omdb.enrich_one_cached(&state.db, &cfg.scoring, id).await?;
        format!("OMDb({id}): {}", if ok { "updated" } else { "cached" })
    } else {
        let stats = omdb
            .enrich_batch_scoped(
                &state.db,
                &cfg.scoring,
                library_only,
                limit,
                &state.jobs,
                job_id,
            )
            .await?;
        if stats.attempted == 0 {
            if !emit_if_empty {
                return Ok(());
            }
            if stats.budget_exhausted {
                let db_b = state.db.clone();
                let (used, lim) = tokio::task::spawn_blocking(move || {
                    crate::ingest::omdb::omdb_daily_usage(&db_b)
                })
                .await
                .unwrap_or((900, 900));
                format!(
                    "OMDb free-tier daily budget reached ({used}/{lim}) — resets tomorrow UTC or enable Paid plan in Settings"
                )
            } else {
                "OMDb already up to date — no pending films".to_string()
            }
        } else {
            format!(
                "OMDb enriched {}/{} (failed: {})",
                stats.enriched, stats.attempted, stats.failed
            )
        }
    };
    state.jobs.progress(
        job_id,
        "omdb_enrich",
        JobStatus::Completed,
        "done",
        note,
        100,
        Some(100),
    );
    Ok(())
}

pub async fn run_enrich_sync_scoped(
    state: &AppState,
    source: &str,
    library_only: bool,
    single_imdb: Option<&str>,
    limit: usize,
    job_id: &str,
) -> anyhow::Result<()> {
    let cfg = state.config();
    let run_tmdb = (source == "all" || source == "tmdb") && !cfg.tmdb.api_key.is_empty();
    let run_omdb = (source == "all" || source == "omdb") && !cfg.omdb.api_key.is_empty();

    if !run_tmdb && !run_omdb {
        state.jobs.progress(
            job_id,
            "enrich",
            JobStatus::Completed,
            "done",
            "No TMDB or OMDb API key configured in config.toml.",
            100,
            Some(100),
        );
        return Ok(());
    }

    let (t_res, o_res) = tokio::join!(
        async {
            if run_tmdb {
                run_tmdb_lane(state, library_only, single_imdb, limit, job_id, true).await
            } else {
                Ok(())
            }
        },
        async {
            if run_omdb {
                run_omdb_lane(state, library_only, single_imdb, limit, job_id, true).await
            } else {
                Ok(())
            }
        }
    );
    t_res?;
    o_res?;
    Ok(())
}

/// Triggers an asynchronous sync of all enabled built-in and custom critic RSS feeds.
pub async fn trigger_critics_sync(
    State(state): State<AppState>,
) -> Result<Json<JobStartedResponse>, ApiError> {
    let slot = state
        .jobs
        .reserve_queued_job("critics_sync", 2)
        .ok_or_else(|| ApiError::conflict("Critics sync queue is already full"))?;
    let queue_position = slot.queue_position();
    let queued = queue_position > 0;

    let job_id = state.jobs.new_job_id();
    state.jobs.progress(
        &job_id,
        "critics_sync",
        JobStatus::Queued,
        "queued",
        if queued {
            format!("Queued critics RSS sync (position {queue_position})…")
        } else {
            "Queued built-in critics RSS sync…".to_string()
        },
        0,
        Some(100),
    );

    let state_clone = state.clone();
    let job_id_clone = job_id.clone();
    tokio::spawn(async move {
        let Some(_guard) = slot.acquire_run_guard().await else {
            return;
        };
        if let Err(err) =
            sync_builtin_critics(&state_clone.db, &state_clone.jobs, &job_id_clone).await
        {
            error!(error = %format!("{err:#}"), "critics sync failed");
            state_clone.jobs.progress(
                &job_id_clone,
                "critics_sync",
                JobStatus::Failed,
                "error",
                "Critics sync failed (see server logs for details)",
                0,
                None,
            );
        }
    });

    Ok(Json(JobStartedResponse {
        job_id,
        kind: "critics_sync".to_string(),
        queued,
        queue_position,
    }))
}

/// Quietly launches a critics RSS sync in the background if none is currently running.
pub fn spawn_critics_sync_if_idle(state: AppState) {
    let Some(guard) = state.jobs.try_acquire_job("critics_sync") else {
        return;
    };
    let job_id = state.jobs.new_job_id();
    tokio::spawn(async move {
        let _guard = guard;
        if let Err(err) = sync_builtin_critics(&state.db, &state.jobs, &job_id).await {
            warn!(error = %format!("{err:#}"), "background critics sync failed");
        }
    });
}

/// Quietly launches independent background enrichment lanes (TMDB + OMDb) when configured and idle.
pub fn spawn_auto_enrich_if_configured(
    state: AppState,
    library_only: bool,
    tmdb_limit: usize,
    omdb_limit: usize,
) {
    let cfg = state.config();
    if !cfg.tmdb.api_key.is_empty()
        && tmdb_limit > 0
        && let Some(guard) = state.jobs.try_acquire_job("tmdb_enrich")
    {
        let st = state.clone();
        let job_id = st.jobs.new_job_id();
        tokio::spawn(async move {
            let _guard = guard;
            if let Err(err) =
                run_tmdb_lane(&st, library_only, None, tmdb_limit, &job_id, false).await
            {
                warn!(error = %format!("{err:#}"), "background TMDB enrichment failed");
            }
        });
    }

    if !cfg.omdb.api_key.is_empty()
        && omdb_limit > 0
        && let Some(guard) = state.jobs.try_acquire_job("omdb_enrich")
    {
        let st = state.clone();
        let job_id = st.jobs.new_job_id();
        tokio::spawn(async move {
            let _guard = guard;
            // OmdbClient::enrich_batch_scoped checks the daily budget inside spawn_blocking
            // and returns quietly without emitting SSE when emit_if_empty == false.
            if let Err(err) =
                run_omdb_lane(&st, library_only, None, omdb_limit, &job_id, false).await
            {
                warn!(error = %format!("{err:#}"), "background OMDb enrichment failed");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::db::movies::ImdbMovieInput;
    use crate::engine::scoring::ScoringConfig;
    use crate::engine::transfers::TransferProfileMappings;
    use std::collections::HashMap;

    #[test]
    fn batch_grab_resolves_mapped_transfer_profiles_and_skips_owned_or_low_score() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();
        db.bulk_upsert_imdb_movies(
            &[
                ImdbMovieInput {
                    imdb_id: "tt0103064".into(), // Botched 4K
                    title: "Terminator 2: Judgment Day".into(),
                    original_title: None,
                    year: Some(1991),
                    runtime_min: Some(137),
                    genres: vec!["Action".into()],
                    imdb_rating: 8.6,
                    imdb_votes: 1_200_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0335266".into(), // No official 4K
                    title: "Lost in Translation".into(),
                    original_title: None,
                    year: Some(2003),
                    runtime_min: Some(102),
                    genres: vec!["Drama".into()],
                    imdb_rating: 7.7,
                    imdb_votes: 490_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0062622".into(), // 4K Reference
                    title: "2001: A Space Odyssey".into(),
                    original_title: None,
                    year: Some(1968),
                    runtime_min: Some(149),
                    genres: vec!["Sci-Fi".into()],
                    imdb_rating: 8.3,
                    imdb_votes: 720_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt9999999".into(), // Low score unmapped
                    title: "Bad Sequel".into(),
                    original_title: None,
                    year: Some(2020),
                    runtime_min: Some(90),
                    genres: vec!["Action".into()],
                    imdb_rating: 4.1,
                    imdb_votes: 5_000,
                },
            ],
            &scoring,
        )
        .unwrap();

        let mappings = TransferProfileMappings {
            botched_4k_profile_id: Some("4".into()),
            no_official_4k_profile_id: Some("4".into()),
            reference_4k_profile_id: Some("6".into()),
            ..Default::default()
        };
        let mut names = HashMap::new();
        names.insert("4".into(), "HD-1080p".into());
        names.insert("6".into(), "Ultra-HD".into());
        names.insert("1".into(), "Any".into());

        let inputs = vec![
            BatchGrabInputItem {
                imdb_id: "tt0103064".into(),
                tmdb_id: None,
                title: None,
                year: None,
            },
            BatchGrabInputItem {
                imdb_id: "tt0335266".into(),
                tmdb_id: None,
                title: None,
                year: None,
            },
            BatchGrabInputItem {
                imdb_id: "tt0062622".into(),
                tmdb_id: None,
                title: None,
                year: None,
            },
            BatchGrabInputItem {
                imdb_id: "tt9999999".into(),
                tmdb_id: None,
                title: None,
                year: None,
            },
        ];

        let (cands, owned, low) =
            resolve_batch_grab_candidates(&db, &inputs, Some(70.0), &mappings, &names, "1", "Any")
                .unwrap();

        assert_eq!(owned, 0);
        assert_eq!(low, 1);
        assert_eq!(cands.len(), 3);
        let t2 = cands.iter().find(|c| c.imdb_id == "tt0103064").unwrap();
        assert_eq!(t2.effective_profile_id, "4");
        assert_eq!(t2.effective_profile_name, "HD-1080p");
        assert!(t2.profile_from_transfer_guide);

        let lit = cands.iter().find(|c| c.imdb_id == "tt0335266").unwrap();
        assert_eq!(lit.effective_profile_id, "4");
        assert!(lit.profile_from_transfer_guide);

        let space = cands.iter().find(|c| c.imdb_id == "tt0062622").unwrap();
        assert_eq!(space.effective_profile_id, "6");
        assert_eq!(space.effective_profile_name, "Ultra-HD");
    }
}
