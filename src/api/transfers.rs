use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::api::{ApiError, AppState};
use crate::db::library::{LibraryEventRow, parse_valid_imdb_id};
use crate::db::transfers::{
    TransferBrowseFilter, TransferBrowseItem, TransferGuideEntry, TransferSyncSummary, VideoTier,
    parse_transfer_json,
};
use crate::engine::transfers::{
    LibraryTransferAudit, audit_library_transfers, is_4k_resolution, normalize_edition_label,
    parse_edition_tokens, parse_recommended_edition_kinds,
};
use crate::ingest::critics::fetch_public_text_bounded;

const MAX_REMOTE_TRANSFERS_BYTES: usize = 5 * 1024 * 1024;
const MAX_BATCH_PROFILE_SWITCHES: usize = 100;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct BrowseTransfersParams {
    pub video_tier: Option<String>,
    pub hdr_verdict: Option<String>,
    pub audio_verdict: Option<String>,
    pub aspect_ratio_verdict: Option<String>,
    pub three_d_verdict: Option<String>,
    pub has_edition_trap: bool,
    pub in_library: bool,
    pub search: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ApplyProfileItem {
    pub imdb_id: String,
    pub arr_id: String,
    pub profile_id: String,
    pub profile_name: Option<String>,
    pub target: Option<String>,
    /// Explicit per-item danger opt-in (default `false`): when `true` and `confirm == true`,
    /// removes ONLY this movie's existing file in Radarr (`DELETE /api/v3/moviefile/{id}`,
    /// honoring Radarr's Recycle Bin) strictly AFTER switching its Quality Profile, so mixed
    /// batches never accidentally delete non-downgrade files.
    #[serde(default)]
    pub delete_existing_file: bool,
}

#[derive(Debug, Deserialize)]
pub struct ApplyProfileRequest {
    pub items: Vec<ApplyProfileItem>,
    /// Fail-safe default: `false` previews changes without modifying Radarr/Scryer.
    #[serde(default)]
    pub confirm: bool,
    /// Opt-in flag (default `false`): when `true` and `confirm == true`, fires
    /// `POST /api/v3/command` `MoviesSearch` for the updated movie IDs.
    #[serde(default)]
    pub trigger_search: bool,
}

#[derive(Debug, Serialize)]
pub struct ApplyProfileItemResult {
    pub imdb_id: String,
    pub arr_id: String,
    pub profile_id: String,
    pub profile_name: Option<String>,
    pub applied: bool,
    pub file_deleted: bool,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ApplyProfileResponse {
    pub dry_run: bool,
    pub updated: usize,
    pub failed: usize,
    pub files_deleted: usize,
    pub search_triggered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_error: Option<String>,
    pub results: Vec<ApplyProfileItemResult>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SyncTransfersRequest {
    pub remote_url: Option<String>,
}

pub fn local_override_path(config_path: &std::path::Path) -> PathBuf {
    let dir = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    dir.join("transfers.local.json")
}

/// Lists curated Transfer & Edition Guide entries joined with local library & profile metadata.
pub async fn browse_transfers(
    State(state): State<AppState>,
    Query(params): Query<BrowseTransfersParams>,
) -> Result<Json<Vec<TransferBrowseItem>>, ApiError> {
    let filter = TransferBrowseFilter {
        video_tier: params.video_tier,
        hdr_verdict: params.hdr_verdict,
        audio_verdict: params.audio_verdict,
        aspect_ratio_verdict: params.aspect_ratio_verdict,
        three_d_verdict: params.three_d_verdict,
        has_edition_trap: params.has_edition_trap,
        in_library: params.in_library,
        search: params.search,
    };
    let db = state.db.clone();
    let cfg = state.config();
    let jf_url = cfg.jellyfin.effective_public_url();
    let radarr_url = cfg.radarr.is_configured().then(|| cfg.radarr.url.clone());
    let scryer_url = cfg.scryer.is_configured().then(|| cfg.scryer.url.clone());
    let mappings = cfg.transfers.profile_mappings.clone();
    let profile_names = state.radarr_profile_names().await;

    let mut items =
        tokio::task::spawn_blocking(move || db.browse_transfer_guides(&filter, jf_url.as_deref()))
            .await
            .map_err(|e| ApiError::internal(anyhow::anyhow!("browse transfers task failed: {e}")))?
            .map_err(|e| ApiError::bad_request(e.to_string()))?;

    for item in &mut items {
        let rec_id = mappings
            .profile_for_tier(item.guide.video_tier)
            .map(String::from);
        let rec_name = rec_id
            .as_deref()
            .and_then(|id| profile_names.get(id).cloned());
        item.recommended_profile_id = rec_id;
        item.recommended_profile_name = rec_name;
        item.library.arr_url = crate::connectors::build_arr_web_url(
            item.library.arr_source.as_deref(),
            item.library.arr_id.as_deref(),
            item.tmdb_id,
            &item.guide.imdb_id,
            radarr_url.as_deref(),
            scryer_url.as_deref(),
        );
    }

    Ok(Json(items))
}

pub async fn get_transfer_by_imdb(
    State(state): State<AppState>,
    Path(raw_imdb_id): Path<String>,
) -> Result<Json<TransferGuideEntry>, ApiError> {
    let imdb_id = parse_valid_imdb_id(&raw_imdb_id)
        .ok_or_else(|| ApiError::bad_request("invalid imdb_id format (expected ttNNNNNNN)"))?;
    let db = state.db.clone();
    let found = tokio::task::spawn_blocking(move || db.get_transfer_guide(&imdb_id))
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("transfer lookup task failed: {e}")))??;

    found
        .map(Json)
        .ok_or_else(|| ApiError::not_found("No transfer guide entry for this film"))
}

/// Runs (or serves cached) deterministic Library Quality, Edition, Disk Hogs, Non-HD, and Sync Drift audit.
pub async fn audit_transfers(
    State(state): State<AppState>,
) -> Result<Json<Arc<LibraryTransferAudit>>, ApiError> {
    let cfg = state.config();
    let radarr_profiles = state.radarr_profiles().await;
    // Derive profile_names from the single fetch above so an offline Radarr never incurs 2 timeouts
    let profile_names: HashMap<String, String> = radarr_profiles
        .iter()
        .map(|(id, meta)| (id.clone(), meta.name.clone()))
        .collect();

    let db = state.db.clone();
    let mappings = cfg.transfers.profile_mappings.clone();
    let jf_url = cfg.jellyfin.effective_public_url();
    let radarr_url = cfg.radarr.is_configured().then(|| cfg.radarr.url.clone());
    let scryer_url = cfg.scryer.is_configured().then(|| cfg.scryer.url.clone());

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    mappings.botched_4k_profile_id.hash(&mut hasher);
    mappings.no_official_4k_profile_id.hash(&mut hasher);
    mappings.space_saver_1080p_profile_id.hash(&mut hasher);
    mappings.reference_4k_profile_id.hash(&mut hasher);
    mappings.worth_it_4k_profile_id.hash(&mut hasher);
    mappings.upscale_hdr_profile_id.hash(&mut hasher);
    mappings.hd_1080p_profile_id.hash(&mut hasher);
    let mut sorted_profiles: Vec<(&String, &String)> = profile_names.iter().collect();
    sorted_profiles.sort_by(|a, b| a.0.cmp(b.0));
    sorted_profiles.hash(&mut hasher);
    for (id, _) in &sorted_profiles {
        if let Some(meta) = radarr_profiles.get(*id) {
            meta.upgrade_allowed.hash(&mut hasher);
            meta.allows_2160p.hash(&mut hasher);
            meta.allows_1080p.hash(&mut hasher);
            meta.allows_remux.hash(&mut hasher);
            meta.can_auto_downgrade_from_4k.hash(&mut hasher);
            meta.can_auto_downgrade_from_remux.hash(&mut hasher);
        }
    }
    jf_url.hash(&mut hasher);
    radarr_url.hash(&mut hasher);
    scryer_url.hash(&mut hasher);
    let fp = hasher.finish();

    if let Some(cached) = db.cache().get_transfer_audit(fp) {
        return Ok(Json(cached));
    }

    let cache_key = db.cache().library_key(fp);
    let report = tokio::task::spawn_blocking(move || {
        let mut audit = audit_library_transfers(
            &db,
            &mappings,
            &profile_names,
            jf_url.as_deref(),
            radarr_url.as_deref(),
            scryer_url.as_deref(),
        )?;
        for opt in &mut audit.available_profiles {
            if let Some(meta) = radarr_profiles.get(&opt.id) {
                opt.upgrade_allowed = Some(meta.upgrade_allowed);
                opt.allows_2160p = Some(meta.allows_2160p);
                opt.allows_1080p = Some(meta.allows_1080p);
                opt.allows_remux = Some(meta.allows_remux);
                opt.can_auto_downgrade_from_4k = Some(meta.can_auto_downgrade_from_4k);
                opt.can_auto_downgrade_from_remux = Some(meta.can_auto_downgrade_from_remux);
                if !meta.summary.is_empty() {
                    opt.summary = Some(meta.summary.clone());
                }
            }
        }
        Ok::<_, anyhow::Error>(db.cache().set_transfer_audit(cache_key, audit))
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("transfer audit task failed: {e}")))??;

    Ok(Json(report))
}

/// Reloads bundled + local override Transfer & Edition Guide entries, optionally fetching a verified public HTTPS JSON URL.
pub async fn sync_transfers(
    State(state): State<AppState>,
    body: Option<Json<SyncTransfersRequest>>,
) -> Result<Json<TransferSyncSummary>, ApiError> {
    let Some(_guard) = state.jobs.try_acquire_job("transfers_sync") else {
        return Err(ApiError::conflict("Transfer guide sync is already running"));
    };

    let cfg = state.config();
    let req_url = body
        .and_then(|Json(r)| r.remote_url)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let effective_remote = req_url.or_else(|| {
        let trimmed = cfg.transfers.remote_url.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    });

    let override_path = local_override_path(&state.config_path);
    let db_local = state.db.clone();
    let mut summary =
        tokio::task::spawn_blocking(move || db_local.sync_bundled_transfers(Some(&override_path)))
            .await
            .map_err(|e| {
                ApiError::internal(anyhow::anyhow!("bundled transfer sync failed: {e}"))
            })??;

    if let Some(url) = effective_remote {
        let (_, text) = fetch_public_text_bounded(&url, MAX_REMOTE_TRANSFERS_BYTES)
            .await
            .map_err(|err| {
                warn!(error = %format!("{err:#}"), "remote transfers fetch rejected/failed");
                ApiError::bad_request(format!("Remote transfers fetch failed: {err}"))
            })?;

        let db_rem = state.db.clone();
        let (remote_loaded, total_in_db) =
            tokio::task::spawn_blocking(move || -> Result<(usize, usize), ApiError> {
                let entries = parse_transfer_json(&text).map_err(|e| {
                    ApiError::bad_request(format!("Invalid remote transfers JSON: {e}"))
                })?;
                let loaded = db_rem
                    .upsert_transfer_guides(&entries, "remote")
                    .map_err(ApiError::internal)?;
                let total = db_rem.count_transfer_guides().map_err(ApiError::internal)?;
                Ok((loaded, total))
            })
            .await
            .map_err(|e| {
                ApiError::internal(anyhow::anyhow!("remote transfer save failed: {e}"))
            })??;

        summary.remote_loaded = remote_loaded;
        summary.total_in_db = total_in_db;
    }

    Ok(Json(summary))
}

/// Previews (`confirm: false`) or applies Quality Profile updates to up to 100 Radarr/Scryer movies,
/// with explicit per-item `delete_existing_file` opt-in and post-switch `MoviesSearch` trigger.
pub async fn apply_quality_profile(
    State(state): State<AppState>,
    Json(payload): Json<ApplyProfileRequest>,
) -> Result<Json<ApplyProfileResponse>, ApiError> {
    if payload.items.is_empty() {
        return Err(ApiError::bad_request("At least one movie item is required"));
    }
    if payload.items.len() > MAX_BATCH_PROFILE_SWITCHES {
        return Err(ApiError::bad_request(format!(
            "Cannot switch more than {MAX_BATCH_PROFILE_SWITCHES} profiles in one batch"
        )));
    }

    let known_profile_names = state.radarr_profile_names().await;

    // Validate all inputs & connector targets up front before dry-run or live writes
    let mut validated = Vec::with_capacity(payload.items.len().min(MAX_BATCH_PROFILE_SWITCHES));
    for item in payload.items {
        let imdb_id = parse_valid_imdb_id(&item.imdb_id)
            .ok_or_else(|| ApiError::bad_request("invalid imdb_id format"))?;
        let arr_id = item.arr_id.trim().to_string();
        let profile_id = item.profile_id.trim().to_string();
        if arr_id.is_empty() || profile_id.is_empty() {
            return Err(ApiError::bad_request(
                "arr_id and profile_id are required for every item",
            ));
        }
        let client = state.arr_client(item.target.as_deref())?;
        if client.source_name() == "radarr" {
            let valid_movie_id = arr_id.parse::<i64>().ok().filter(|&v| v > 0).is_some();
            let valid_prof_id = profile_id.parse::<i64>().ok().filter(|&v| v > 0).is_some();
            if !valid_movie_id || !valid_prof_id {
                return Err(ApiError::bad_request(
                    "Radarr arr_id and profile_id must be positive integers",
                ));
            }
        }
        let resolved_name = item
            .profile_name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| known_profile_names.get(&profile_id).cloned());
        validated.push((
            imdb_id,
            arr_id,
            profile_id,
            resolved_name,
            item.target,
            item.delete_existing_file,
        ));
    }

    if !payload.confirm {
        let results = validated
            .into_iter()
            .map(
                |(imdb_id, arr_id, profile_id, profile_name, _, _)| ApplyProfileItemResult {
                    imdb_id,
                    arr_id,
                    profile_id,
                    profile_name,
                    applied: false,
                    file_deleted: false,
                    error: None,
                },
            )
            .collect();
        return Ok(Json(ApplyProfileResponse {
            dry_run: true,
            updated: 0,
            failed: 0,
            files_deleted: 0,
            search_triggered: false,
            search_error: None,
            results,
        }));
    }

    let mut updated = 0usize;
    let mut failed = 0usize;
    let mut files_deleted = 0usize;
    let mut results = Vec::with_capacity(validated.len());
    let mut search_by_target: HashMap<Option<String>, Vec<String>> = HashMap::new();
    let mut db_updates: Vec<(String, String, Option<String>, bool)> =
        Vec::with_capacity(validated.len());

    for (imdb_id, arr_id, profile_id, profile_name, target, delete_this_file) in validated {
        let client = match state.arr_client(target.as_deref()) {
            Ok(c) => c,
            Err(err) => {
                failed += 1;
                results.push(ApplyProfileItemResult {
                    imdb_id,
                    arr_id,
                    profile_id,
                    profile_name,
                    applied: false,
                    file_deleted: false,
                    error: Some(err.message),
                });
                continue;
            }
        };

        match client.update_quality_profile(&arr_id, &profile_id).await {
            Ok(()) => {
                updated += 1;

                // Only remove THIS item's existing movie file strictly AFTER its Quality Profile
                // switch succeeded AND only when THIS item explicitly set `delete_existing_file`.
                let mut item_file_deleted = false;
                let mut item_warning: Option<String> = None;
                if delete_this_file {
                    match client.delete_movie_file(&arr_id).await {
                        Ok(true) => {
                            files_deleted += 1;
                            item_file_deleted = true;
                        }
                        Ok(false) => {}
                        Err(err) => {
                            warn!(
                                imdb_id = %imdb_id,
                                arr_id = %arr_id,
                                error = %format!("{err:#}"),
                                "explicit pre-search movie file removal failed"
                            );
                            item_warning = Some(
                                "Profile updated, but existing file could not be removed in *arr"
                                    .to_string(),
                            );
                        }
                    }
                }

                if payload.trigger_search || item_file_deleted {
                    search_by_target
                        .entry(target.clone())
                        .or_default()
                        .push(arr_id.clone());
                }

                db_updates.push((
                    imdb_id.clone(),
                    profile_id.clone(),
                    profile_name.clone(),
                    item_file_deleted,
                ));

                results.push(ApplyProfileItemResult {
                    imdb_id,
                    arr_id,
                    profile_id,
                    profile_name,
                    applied: true,
                    file_deleted: item_file_deleted,
                    error: item_warning,
                });
            }
            Err(err) => {
                failed += 1;
                warn!(imdb_id = %imdb_id, arr_id = %arr_id, error = %format!("{err:#}"), "quality profile switch failed");
                results.push(ApplyProfileItemResult {
                    imdb_id,
                    arr_id,
                    profile_id,
                    profile_name,
                    applied: false,
                    file_deleted: false,
                    error: Some(
                        "Failed to update profile in *arr (check connector & server logs)"
                            .to_string(),
                    ),
                });
            }
        }
    }

    // Persist all local profile/file updates in a single batched WAL transaction + 1 cache bump
    if !db_updates.is_empty() {
        let db_u = state.db.clone();
        match tokio::task::spawn_blocking(move || {
            db_u.batch_update_library_profiles_and_removals(&db_updates)
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                warn!(error = %format!("{err:#}"), "failed to batch-refresh local profile cache");
            }
            Err(err) => {
                warn!(error = %err, "batch local profile cache task panicked");
            }
        }
    }

    let mut search_triggered = false;
    let mut search_error: Option<String> = None;
    if !search_by_target.is_empty() && updated > 0 {
        for (target, arr_ids) in search_by_target {
            if let Ok(client) = state.arr_client(target.as_deref()) {
                match client.trigger_movies_search(&arr_ids).await {
                    Ok(()) => search_triggered = true,
                    Err(err) => {
                        warn!(
                            target = ?target,
                            count = arr_ids.len(),
                            error = %format!("{err:#}"),
                            "opt-in post-profile-switch movie search failed"
                        );
                        search_error = Some(
                            "Post-switch search failed in Radarr/Scryer — trigger a manual search in *arr."
                                .to_string(),
                        );
                    }
                }
            }
        }
    }

    Ok(Json(ApplyProfileResponse {
        dry_run: false,
        updated,
        failed,
        files_deleted,
        search_triggered,
        search_error,
        results,
    }))
}

pub async fn list_library_events(
    State(state): State<AppState>,
) -> Result<Json<Vec<LibraryEventRow>>, ApiError> {
    let db = state.db.clone();
    let events = tokio::task::spawn_blocking(move || db.list_recent_library_events(20))
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("library events task failed: {e}")))??;
    Ok(Json(events))
}

#[derive(Debug, Deserialize)]
pub struct SetMonitoredItemInput {
    pub imdb_id: String,
    pub arr_id: String,
    pub target: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SetMonitoredRequest {
    pub items: Vec<SetMonitoredItemInput>,
    pub monitored: bool,
    /// Must be explicitly `true` to mutate Radarr/Scryer (fail-safe dry-run default).
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Serialize)]
pub struct SetMonitoredItemResult {
    pub imdb_id: String,
    pub arr_id: String,
    pub monitored: bool,
    pub applied: bool,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SetMonitoredResponse {
    pub dry_run: bool,
    pub monitored: bool,
    pub updated: usize,
    pub failed: usize,
    pub results: Vec<SetMonitoredItemResult>,
}

/// Previews (`confirm: false`) or updates the monitored flag on up to 100 Radarr/Scryer movies.
pub async fn set_monitored_batch(
    State(state): State<AppState>,
    Json(payload): Json<SetMonitoredRequest>,
) -> Result<Json<SetMonitoredResponse>, ApiError> {
    if payload.items.is_empty() {
        return Err(ApiError::bad_request("At least one movie item is required"));
    }
    if payload.items.len() > MAX_BATCH_PROFILE_SWITCHES {
        return Err(ApiError::bad_request(format!(
            "Cannot update more than {MAX_BATCH_PROFILE_SWITCHES} items in one batch"
        )));
    }

    let mut validated = Vec::with_capacity(payload.items.len().min(MAX_BATCH_PROFILE_SWITCHES));
    for item in payload.items {
        let imdb_id = parse_valid_imdb_id(&item.imdb_id)
            .ok_or_else(|| ApiError::bad_request("invalid imdb_id format"))?;
        let arr_id = item.arr_id.trim().to_string();
        if arr_id.is_empty() {
            return Err(ApiError::bad_request("arr_id is required for every item"));
        }
        let client = state.arr_client(item.target.as_deref())?;
        if client.source_name() == "radarr"
            && arr_id.parse::<i64>().ok().filter(|&v| v > 0).is_none()
        {
            return Err(ApiError::bad_request(
                "Radarr arr_id must be a positive integer",
            ));
        }
        validated.push((imdb_id, arr_id, item.target));
    }

    if !payload.confirm {
        let results = validated
            .into_iter()
            .map(|(imdb_id, arr_id, _)| SetMonitoredItemResult {
                imdb_id,
                arr_id,
                monitored: payload.monitored,
                applied: false,
                error: None,
            })
            .collect();
        return Ok(Json(SetMonitoredResponse {
            dry_run: true,
            monitored: payload.monitored,
            updated: 0,
            failed: 0,
            results,
        }));
    }

    let mut updated = 0usize;
    let mut failed = 0usize;
    let mut results = Vec::with_capacity(validated.len());
    let mut updated_imdb_ids = Vec::with_capacity(validated.len());

    for (imdb_id, arr_id, target) in validated {
        let client = match state.arr_client(target.as_deref()) {
            Ok(c) => c,
            Err(err) => {
                failed += 1;
                results.push(SetMonitoredItemResult {
                    imdb_id,
                    arr_id,
                    monitored: payload.monitored,
                    applied: false,
                    error: Some(err.message),
                });
                continue;
            }
        };

        match client.set_monitored(&arr_id, payload.monitored).await {
            Ok(()) => {
                updated += 1;
                updated_imdb_ids.push(imdb_id.clone());
                results.push(SetMonitoredItemResult {
                    imdb_id,
                    arr_id,
                    monitored: payload.monitored,
                    applied: true,
                    error: None,
                });
            }
            Err(err) => {
                failed += 1;
                warn!(imdb_id = %imdb_id, arr_id = %arr_id, error = %format!("{err:#}"), "monitored update failed");
                results.push(SetMonitoredItemResult {
                    imdb_id,
                    arr_id,
                    monitored: payload.monitored,
                    applied: false,
                    error: Some(
                        "Failed to update monitored flag in *arr (check connector & server logs)"
                            .to_string(),
                    ),
                });
            }
        }
    }

    if !updated_imdb_ids.is_empty() {
        let db_u = state.db.clone();
        let mon = payload.monitored;
        match tokio::task::spawn_blocking(move || {
            db_u.batch_update_library_monitored(&updated_imdb_ids, mon)
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                warn!(error = %format!("{err:#}"), "failed to batch-refresh local monitored cache");
            }
            Err(err) => {
                warn!(error = %err, "batch local monitored cache task panicked");
            }
        }
    }

    Ok(Json(SetMonitoredResponse {
        dry_run: false,
        monitored: payload.monitored,
        updated,
        failed,
        results,
    }))
}

#[derive(Debug, Deserialize)]
pub struct SearchMissingItemInput {
    pub imdb_id: String,
    pub arr_id: String,
    pub target: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SearchMissingRequest {
    pub items: Vec<SearchMissingItemInput>,
}

#[derive(Debug, Serialize)]
pub struct SearchMissingResponse {
    pub triggered: usize,
    pub failed: usize,
    pub message: String,
}

/// Triggers an explicit immediate search (`MoviesSearch`) in Radarr/Scryer for one or more
/// already-monitored missing movies.
pub async fn search_missing_movies(
    State(state): State<AppState>,
    Json(payload): Json<SearchMissingRequest>,
) -> Result<Json<SearchMissingResponse>, ApiError> {
    if payload.items.is_empty() {
        return Err(ApiError::bad_request("At least one movie item is required"));
    }
    if payload.items.len() > MAX_BATCH_PROFILE_SWITCHES {
        return Err(ApiError::bad_request(format!(
            "Cannot search more than {MAX_BATCH_PROFILE_SWITCHES} items in one batch"
        )));
    }

    let mut by_target: HashMap<Option<String>, Vec<String>> = HashMap::new();
    for item in payload.items {
        let _imdb = parse_valid_imdb_id(&item.imdb_id)
            .ok_or_else(|| ApiError::bad_request("invalid imdb_id format"))?;
        let arr_id = item.arr_id.trim().to_string();
        if arr_id.is_empty() {
            return Err(ApiError::bad_request("arr_id is required for every item"));
        }
        let ids = by_target.entry(item.target).or_default();
        if !ids.contains(&arr_id) {
            ids.push(arr_id);
        }
    }

    let mut triggered = 0usize;
    let mut failed = 0usize;
    for (target, arr_ids) in by_target {
        let client = match state.arr_client(target.as_deref()) {
            Ok(c) => c,
            Err(_) => {
                failed += arr_ids.len();
                continue;
            }
        };
        match client.trigger_movies_search(&arr_ids).await {
            Ok(()) => triggered += arr_ids.len(),
            Err(err) => {
                warn!(
                    target = ?target,
                    count = arr_ids.len(),
                    error = %format!("{err:#}"),
                    "search_missing_movies trigger failed"
                );
                failed += arr_ids.len();
            }
        }
    }

    if triggered == 0 && failed > 0 {
        return Err(ApiError::bad_request(
            "Failed to trigger search in Radarr/Scryer (check connector configuration & server logs)",
        ));
    }

    Ok(Json(SearchMissingResponse {
        triggered,
        failed,
        message: format!(
            "Triggered Radarr/Scryer search for {triggered} missing {}{}.",
            if triggered == 1 { "film" } else { "films" },
            if failed > 0 {
                format!(" ({failed} failed)")
            } else {
                String::new()
            }
        ),
    }))
}

#[derive(Debug, Deserialize)]
pub struct FetchReleasesParams {
    pub arr_id: String,
    pub imdb_id: Option<String>,
    pub target: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnnotatedReleaseCandidate {
    pub guid: String,
    pub indexer_id: i64,
    pub indexer: String,
    pub title: String,
    pub quality_name: String,
    pub resolution: Option<String>,
    pub quality_rank: i32,
    pub size_bytes: i64,
    pub protocol: String,
    pub seeders: Option<i64>,
    pub leechers: Option<i64>,
    pub age_days: Option<i64>,
    pub custom_format_score: i64,
    pub rejected: bool,
    pub rejections: Vec<String>,
    pub info_url: Option<String>,
    pub detected_editions: Vec<String>,
    /// One of: `"recommended"`, `"avoided"`, or `"neutral"`.
    pub edition_match: String,
    pub tier_match: bool,
}

#[derive(Debug, Serialize)]
pub struct InteractiveReleasesResponse {
    pub arr_id: String,
    pub recommended_edition: Option<String>,
    pub video_tier: Option<VideoTier>,
    pub matching_count: usize,
    pub total: usize,
    pub releases: Vec<AnnotatedReleaseCandidate>,
}

/// Interactive release search via Radarr (`GET /api/v3/release?movieId=...`), annotated and
/// sorted deterministically against the film's Transfer Guide recommended edition & video tier.
pub async fn list_interactive_releases(
    State(state): State<AppState>,
    Query(params): Query<FetchReleasesParams>,
) -> Result<Json<InteractiveReleasesResponse>, ApiError> {
    let arr_id = params.arr_id.trim().to_string();
    if arr_id.is_empty() {
        return Err(ApiError::bad_request("arr_id is required"));
    }
    let client = state.arr_client(params.target.as_deref())?;
    let raw_releases = client.fetch_releases(&arr_id).await.map_err(|err| {
        warn!(arr_id = %arr_id, error = %format!("{err:#}"), "interactive release search failed");
        ApiError::bad_request(format!("Could not fetch releases from *arr: {err}"))
    })?;

    let guide: Option<TransferGuideEntry> = if let Some(raw_imdb) = params.imdb_id.as_deref()
        && let Some(valid_imdb) = parse_valid_imdb_id(raw_imdb)
    {
        let db = state.db.clone();
        tokio::task::spawn_blocking(move || db.get_transfer_guide(&valid_imdb))
            .await
            .map_err(|e| ApiError::internal(anyhow::anyhow!("transfer lookup failed: {e}")))??
    } else {
        None
    };

    let rec_kinds = guide
        .as_ref()
        .and_then(|g| g.recommended_edition.as_deref())
        .map(parse_recommended_edition_kinds)
        .unwrap_or_default();
    let avoid_kinds: Vec<_> = guide
        .as_ref()
        .map(|g| {
            g.avoid_editions
                .iter()
                .filter_map(|raw| normalize_edition_label(raw))
                .collect()
        })
        .unwrap_or_default();
    let video_tier = guide.as_ref().map(|g| g.video_tier);

    let mut annotated: Vec<AnnotatedReleaseCandidate> = raw_releases
        .into_iter()
        .map(|rel| {
            let detected = parse_edition_tokens(None, Some(&rel.title));
            let detected_editions: Vec<String> = detected
                .iter()
                .map(|k| k.display_name().to_string())
                .collect();

            let edition_match = if !rec_kinds.is_empty()
                && rec_kinds.iter().any(|rk| detected.contains(rk))
            {
                "recommended".to_string()
            } else if !avoid_kinds.is_empty() && avoid_kinds.iter().any(|ak| detected.contains(ak))
            {
                "avoided".to_string()
            } else if !rec_kinds.is_empty()
                && rec_kinds.contains(&crate::engine::transfers::EditionKind::Theatrical)
                && detected.is_empty()
            {
                // Untagged releases default to Theatrical when Theatrical is recommended
                "recommended".to_string()
            } else {
                "neutral".to_string()
            };

            let is_4k = is_4k_resolution(rel.resolution.as_deref())
                || is_4k_resolution(Some(&rel.quality_name));
            let is_1080 = !is_4k
                && (rel
                    .resolution
                    .as_deref()
                    .is_some_and(|r| r.contains("1080"))
                    || rel.quality_name.to_ascii_lowercase().contains("1080"));
            let tier_match = match video_tier {
                Some(
                    VideoTier::FourKBotchedStay1080p
                    | VideoTier::NoOfficial4kStay1080p
                    | VideoTier::Hd1080pSpaceSaver
                    | VideoTier::Hd1080pBestAvailable,
                ) => is_1080,
                Some(
                    VideoTier::FourKReference
                    | VideoTier::FourKWorthIt
                    | VideoTier::Upscale2kDiGreatHdr,
                ) => is_4k,
                None => true,
            };

            AnnotatedReleaseCandidate {
                guid: rel.guid,
                indexer_id: rel.indexer_id,
                indexer: rel.indexer,
                title: rel.title,
                quality_name: rel.quality_name,
                resolution: rel.resolution,
                quality_rank: rel.quality_rank,
                size_bytes: rel.size_bytes,
                protocol: rel.protocol,
                seeders: rel.seeders,
                leechers: rel.leechers,
                age_days: rel.age_days,
                custom_format_score: rel.custom_format_score,
                rejected: rel.rejected,
                rejections: rel.rejections,
                info_url: rel.info_url,
                detected_editions,
                edition_match,
                tier_match,
            }
        })
        .collect();

    annotated.sort_by(|a, b| {
        let ed_rank = |m: &str| match m {
            "recommended" => 0u8,
            "neutral" => 1u8,
            _ => 2u8,
        };
        ed_rank(&a.edition_match)
            .cmp(&ed_rank(&b.edition_match))
            .then_with(|| b.tier_match.cmp(&a.tier_match))
            .then_with(|| a.rejected.cmp(&b.rejected))
            .then_with(|| b.custom_format_score.cmp(&a.custom_format_score))
            .then_with(|| b.quality_rank.cmp(&a.quality_rank))
            .then_with(|| b.seeders.unwrap_or(0).cmp(&a.seeders.unwrap_or(0)))
    });

    let matching_count = annotated
        .iter()
        .filter(|r| r.edition_match == "recommended")
        .count();
    let total = annotated.len();

    Ok(Json(InteractiveReleasesResponse {
        arr_id,
        recommended_edition: guide.and_then(|g| g.recommended_edition),
        video_tier,
        matching_count,
        total,
        releases: annotated,
    }))
}

#[derive(Debug, Deserialize)]
pub struct GrabReleaseRequest {
    pub guid: String,
    pub indexer_id: i64,
    pub target: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct GrabReleaseResponse {
    pub grabbed: bool,
    pub message: String,
}

/// Sends a specific user-chosen release `(guid, indexer_id)` directly to Radarr's download queue.
pub async fn grab_interactive_release(
    State(state): State<AppState>,
    Json(payload): Json<GrabReleaseRequest>,
) -> Result<Json<GrabReleaseResponse>, ApiError> {
    let guid = payload.guid.trim();
    if guid.is_empty() || guid.len() > 2048 {
        return Err(ApiError::bad_request("invalid release guid"));
    }
    if payload.indexer_id <= 0 {
        return Err(ApiError::bad_request("indexer_id must be positive"));
    }
    let client = state.arr_client(payload.target.as_deref())?;
    client
        .grab_release(guid, payload.indexer_id)
        .await
        .map_err(|err| {
            let msg_raw = format!("{err:#}");
            warn!(indexer_id = payload.indexer_id, error = %msg_raw, "interactive release grab failed");
            if msg_raw.to_ascii_lowercase().contains("timed out") {
                ApiError::bad_request(
                    "Timed out waiting for Radarr/indexer (slow tracker or FlareSolverr) — check Radarr's Activity Queue, as the grab may still have succeeded.",
                )
            } else {
                ApiError::bad_request(
                    "Radarr rejected or failed to grab this release (indexer or download client error — check Radarr logs).",
                )
            }
        })?;

    Ok(Json(GrabReleaseResponse {
        grabbed: true,
        message: "Release sent to Radarr download queue.".to_string(),
    }))
}

#[derive(Debug, Serialize)]
pub struct RescanMoviesResponse {
    pub refreshed: usize,
    pub failed: usize,
    pub message: String,
}

/// Fast targeted rescan: pulls fresh movie/file/profile state from Radarr/Scryer for ONLY
/// the requested movie IDs and updates SQLite `library_state` immediately without a full sync.
pub async fn rescan_library_movies(
    State(state): State<AppState>,
    Json(payload): Json<SearchMissingRequest>,
) -> Result<Json<RescanMoviesResponse>, ApiError> {
    if payload.items.is_empty() {
        return Err(ApiError::bad_request("At least one movie item is required"));
    }
    if payload.items.len() > MAX_BATCH_PROFILE_SWITCHES {
        return Err(ApiError::bad_request(format!(
            "Cannot rescan more than {MAX_BATCH_PROFILE_SWITCHES} movies in one batch"
        )));
    }

    let mut by_target: HashMap<Option<String>, Vec<String>> = HashMap::new();
    for item in payload.items {
        let _imdb = parse_valid_imdb_id(&item.imdb_id)
            .ok_or_else(|| ApiError::bad_request("invalid imdb_id format"))?;
        let arr_id = item.arr_id.trim().to_string();
        if arr_id.is_empty() {
            return Err(ApiError::bad_request("arr_id is required for every item"));
        }
        let ids = by_target.entry(item.target).or_default();
        if !ids.contains(&arr_id) {
            ids.push(arr_id);
        }
    }

    let profile_names = state.radarr_profile_names().await;
    let mut refreshed = 0usize;
    let mut failed = 0usize;

    for (target, arr_ids) in by_target {
        let client = match state.arr_client(target.as_deref()) {
            Ok(c) => c,
            Err(_) => {
                failed += arr_ids.len();
                continue;
            }
        };
        let source = client.source_name();
        match client.fetch_movies_by_ids(&arr_ids, &profile_names).await {
            Ok(fetched) => {
                let missing_cnt = arr_ids.len().saturating_sub(fetched.len());
                failed += missing_cnt;
                if !fetched.is_empty() {
                    let db = state.db.clone();
                    let summary = tokio::task::spawn_blocking(move || {
                        db.sync_arr_library_subset(source, &fetched)
                    })
                    .await
                    .map_err(|e| {
                        ApiError::internal(anyhow::anyhow!("rescan DB task failed: {e}"))
                    })??;
                    refreshed += summary.synced_count;
                }
            }
            Err(err) => {
                warn!(
                    target = ?target,
                    count = arr_ids.len(),
                    error = %format!("{err:#}"),
                    "targeted movie rescan failed"
                );
                failed += arr_ids.len();
            }
        }
    }

    if refreshed == 0 && failed > 0 {
        return Err(ApiError::bad_request(
            "Failed to rescan movies from Radarr/Scryer (check connector & server logs)",
        ));
    }

    Ok(Json(RescanMoviesResponse {
        refreshed,
        failed,
        message: format!(
            "Rescanned {refreshed} {} from Radarr/Scryer{}.",
            if refreshed == 1 { "film" } else { "films" },
            if failed > 0 {
                format!(" ({failed} unavailable)")
            } else {
                String::new()
            }
        ),
    }))
}
