// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Jellyfin Smart Collection sync rules, diffing, single-flight batch sync, and ad-hoc bulk collection additions.

use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::api::browse::BrowseParams;
use crate::api::{ApiError, AppState};
use crate::canons::load_canon_packs;
use crate::connectors::jellyfin::{
    JellyfinClient, JellyfinRemoteCollection, TwoWayCollectionSyncRequest,
};
use crate::db::collections_sync::{
    CollectionSyncRecordUpdate, JellyfinCollectionSyncRow, UpsertJellyfinCollectionSync,
};
use crate::db::movies::{BrowseFilter, SortBy, built_in_smart_views};
use crate::engine::calibration::build_following_feed;
use crate::engine::scoring::ScoringWeights;

#[derive(Debug, Serialize)]
pub struct JellyfinCollectionsListResponse {
    pub jellyfin_configured: bool,
    pub items: Vec<JellyfinCollectionSyncRow>,
}

#[derive(Debug, Serialize)]
pub struct JellyfinCollectionSyncResult {
    pub id: i64,
    pub collection_name: String,
    pub sync_mode: String,
    pub synced: bool,
    pub jellyfin_configured: bool,
    pub jellyfin_collection_id: Option<String>,
    pub item_count: usize,
    pub added: usize,
    pub removed: usize,
    pub kept_from_jellyfin: usize,
    pub respected_removals: usize,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct RemoteJellyfinCollectionItem {
    pub id: String,
    pub name: String,
    pub child_count: usize,
    pub already_linked: bool,
}

#[derive(Debug, Serialize)]
pub struct RemoteJellyfinCollectionsResponse {
    pub jellyfin_configured: bool,
    pub items: Vec<RemoteJellyfinCollectionItem>,
}

#[derive(Debug, Deserialize)]
pub struct ImportJellyfinCollectionRequest {
    pub jellyfin_collection_id: String,
    pub collection_name: String,
    #[serde(default = "default_import_sync_mode")]
    pub sync_mode: String,
    #[serde(default = "crate::api::default_true")]
    pub auto_sync: bool,
}

fn default_import_sync_mode() -> String {
    "pull_only".to_string()
}

pub async fn list_remote_jellyfin_collections(
    State(state): State<AppState>,
) -> Result<Json<RemoteJellyfinCollectionsResponse>, ApiError> {
    let cfg = state.config();
    if !cfg.jellyfin.is_configured() {
        return Ok(Json(RemoteJellyfinCollectionsResponse {
            jellyfin_configured: false,
            items: Vec::new(),
        }));
    }

    let client = JellyfinClient::new(state.connector_http.clone(), &cfg.jellyfin);
    let remote: Vec<JellyfinRemoteCollection> = client.list_collections().await.map_err(|e| {
        warn!(error = %format!("{e:#}"), "failed to list remote Jellyfin collections");
        ApiError::bad_request("Failed to fetch existing collections from Jellyfin")
    })?;

    let db = state.db.clone();
    let existing = tokio::task::spawn_blocking(move || db.list_jellyfin_collection_syncs())
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("list collections failed: {e}")))??;

    let linked_ids: std::collections::HashSet<String> = existing
        .iter()
        .filter_map(|r| r.jellyfin_collection_id.clone())
        .collect();
    let linked_names: std::collections::HashSet<String> = existing
        .iter()
        .map(|r| r.collection_name.trim().to_ascii_lowercase())
        .collect();

    let items = remote
        .into_iter()
        .map(|c| {
            let already_linked = linked_ids.contains(&c.id)
                || linked_names.contains(&c.name.trim().to_ascii_lowercase());
            RemoteJellyfinCollectionItem {
                id: c.id,
                name: c.name,
                child_count: c.child_count,
                already_linked,
            }
        })
        .collect();

    Ok(Json(RemoteJellyfinCollectionsResponse {
        jellyfin_configured: true,
        items,
    }))
}

pub async fn import_remote_jellyfin_collection(
    State(state): State<AppState>,
    Json(payload): Json<ImportJellyfinCollectionRequest>,
) -> Result<Json<JellyfinCollectionSyncResult>, ApiError> {
    let Some(_guard) = state.jobs.try_acquire_job("jellyfin_collections") else {
        return Err(ApiError::conflict(
            "A Jellyfin collection sync is already running",
        ));
    };
    let jf_id = crate::connectors::jellyfin::validate_jellyfin_id(&payload.jellyfin_collection_id)
        .map_err(|_| ApiError::bad_request("invalid jellyfin_collection_id"))?
        .to_string();
    let name = payload.collection_name.trim().to_string();
    if name.is_empty() || name.len() > 120 {
        return Err(ApiError::bad_request("collection_name must be 1-120 chars"));
    }
    let sync_mode = match payload.sync_mode.trim() {
        "two_way" | "pull_only" => payload.sync_mode.trim().to_string(),
        _ => "pull_only".to_string(),
    };

    let upsert = UpsertJellyfinCollectionSync {
        source_kind: "jellyfin_native".to_string(),
        source_key: format!("jf:{jf_id}"),
        collection_name: name,
        jellyfin_collection_id: Some(jf_id),
        sync_mode,
        enabled: true,
        auto_sync: payload.auto_sync,
    };

    let db = state.db.clone();
    let row = tokio::task::spawn_blocking(move || db.upsert_jellyfin_collection_sync(&upsert))
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("import collection task failed: {e}")))?
        .map_err(|e| ApiError::bad_request(e.to_string()))?;

    let result = execute_single_collection_sync(&state, &row).await?;
    Ok(Json(result))
}

pub async fn list_jellyfin_collections(
    State(state): State<AppState>,
) -> Result<Json<JellyfinCollectionsListResponse>, ApiError> {
    let jellyfin_configured = state.config().jellyfin.is_configured();
    let db = state.db.clone();
    let items = tokio::task::spawn_blocking(move || db.list_jellyfin_collection_syncs())
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("list collections task failed: {e}")))??;
    Ok(Json(JellyfinCollectionsListResponse {
        jellyfin_configured,
        items,
    }))
}

pub async fn upsert_jellyfin_collection(
    State(state): State<AppState>,
    Json(payload): Json<UpsertJellyfinCollectionSync>,
) -> Result<Json<JellyfinCollectionSyncRow>, ApiError> {
    let db = state.db.clone();
    let row = tokio::task::spawn_blocking(move || db.upsert_jellyfin_collection_sync(&payload))
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("upsert collection task failed: {e}")))?
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(Json(row))
}

pub async fn delete_jellyfin_collection(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = state.db.clone();
    let deleted = tokio::task::spawn_blocking(move || db.delete_jellyfin_collection_sync(id))
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("delete collection task failed: {e}")))??;
    if !deleted {
        return Err(ApiError::not_found("Collection sync rule not found"));
    }
    Ok(Json(serde_json::json!({ "deleted": true })))
}

pub async fn sync_single_jellyfin_collection(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<JellyfinCollectionSyncResult>, ApiError> {
    let Some(_guard) = state.jobs.try_acquire_job("jellyfin_collections") else {
        return Err(ApiError::conflict(
            "A Jellyfin collection sync is already running",
        ));
    };
    let db = state.db.clone();
    let row = tokio::task::spawn_blocking(move || db.get_jellyfin_collection_sync(id))
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("load collection task failed: {e}")))??
        .ok_or_else(|| ApiError::not_found("Collection sync rule not found"))?;

    let result = execute_single_collection_sync(&state, &row).await?;
    Ok(Json(result))
}

pub async fn sync_all_jellyfin_collections(
    State(state): State<AppState>,
) -> Result<Json<Vec<JellyfinCollectionSyncResult>>, ApiError> {
    let Some(_guard) = state.jobs.try_acquire_job("jellyfin_collections") else {
        return Err(ApiError::conflict(
            "A Jellyfin collection sync is already running",
        ));
    };
    let db = state.db.clone();
    let rows = tokio::task::spawn_blocking(move || db.list_jellyfin_collection_syncs())
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("list collections task failed: {e}")))??;

    let mut results = Vec::new();
    for row in rows.into_iter().filter(|r| r.enabled) {
        match execute_single_collection_sync(&state, &row).await {
            Ok(res) => results.push(res),
            Err(err) => {
                let err_msg = err.message.clone();
                let db_rec = state.db.clone();
                let row_id = row.id;
                let _ = tokio::task::spawn_blocking(move || {
                    db_rec.record_jellyfin_collection_sync_result(
                        row_id,
                        &CollectionSyncRecordUpdate {
                            jellyfin_collection_id: None,
                            item_count: 0,
                            error: Some(&err_msg),
                            last_synced_ids: None,
                            pinned_jellyfin_ids: None,
                            excluded_jellyfin_ids: None,
                        },
                    )
                })
                .await;
                results.push(JellyfinCollectionSyncResult {
                    id: row.id,
                    collection_name: row.collection_name.clone(),
                    sync_mode: row.sync_mode.clone(),
                    synced: false,
                    jellyfin_configured: state.config().jellyfin.is_configured(),
                    jellyfin_collection_id: row.jellyfin_collection_id.clone(),
                    item_count: 0,
                    added: 0,
                    removed: 0,
                    kept_from_jellyfin: 0,
                    respected_removals: 0,
                    message: format!("Collection sync failed: {}", err.message),
                });
            }
        }
    }
    Ok(Json(results))
}

const MAX_AD_HOC_COLLECTION_ITEMS: usize = 200;

#[derive(Debug, Deserialize)]
pub struct AddItemsToJellyfinCollectionRequest {
    pub collection_name: String,
    pub imdb_ids: Vec<String>,
    /// Must be explicitly `true` to mutate Jellyfin (fail-safe preview default).
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Serialize)]
pub struct AddItemsToJellyfinCollectionResponse {
    pub dry_run: bool,
    pub jellyfin_configured: bool,
    pub collection_name: String,
    pub jellyfin_collection_id: Option<String>,
    pub requested_count: usize,
    pub matched_jellyfin_count: usize,
    pub unmatched_count: usize,
    pub added_count: usize,
    pub message: String,
}

/// Previews (`confirm: false`) or adds up to 200 selected library movies to a named Jellyfin
/// BoxSet collection under a single-flight lock (`jellyfin_collections`).
pub async fn add_items_to_jellyfin_collection(
    State(state): State<AppState>,
    Json(payload): Json<AddItemsToJellyfinCollectionRequest>,
) -> Result<Json<AddItemsToJellyfinCollectionResponse>, ApiError> {
    let collection_name = payload.collection_name.trim().to_string();
    if collection_name.is_empty() || collection_name.len() > 120 {
        return Err(ApiError::bad_request(
            "collection_name must be between 1 and 120 characters",
        ));
    }
    if payload.imdb_ids.is_empty() {
        return Err(ApiError::bad_request("At least one imdb_id is required"));
    }
    if payload.imdb_ids.len() > MAX_AD_HOC_COLLECTION_ITEMS {
        return Err(ApiError::bad_request(format!(
            "Cannot add more than {MAX_AD_HOC_COLLECTION_ITEMS} items in one batch"
        )));
    }

    let mut clean_ids = Vec::new();
    for raw in payload.imdb_ids {
        let valid = crate::db::library::parse_valid_imdb_id(&raw)
            .ok_or_else(|| ApiError::bad_request("invalid imdb_id format"))?;
        if !clean_ids.contains(&valid) {
            clean_ids.push(valid);
        }
    }
    let requested_count = clean_ids.len();

    let cfg = state.config();
    let jellyfin_configured = cfg.jellyfin.is_configured();
    let db = state.db.clone();
    let jf_ids =
        tokio::task::spawn_blocking(move || db.resolve_jellyfin_ids_for_imdb_ids(&clean_ids))
            .await
            .map_err(|e| {
                ApiError::internal(anyhow::anyhow!("resolve jellyfin ids failed: {e}"))
            })??;

    let matched_jellyfin_count = jf_ids.len();
    let unmatched_count = requested_count.saturating_sub(matched_jellyfin_count);

    if !jellyfin_configured {
        return Ok(Json(AddItemsToJellyfinCollectionResponse {
            dry_run: !payload.confirm,
            jellyfin_configured: false,
            collection_name,
            jellyfin_collection_id: None,
            requested_count,
            matched_jellyfin_count,
            unmatched_count,
            added_count: 0,
            message: "Jellyfin is not configured — enable Jellyfin in Settings first.".to_string(),
        }));
    }

    if !payload.confirm {
        return Ok(Json(AddItemsToJellyfinCollectionResponse {
            dry_run: true,
            jellyfin_configured: true,
            collection_name: collection_name.clone(),
            jellyfin_collection_id: None,
            requested_count,
            matched_jellyfin_count,
            unmatched_count,
            added_count: 0,
            message: format!(
                "Ready to add {matched_jellyfin_count} Jellyfin-matched film(s) to collection '{collection_name}' ({unmatched_count} not in Jellyfin)."
            ),
        }));
    }

    if jf_ids.is_empty() {
        return Err(ApiError::bad_request(
            "None of the selected movies have a synced Jellyfin ID yet — run Sync Library first",
        ));
    }

    let _guard = state
        .jobs
        .try_acquire_job("jellyfin_collections")
        .ok_or_else(|| ApiError::conflict("A Jellyfin collection sync is already running"))?;

    let client = JellyfinClient::new(state.connector_http.clone(), &cfg.jellyfin);
    let col_id = match client.find_collection_by_name(&collection_name).await {
        Ok(Some(existing_id)) => {
            client
                .add_collection_items(&existing_id, &jf_ids)
                .await
                .map_err(|e| {
                    warn!(collection = %collection_name, error = %format!("{e:#}"), "failed to add items to Jellyfin collection");
                    ApiError::bad_request("Failed to add items to Jellyfin collection")
                })?;
            existing_id
        }
        Ok(None) => client
            .create_collection(&collection_name, &jf_ids)
            .await
            .map_err(|e| {
                warn!(collection = %collection_name, error = %format!("{e:#}"), "failed to create Jellyfin collection");
                ApiError::bad_request("Failed to create Jellyfin collection")
            })?,
        Err(e) => {
            warn!(collection = %collection_name, error = %format!("{e:#}"), "failed to search Jellyfin collections");
            return Err(ApiError::bad_request(
                "Failed to query existing Jellyfin collections",
            ));
        }
    };

    Ok(Json(AddItemsToJellyfinCollectionResponse {
        dry_run: false,
        jellyfin_configured: true,
        collection_name: collection_name.clone(),
        jellyfin_collection_id: Some(col_id),
        requested_count,
        matched_jellyfin_count,
        unmatched_count,
        added_count: matched_jellyfin_count,
        message: format!(
            "Added {matched_jellyfin_count} film(s) to Jellyfin collection '{collection_name}'."
        ),
    }))
}

/// Runs all enabled `auto_sync = 1` Jellyfin collection sync rules quietly after a library sync.
pub async fn sync_enabled_auto_jellyfin_collections(state: &AppState) {
    if !state.config().jellyfin.is_configured() {
        return;
    }
    let Some(_guard) = state.jobs.try_acquire_job("jellyfin_collections") else {
        return;
    };
    let db = state.db.clone();
    let rows = match tokio::task::spawn_blocking(move || db.list_jellyfin_collection_syncs()).await
    {
        Ok(Ok(r)) => r,
        _ => return,
    };
    for row in rows.into_iter().filter(|r| r.enabled && r.auto_sync) {
        match execute_single_collection_sync(state, &row).await {
            Ok(res) => {
                info!(
                    collection = %res.collection_name,
                    items = res.item_count,
                    added = res.added,
                    removed = res.removed,
                    "auto-synced Jellyfin collection"
                );
            }
            Err(err) => {
                warn!(
                    collection = %row.collection_name,
                    error = %err.message,
                    "auto-sync Jellyfin collection failed"
                );
            }
        }
    }
}

async fn execute_single_collection_sync(
    state: &AppState,
    row: &JellyfinCollectionSyncRow,
) -> Result<JellyfinCollectionSyncResult, ApiError> {
    let cfg = state.config();
    if !cfg.jellyfin.is_configured() {
        return Ok(JellyfinCollectionSyncResult {
            id: row.id,
            collection_name: row.collection_name.clone(),
            sync_mode: row.sync_mode.clone(),
            synced: false,
            jellyfin_configured: false,
            jellyfin_collection_id: row.jellyfin_collection_id.clone(),
            item_count: 0,
            added: 0,
            removed: 0,
            kept_from_jellyfin: 0,
            respected_removals: 0,
            message:
                "Jellyfin is not configured — enable Jellyfin in Settings to sync collections."
                    .to_string(),
        });
    }

    let is_native_pull = row.source_kind == "jellyfin_native" || row.sync_mode == "pull_only";
    let desired_jf_ids = if is_native_pull {
        Vec::new()
    } else {
        let db = state.db.clone();
        let source_kind = row.source_kind.clone();
        let source_key = row.source_key.clone();
        let scoring = cfg.scoring.clone();
        let canons_dir = cfg.server.canons_dir.clone();
        let jf_public = cfg.jellyfin.effective_public_url();

        tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<String>> {
            let imdb_ids = resolve_source_imdb_ids(
                &db,
                &source_kind,
                &source_key,
                &scoring,
                canons_dir.as_deref(),
                jf_public.as_deref(),
            )?;
            db.resolve_jellyfin_ids_for_imdb_ids(&imdb_ids)
        })
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("collection resolution panicked: {e}")))?
        .map_err(|e| ApiError::bad_request(e.to_string()))?
    };

    let client = JellyfinClient::new(state.connector_http.clone(), &cfg.jellyfin);
    if row.sync_mode == "push_mirror" && !is_native_pull {
        match client
            .sync_collection(
                row.jellyfin_collection_id.as_deref(),
                &row.collection_name,
                &desired_jf_ids,
            )
            .await
        {
            Ok((col_id, added, removed)) => {
                let db_rec = state.db.clone();
                let col_id_rec = col_id.clone();
                let row_id = row.id;
                let count = desired_jf_ids.len();
                let synced_ids = desired_jf_ids.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    db_rec.record_jellyfin_collection_sync_result(
                        row_id,
                        &CollectionSyncRecordUpdate {
                            jellyfin_collection_id: Some(&col_id_rec),
                            item_count: count,
                            error: None,
                            last_synced_ids: Some(&synced_ids),
                            pinned_jellyfin_ids: Some(&[]),
                            excluded_jellyfin_ids: Some(&[]),
                        },
                    )
                })
                .await;

                return Ok(JellyfinCollectionSyncResult {
                    id: row.id,
                    collection_name: row.collection_name.clone(),
                    sync_mode: row.sync_mode.clone(),
                    synced: true,
                    jellyfin_configured: true,
                    jellyfin_collection_id: Some(col_id),
                    item_count: count,
                    added,
                    removed,
                    kept_from_jellyfin: 0,
                    respected_removals: 0,
                    message: format!(
                        "Mirrored {} owned film(s) to Jellyfin '{}' (+{} added, -{} removed).",
                        count, row.collection_name, added, removed
                    ),
                });
            }
            Err(err) => {
                let err_msg = err.to_string();
                let db_rec = state.db.clone();
                let row_id = row.id;
                let err_rec = err_msg.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    db_rec.record_jellyfin_collection_sync_result(
                        row_id,
                        &CollectionSyncRecordUpdate {
                            jellyfin_collection_id: None,
                            item_count: 0,
                            error: Some(&err_rec),
                            last_synced_ids: None,
                            pinned_jellyfin_ids: None,
                            excluded_jellyfin_ids: None,
                        },
                    )
                })
                .await;

                return Ok(JellyfinCollectionSyncResult {
                    id: row.id,
                    collection_name: row.collection_name.clone(),
                    sync_mode: row.sync_mode.clone(),
                    synced: false,
                    jellyfin_configured: true,
                    jellyfin_collection_id: row.jellyfin_collection_id.clone(),
                    item_count: 0,
                    added: 0,
                    removed: 0,
                    kept_from_jellyfin: 0,
                    respected_removals: 0,
                    message: format!("Jellyfin collection sync failed: {err_msg}"),
                });
            }
        }
    }

    match client
        .sync_collection_two_way(&TwoWayCollectionSyncRequest {
            existing_collection_id: row.jellyfin_collection_id.as_deref(),
            collection_name: &row.collection_name,
            desired_ids: &desired_jf_ids,
            prev_synced_ids: &row.last_synced_ids,
            pinned_ids: &row.pinned_jellyfin_ids,
            excluded_ids: &row.excluded_jellyfin_ids,
            pull_only: is_native_pull,
        })
        .await
    {
        Ok(outcome) => {
            let db_rec = state.db.clone();
            let col_id_rec = outcome.collection_id.clone();
            let row_id = row.id;
            let count = outcome.final_ids.len();
            let final_ids = outcome.final_ids;
            let pinned_ids = outcome.pinned_ids;
            let excluded_ids = outcome.excluded_ids;
            let _ = tokio::task::spawn_blocking(move || {
                db_rec.record_jellyfin_collection_sync_result(
                    row_id,
                    &CollectionSyncRecordUpdate {
                        jellyfin_collection_id: Some(&col_id_rec),
                        item_count: count,
                        error: None,
                        last_synced_ids: Some(&final_ids),
                        pinned_jellyfin_ids: Some(&pinned_ids),
                        excluded_jellyfin_ids: Some(&excluded_ids),
                    },
                )
            })
            .await;

            let message = if is_native_pull {
                format!(
                    "Pulled {} film(s) from Jellyfin collection '{}'.",
                    count, row.collection_name
                )
            } else {
                format!(
                    "Two-way synced {} film(s) with '{}' (+{} pushed, -{} pruned, {} kept from Jellyfin, {} Jellyfin removals respected).",
                    count,
                    row.collection_name,
                    outcome.added,
                    outcome.removed,
                    outcome.kept_from_jellyfin,
                    outcome.respected_removals
                )
            };

            Ok(JellyfinCollectionSyncResult {
                id: row.id,
                collection_name: row.collection_name.clone(),
                sync_mode: row.sync_mode.clone(),
                synced: true,
                jellyfin_configured: true,
                jellyfin_collection_id: Some(outcome.collection_id),
                item_count: count,
                added: outcome.added,
                removed: outcome.removed,
                kept_from_jellyfin: outcome.kept_from_jellyfin,
                respected_removals: outcome.respected_removals,
                message,
            })
        }
        Err(err) => {
            let err_msg = err.to_string();
            let db_rec = state.db.clone();
            let row_id = row.id;
            let err_rec = err_msg.clone();
            let _ = tokio::task::spawn_blocking(move || {
                db_rec.record_jellyfin_collection_sync_result(
                    row_id,
                    &CollectionSyncRecordUpdate {
                        jellyfin_collection_id: None,
                        item_count: 0,
                        error: Some(&err_rec),
                        last_synced_ids: None,
                        pinned_jellyfin_ids: None,
                        excluded_jellyfin_ids: None,
                    },
                )
            })
            .await;

            Ok(JellyfinCollectionSyncResult {
                id: row.id,
                collection_name: row.collection_name.clone(),
                sync_mode: row.sync_mode.clone(),
                synced: false,
                jellyfin_configured: true,
                jellyfin_collection_id: row.jellyfin_collection_id.clone(),
                item_count: 0,
                added: 0,
                removed: 0,
                kept_from_jellyfin: 0,
                respected_removals: 0,
                message: format!("Jellyfin collection sync failed: {err_msg}"),
            })
        }
    }
}

fn resolve_source_imdb_ids(
    db: &crate::db::Database,
    source_kind: &str,
    source_key: &str,
    scoring: &crate::engine::scoring::ScoringConfig,
    canons_dir: Option<&std::path::Path>,
    jf_public: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    match source_kind {
        "canon" => {
            let packs = load_canon_packs(canons_dir);
            let pack = packs
                .into_iter()
                .find(|p| p.id == source_key)
                .ok_or_else(|| anyhow::anyhow!("Canon pack '{source_key}' not found"))?;
            Ok(pack.entries.into_iter().map(|e| e.imdb_id).collect())
        }
        "following" => {
            let (_critics, items) = build_following_feed(db, 75.0, false, false, 200, jf_public)?;
            Ok(items.into_iter().map(|i| i.imdb_id).collect())
        }
        "saved_view" => {
            let params_json = if let Some(slug) = source_key.strip_prefix("builtin:") {
                built_in_smart_views()
                    .into_iter()
                    .find(|v| v.slug == slug)
                    .map(|v| v.filter)
                    .ok_or_else(|| anyhow::anyhow!("Built-in view '{slug}' not found"))?
            } else if let Some(id_str) = source_key.strip_prefix("saved:") {
                let vid: i64 = id_str
                    .parse()
                    .map_err(|_| anyhow::anyhow!("Invalid saved view ID '{id_str}'"))?;
                db.list_saved_views()?
                    .into_iter()
                    .find(|v| v.id == vid)
                    .map(|v| v.filter)
                    .ok_or_else(|| anyhow::anyhow!("Saved view #{vid} not found"))?
            } else {
                built_in_smart_views()
                    .into_iter()
                    .find(|v| v.slug == source_key)
                    .map(|v| v.filter)
                    .ok_or_else(|| anyhow::anyhow!("View '{source_key}' not found"))?
            };

            let params: BrowseParams = serde_json::from_value(params_json).unwrap_or_default();
            let weights = ScoringWeights::resolve(
                scoring,
                params.balance,
                params.w_imdb,
                params.w_tmdb,
                params.w_mc,
                params.w_rt_c,
                params.w_rt_a,
            );
            let filter = BrowseFilter {
                search: params
                    .q
                    .or(params.search)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
                genre: params.genre.filter(|g| !g.trim().is_empty()),
                year_min: params.year_min,
                year_max: params.year_max,
                min_votes: params.min_votes,
                max_votes: params.max_votes,
                runtime_min: params.runtime_min,
                runtime_max: params.runtime_max,
                min_score: params.min_score,
                min_metacritic: params.min_metacritic,
                min_critic_stddev: params.min_critic_stddev,
                min_audience_score: params.min_audience_score,
                min_audience_minus_critic: params.min_audience_minus_critic,
                max_polarization: params.max_polarization,
                not_in_library: false,
                in_library: true,
                missing_not_downloading: false,
                downloading: false,
                unwatched: params.unwatched,
                watched: params.watched,
                has_file: Some(true),
                sort_by: params.sort.unwrap_or(SortBy::Composite),
                serendipity: params.serendipity.unwrap_or(0.0).clamp(0.0, 1.5),
                limit: 250,
                offset: 0,
                weights,
                imdb_prior_votes: scoring.imdb_prior_votes,
                tmdb_prior_votes: scoring.tmdb_prior_votes,
                global_mean: scoring.global_mean,
            };
            let res = db.browse_movies(&filter, jf_public)?;
            Ok(res.items.into_iter().map(|m| m.imdb_id).collect())
        }
        other => anyhow::bail!("Unsupported collection source_kind '{other}'"),
    }
}
