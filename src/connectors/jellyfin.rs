// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::Client;
use serde::{Deserialize, Serialize};

use crate::config::JellyfinConfig;
use crate::connectors::{ConnectorHealth, JellyfinMovieState};
use crate::db::library::parse_valid_imdb_id;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(25);
const MAX_TRACKED_COLLECTION_IDS: usize = 5_000;

pub struct JellyfinClient {
    http: Client,
    base_url: String,
    api_key: String,
    configured_user_id: Option<String>,
}

/// Validates a Jellyfin user or item/collection ID (ASCII alphanumeric, `-`, `_`, 1..=128 bytes).
pub(crate) fn validate_jellyfin_id(raw: &str) -> Result<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        bail!("invalid Jellyfin id length");
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!("invalid characters in Jellyfin id");
    }
    Ok(trimmed)
}

fn validate_user_id(raw: &str) -> Result<&str> {
    validate_jellyfin_id(raw)
}

impl JellyfinClient {
    pub fn new(http: Client, cfg: &JellyfinConfig) -> Self {
        let user_id = cfg.user_id.trim();
        Self {
            http,
            base_url: cfg.url.trim().trim_end_matches('/').to_string(),
            api_key: cfg.api_key.expose().trim().to_string(),
            configured_user_id: if user_id.is_empty() {
                None
            } else {
                Some(user_id.to_string())
            },
        }
    }

    fn auth_header_value(&self) -> String {
        let sanitized: String = self
            .api_key
            .chars()
            .filter(|&c| c != '"' && c != '\r' && c != '\n')
            .collect();
        format!("MediaBrowser Token=\"{sanitized}\"")
    }

    pub async fn health_check(&self) -> Result<ConnectorHealth> {
        let url = format!("{}/System/Info/Public", self.base_url);
        let info: JellyfinPublicInfo = self
            .http
            .get(&url)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to reach Jellyfin")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Jellyfin /System/Info/Public returned error")?
            .json()
            .await
            .context("failed to decode Jellyfin system info")?;

        let _user_id = self.resolve_user_id().await?;
        Ok(ConnectorHealth {
            source: "jellyfin".to_string(),
            ok: true,
            version: info.version,
            message: format!(
                "Connected to {}",
                info.server_name.unwrap_or_else(|| "Jellyfin".into()),
            ),
        })
    }

    pub async fn resolve_user_id(&self) -> Result<String> {
        if let Some(id) = &self.configured_user_id {
            return Ok(validate_user_id(id)?.to_string());
        }

        let url = format!("{}/Users", self.base_url);
        let users: Vec<JellyfinUser> = self
            .http
            .get(&url)
            .header("Authorization", self.auth_header_value())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to list Jellyfin users")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Jellyfin /Users returned error status")?
            .json()
            .await
            .context("failed to decode Jellyfin users")?;

        let chosen = users
            .iter()
            .find(|u| {
                u.policy
                    .as_ref()
                    .map(|p| !p.is_disabled && p.is_administrator)
                    .unwrap_or(false)
            })
            .or_else(|| {
                users
                    .iter()
                    .find(|u| u.policy.as_ref().map(|p| !p.is_disabled).unwrap_or(true))
            })
            .or_else(|| users.first());

        match chosen {
            Some(u) => Ok(validate_user_id(&u.id)?.to_string()),
            None => bail!("no Jellyfin users found; configure jellyfin.user_id explicitly"),
        }
    }

    pub async fn fetch_movies(&self) -> Result<Vec<JellyfinMovieState>> {
        let user_id = self.resolve_user_id().await?;
        let url = format!("{}/Users/{user_id}/Items", self.base_url);

        let resp: JellyfinItemsResponse = self
            .http
            .get(&url)
            .query(&[
                ("IncludeItemTypes", "Movie"),
                ("Recursive", "true"),
                ("Fields", "ProviderIds,Tags,UserData"),
            ])
            .header("Authorization", self.auth_header_value())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to fetch Jellyfin movies")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Jellyfin Items endpoint returned error status")?
            .json()
            .await
            .context("failed to decode Jellyfin Items JSON")?;

        Ok(map_jellyfin_items(resp.items))
    }

    /// Finds an existing Jellyfin BoxSet (Collection) ID matching `name` (case-insensitive).
    pub async fn find_collection_by_name(&self, name: &str) -> Result<Option<String>> {
        let user_id = self.resolve_user_id().await?;
        let url = format!("{}/Users/{user_id}/Items", self.base_url);
        let resp: JellyfinBasicItemsResponse = self
            .http
            .get(&url)
            .query(&[("IncludeItemTypes", "BoxSet"), ("Recursive", "true")])
            .header("Authorization", self.auth_header_value())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to list Jellyfin collections")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Jellyfin collections lookup returned error")?
            .json()
            .await
            .context("failed to decode Jellyfin collections response")?;

        let target = name.trim().to_ascii_lowercase();
        Ok(resp
            .items
            .into_iter()
            .find(|c| c.name.trim().to_ascii_lowercase() == target)
            .map(|c| c.id))
    }

    /// Lists all existing BoxSet collections on the Jellyfin server so users can inspect,
    /// link, or import them for safe two-way synchronization.
    pub async fn list_collections(&self) -> Result<Vec<JellyfinRemoteCollection>> {
        let user_id = self.resolve_user_id().await?;
        let url = format!("{}/Users/{user_id}/Items", self.base_url);
        let resp: JellyfinBasicItemsResponse = self
            .http
            .get(&url)
            .query(&[
                ("IncludeItemTypes", "BoxSet"),
                ("Recursive", "true"),
                ("Fields", "ChildCount"),
                ("SortBy", "SortName"),
                ("SortOrder", "Ascending"),
            ])
            .header("Authorization", self.auth_header_value())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to list Jellyfin collections")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Jellyfin collections list returned error")?
            .json()
            .await
            .context("failed to decode Jellyfin collections list")?;

        Ok(resp
            .items
            .into_iter()
            .filter(|i| !i.id.trim().is_empty() && !i.name.trim().is_empty())
            .map(|i| JellyfinRemoteCollection {
                id: i.id,
                name: i.name,
                child_count: i.child_count.unwrap_or(0).max(0) as usize,
            })
            .collect())
    }

    /// Returns all movie Item IDs currently inside a Jellyfin BoxSet collection.
    pub async fn fetch_collection_item_ids(&self, collection_id: &str) -> Result<Vec<String>> {
        let user_id = self.resolve_user_id().await?;
        let col_id = validate_user_id(collection_id)?;
        let url = format!("{}/Users/{user_id}/Items", self.base_url);
        let resp: JellyfinBasicItemsResponse = self
            .http
            .get(&url)
            .query(&[
                ("ParentId", col_id),
                ("IncludeItemTypes", "Movie"),
                ("Recursive", "true"),
            ])
            .header("Authorization", self.auth_header_value())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to list items in Jellyfin collection")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Jellyfin collection items endpoint returned error")?
            .json()
            .await
            .context("failed to decode Jellyfin collection items")?;

        Ok(resp.items.into_iter().map(|i| i.id).collect())
    }

    /// Creates a new Jellyfin BoxSet collection using the official `POST /Collections` API.
    pub async fn create_collection(&self, name: &str, initial_ids: &[String]) -> Result<String> {
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            bail!("Jellyfin collection name cannot be empty");
        }
        let url = format!("{}/Collections", self.base_url);
        let mut query: Vec<(&str, String)> = vec![("name", trimmed_name.to_string())];
        if !initial_ids.is_empty() {
            let first_chunk: Vec<&str> = initial_ids.iter().take(50).map(String::as_str).collect();
            query.push(("ids", first_chunk.join(",")));
        }
        let created: JellyfinCreateCollectionResponse = self
            .http
            .post(&url)
            .query(&query)
            .header("Authorization", self.auth_header_value())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to POST /Collections in Jellyfin")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Jellyfin rejected POST /Collections")?
            .json()
            .await
            .context("failed to decode Jellyfin created collection response")?;

        let col_id = validate_user_id(&created.id)?.to_string();
        if initial_ids.len() > 50 {
            self.add_collection_items(&col_id, &initial_ids[50..])
                .await?;
        }
        Ok(col_id)
    }

    /// Adds item IDs to an existing Jellyfin collection in polite 50-item chunks.
    pub async fn add_collection_items(
        &self,
        collection_id: &str,
        item_ids: &[String],
    ) -> Result<()> {
        if item_ids.is_empty() {
            return Ok(());
        }
        let col_id = validate_user_id(collection_id)?;
        let url = format!("{}/Collections/{col_id}/Items", self.base_url);
        for chunk in item_ids.chunks(50) {
            let joined = chunk.join(",");
            self.http
                .post(&url)
                .query(&[("ids", joined.as_str())])
                .header("Authorization", self.auth_header_value())
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|e| e.without_url())
                .context("failed to add items to Jellyfin collection")?
                .error_for_status()
                .map_err(|e| e.without_url())
                .context("Jellyfin rejected POST /Collections/{id}/Items")?;
        }
        Ok(())
    }

    /// Removes item IDs from an existing Jellyfin collection in polite 50-item chunks.
    pub async fn remove_collection_items(
        &self,
        collection_id: &str,
        item_ids: &[String],
    ) -> Result<()> {
        if item_ids.is_empty() {
            return Ok(());
        }
        let col_id = validate_user_id(collection_id)?;
        let url = format!("{}/Collections/{col_id}/Items", self.base_url);
        for chunk in item_ids.chunks(50) {
            let joined = chunk.join(",");
            self.http
                .delete(&url)
                .query(&[("ids", joined.as_str())])
                .header("Authorization", self.auth_header_value())
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|e| e.without_url())
                .context("failed to remove items from Jellyfin collection")?
                .error_for_status()
                .map_err(|e| e.without_url())
                .context("Jellyfin rejected DELETE /Collections/{id}/Items")?;
        }
        Ok(())
    }

    /// Synchronizes a named Jellyfin Collection to match `desired_ids` via official REST diffing.
    /// Returns `(collection_id, added_count, removed_count)`.
    pub async fn sync_collection(
        &self,
        existing_collection_id: Option<&str>,
        collection_name: &str,
        desired_ids: &[String],
    ) -> Result<(String, usize, usize)> {
        let mut resolved_id = match existing_collection_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(id) => Some(id.to_string()),
            None => self.find_collection_by_name(collection_name).await?,
        };

        // Verify stored collection ID still exists; fall back to name lookup or fresh creation
        if let Some(id) = resolved_id.clone() {
            match self.fetch_collection_item_ids(&id).await {
                Ok(current_ids) => {
                    let (to_add, to_remove) = compute_collection_diff(&current_ids, desired_ids);
                    self.add_collection_items(&id, &to_add).await?;
                    self.remove_collection_items(&id, &to_remove).await?;
                    return Ok((id, to_add.len(), to_remove.len()));
                }
                Err(_) => {
                    resolved_id = self.find_collection_by_name(collection_name).await?;
                }
            }
        }

        if let Some(id) = resolved_id {
            let current_ids = self.fetch_collection_item_ids(&id).await?;
            let (to_add, to_remove) = compute_collection_diff(&current_ids, desired_ids);
            self.add_collection_items(&id, &to_add).await?;
            self.remove_collection_items(&id, &to_remove).await?;
            return Ok((id, to_add.len(), to_remove.len()));
        }

        let created_id = self.create_collection(collection_name, desired_ids).await?;
        Ok((created_id, desired_ids.len(), 0))
    }

    /// Safe 3-way two-way collection synchronization:
    /// - Preserves items manually added in Jellyfin (`pinned_ids`)
    /// - Respects items manually removed in Jellyfin (`excluded_ids`)
    /// - Pushes missing CineGraph items and only removes items that dropped out of CineGraph's
    ///   source AND were not manually pinned in Jellyfin.
    pub async fn sync_collection_two_way(
        &self,
        req: &TwoWayCollectionSyncRequest<'_>,
    ) -> Result<TwoWayCollectionSyncOutcome> {
        let mut resolved_id = match req
            .existing_collection_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(id) => Some(validate_jellyfin_id(id)?.to_string()),
            None => self.find_collection_by_name(req.collection_name).await?,
        };

        let mut current_ids_opt = None;
        if let Some(id) = resolved_id.clone() {
            match self.fetch_collection_item_ids(&id).await {
                Ok(ids) => current_ids_opt = Some(ids),
                Err(_) => {
                    // Fallback to name lookup ONLY if the stored BoxSet ID was deleted/recreated;
                    // propagate errors if fetching the newly resolved collection fails so we never
                    // treat a transient Jellyfin outage as an empty collection.
                    resolved_id = self.find_collection_by_name(req.collection_name).await?;
                    if let Some(found_id) = resolved_id.as_deref() {
                        current_ids_opt = Some(self.fetch_collection_item_ids(found_id).await?);
                    }
                }
            }
        }

        if let Some(id) = resolved_id {
            let current_ids =
                current_ids_opt.context("failed to read current Jellyfin collection items")?;
            if req.pull_only {
                let mut dedup_cur = Vec::new();
                let mut seen = HashSet::new();
                for item in current_ids {
                    if seen.insert(item.clone()) {
                        dedup_cur.push(item);
                        if dedup_cur.len() >= MAX_TRACKED_COLLECTION_IDS {
                            break;
                        }
                    }
                }
                return Ok(TwoWayCollectionSyncOutcome {
                    collection_id: id,
                    final_ids: dedup_cur,
                    pinned_ids: Vec::new(),
                    excluded_ids: Vec::new(),
                    added: 0,
                    removed: 0,
                    kept_from_jellyfin: 0,
                    respected_removals: 0,
                });
            }

            let diff = compute_two_way_collection_diff(
                &current_ids,
                req.desired_ids,
                req.prev_synced_ids,
                req.pinned_ids,
                req.excluded_ids,
            );
            self.add_collection_items(&id, &diff.to_add).await?;
            self.remove_collection_items(&id, &diff.to_remove).await?;
            return Ok(TwoWayCollectionSyncOutcome {
                collection_id: id,
                final_ids: diff.final_ids,
                pinned_ids: diff.new_pinned,
                excluded_ids: diff.new_excluded,
                added: diff.to_add.len(),
                removed: diff.to_remove.len(),
                kept_from_jellyfin: diff.kept_from_jellyfin,
                respected_removals: diff.respected_removals,
            });
        }

        if req.pull_only {
            bail!(
                "Jellyfin collection '{}' was not found on the server",
                req.collection_name
            );
        }

        // New collection: respect any prior exclusions
        let excl_set: HashSet<&str> = req.excluded_ids.iter().map(String::as_str).collect();
        let mut initial = Vec::new();
        let mut seen = HashSet::new();
        for id in req.desired_ids.iter().chain(req.pinned_ids.iter()) {
            if !excl_set.contains(id.as_str()) && seen.insert(id.as_str()) {
                initial.push(id.clone());
            }
        }
        let created_id = self
            .create_collection(req.collection_name, &initial)
            .await?;
        Ok(TwoWayCollectionSyncOutcome {
            collection_id: created_id,
            final_ids: initial.clone(),
            pinned_ids: req.pinned_ids.to_vec(),
            excluded_ids: req.excluded_ids.to_vec(),
            added: initial.len(),
            removed: 0,
            kept_from_jellyfin: 0,
            respected_removals: 0,
        })
    }
}

pub struct TwoWayCollectionSyncRequest<'a> {
    pub existing_collection_id: Option<&'a str>,
    pub collection_name: &'a str,
    pub desired_ids: &'a [String],
    pub prev_synced_ids: &'a [String],
    pub pinned_ids: &'a [String],
    pub excluded_ids: &'a [String],
    pub pull_only: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct JellyfinRemoteCollection {
    pub id: String,
    pub name: String,
    pub child_count: usize,
}

#[derive(Debug, Clone)]
pub struct TwoWayCollectionDiff {
    pub final_ids: Vec<String>,
    pub to_add: Vec<String>,
    pub to_remove: Vec<String>,
    pub new_pinned: Vec<String>,
    pub new_excluded: Vec<String>,
    pub kept_from_jellyfin: usize,
    pub respected_removals: usize,
}

#[derive(Debug, Clone)]
pub struct TwoWayCollectionSyncOutcome {
    pub collection_id: String,
    pub final_ids: Vec<String>,
    pub pinned_ids: Vec<String>,
    pub excluded_ids: Vec<String>,
    pub added: usize,
    pub removed: usize,
    pub kept_from_jellyfin: usize,
    pub respected_removals: usize,
}

/// Deterministic 3-way set reconciliation between Jellyfin (`current_jf`), CineGraph (`desired_cg`),
/// and the last synced snapshot (`prev_synced`).
pub fn compute_two_way_collection_diff(
    current_jf: &[String],
    desired_cg: &[String],
    prev_synced: &[String],
    prev_pinned: &[String],
    prev_excluded: &[String],
) -> TwoWayCollectionDiff {
    let cur_set: HashSet<&str> = current_jf.iter().map(String::as_str).collect();
    let des_set: HashSet<&str> = desired_cg.iter().map(String::as_str).collect();
    let prev_set: HashSet<&str> = prev_synced.iter().map(String::as_str).collect();

    let mut pinned: Vec<String> = Vec::new();
    let mut pinned_set: HashSet<String> = HashSet::new();
    let mut excluded: Vec<String> = Vec::new();
    let mut excluded_set: HashSet<String> = HashSet::new();

    for id in prev_pinned {
        if pinned_set.insert(id.clone()) {
            pinned.push(id.clone());
        }
    }
    for id in prev_excluded {
        if excluded_set.insert(id.clone()) {
            excluded.push(id.clone());
        }
    }

    if prev_set.is_empty() {
        // First link to an existing Jellyfin collection: preserve every item already inside it!
        for id in current_jf {
            if !des_set.contains(id.as_str()) && pinned_set.insert(id.clone()) {
                pinned.push(id.clone());
            }
            excluded_set.remove(id.as_str());
        }
    } else {
        // Detect manual additions in Jellyfin since last sync (O(N) set updates)
        for id in current_jf {
            if !prev_set.contains(id.as_str()) {
                excluded_set.remove(id.as_str());
                if !des_set.contains(id.as_str()) && pinned_set.insert(id.clone()) {
                    pinned.push(id.clone());
                }
            }
        }
        // Detect manual removals in Jellyfin since last sync
        for id in prev_synced {
            if !cur_set.contains(id.as_str()) {
                pinned_set.remove(id.as_str());
                if des_set.contains(id.as_str()) && excluded_set.insert(id.clone()) {
                    excluded.push(id.clone());
                }
            }
        }
    }

    // Single O(N) compaction pass + bounded growth cap
    pinned.retain(|x| pinned_set.contains(x));
    excluded.retain(|x| excluded_set.contains(x));
    if pinned.len() > MAX_TRACKED_COLLECTION_IDS {
        let drop_n = pinned.len() - MAX_TRACKED_COLLECTION_IDS;
        pinned.drain(0..drop_n);
    }
    if excluded.len() > MAX_TRACKED_COLLECTION_IDS {
        let drop_n = excluded.len() - MAX_TRACKED_COLLECTION_IDS;
        excluded.drain(0..drop_n);
        excluded_set = excluded.iter().cloned().collect();
    }

    // Build final target = (desired_cg ∪ pinned) \ excluded
    let mut final_ids = Vec::new();
    let mut final_set = HashSet::new();
    let mut kept_from_jellyfin = 0usize;
    let mut respected_removals = 0usize;

    for id in desired_cg {
        if excluded_set.contains(id.as_str()) {
            respected_removals += 1;
            continue;
        }
        if final_set.insert(id.clone()) {
            final_ids.push(id.clone());
        }
    }
    for id in &pinned {
        if !excluded_set.contains(id.as_str()) && final_set.insert(id.clone()) {
            final_ids.push(id.clone());
            kept_from_jellyfin += 1;
        }
    }

    let (to_add, to_remove) = compute_collection_diff(current_jf, &final_ids);

    TwoWayCollectionDiff {
        final_ids,
        to_add,
        to_remove,
        new_pinned: pinned,
        new_excluded: excluded,
        kept_from_jellyfin,
        respected_removals,
    }
}

/// Deterministic set diff returning `(to_add, to_remove)` preserving order and deduplicating.
pub fn compute_collection_diff(
    current_ids: &[String],
    desired_ids: &[String],
) -> (Vec<String>, Vec<String>) {
    let cur_set: HashSet<&str> = current_ids.iter().map(String::as_str).collect();
    let des_set: HashSet<&str> = desired_ids.iter().map(String::as_str).collect();

    let mut seen_add = HashSet::new();
    let to_add: Vec<String> = desired_ids
        .iter()
        .filter(|id| !cur_set.contains(id.as_str()) && seen_add.insert(id.as_str()))
        .cloned()
        .collect();

    let mut seen_rm = HashSet::new();
    let to_remove: Vec<String> = current_ids
        .iter()
        .filter(|id| !des_set.contains(id.as_str()) && seen_rm.insert(id.as_str()))
        .cloned()
        .collect();

    (to_add, to_remove)
}

fn map_jellyfin_items(items: Vec<JellyfinMovieItem>) -> Vec<JellyfinMovieState> {
    items
        .into_iter()
        .map(|item| {
            let imdb_id = item
                .provider_ids
                .get("Imdb")
                .or_else(|| item.provider_ids.get("imdb"))
                .and_then(|s| parse_valid_imdb_id(s));

            let tmdb_id = item
                .provider_ids
                .get("Tmdb")
                .or_else(|| item.provider_ids.get("tmdb"))
                .and_then(|s| s.trim().parse::<i64>().ok())
                .filter(|&id| id > 0);

            let user_data = item.user_data.unwrap_or_default();

            JellyfinMovieState {
                imdb_id,
                tmdb_id,
                jellyfin_id: item.id,
                watched: user_data.played,
                play_count: user_data.play_count,
                favorite: user_data.is_favorite,
                tags: item.tags,
            }
        })
        .collect()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JellyfinPublicInfo {
    server_name: Option<String>,
    version: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JellyfinUser {
    id: String,
    policy: Option<JellyfinUserPolicy>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JellyfinUserPolicy {
    #[serde(default)]
    is_administrator: bool,
    #[serde(default)]
    is_disabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JellyfinItemsResponse {
    #[serde(default)]
    items: Vec<JellyfinMovieItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JellyfinBasicItemsResponse {
    #[serde(default)]
    items: Vec<JellyfinBasicItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JellyfinBasicItem {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    child_count: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JellyfinCreateCollectionResponse {
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JellyfinMovieItem {
    id: String,
    #[serde(default)]
    provider_ids: HashMap<String, String>,
    #[serde(default)]
    tags: Vec<String>,
    user_data: Option<JellyfinUserData>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JellyfinUserData {
    #[serde(default)]
    played: bool,
    #[serde(default)]
    play_count: i64,
    #[serde(default)]
    is_favorite: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_user_id_blocks_path_traversal_and_query_injection() {
        assert_eq!(
            validate_user_id("0123456789abcdef0123456789abcdef").unwrap(),
            "0123456789abcdef0123456789abcdef"
        );
        assert_eq!(validate_user_id("user-1_abc").unwrap(), "user-1_abc");
        assert!(validate_user_id("").is_err());
        assert!(validate_user_id("../Users").is_err());
        assert!(validate_user_id("abc?admin=true").is_err());
        assert!(validate_user_id("abc/def").is_err());
        assert!(validate_user_id(&"a".repeat(129)).is_err());
    }

    #[test]
    fn maps_jellyfin_items_and_rejects_malformed_imdb_ids() {
        let items = vec![JellyfinMovieItem {
            id: "jf-1".into(),
            provider_ids: HashMap::from([
                ("Imdb".into(), "TT0133093".into()),
                ("Tmdb".into(), "603".into()),
            ]),
            tags: vec!["Vibes".into()],
            user_data: Some(JellyfinUserData {
                played: true,
                play_count: 2,
                is_favorite: true,
            }),
        }];
        let mapped = map_jellyfin_items(items);
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[0].imdb_id.as_deref(), Some("tt0133093"));
        assert_eq!(mapped[0].tmdb_id, Some(603));
        assert!(mapped[0].watched);
        assert_eq!(mapped[0].tags, vec!["Vibes".to_string()]);
    }

    #[test]
    fn compute_collection_diff_deduplicates_and_computes_exact_add_remove() {
        let current = vec!["a".into(), "b".into(), "c".into(), "b".into()];
        let desired = vec!["b".into(), "d".into(), "e".into(), "d".into()];
        let (to_add, to_remove) = compute_collection_diff(&current, &desired);
        assert_eq!(to_add, vec!["d".to_string(), "e".to_string()]);
        assert_eq!(to_remove, vec!["a".to_string(), "c".to_string()]);
    }

    #[test]
    fn two_way_collection_diff_preserves_jellyfin_additions_and_respects_removals() {
        // 1. First link to an existing Jellyfin collection with manual item "jf_manual"
        let first = compute_two_way_collection_diff(
            &["jf_manual".into(), "shared".into()],
            &["shared".into(), "cg_new".into()],
            &[],
            &[],
            &[],
        );
        assert_eq!(first.to_add, vec!["cg_new".to_string()]);
        assert!(
            first.to_remove.is_empty(),
            "must never wipe pre-existing Jellyfin items"
        );
        assert_eq!(first.new_pinned, vec!["jf_manual".to_string()]);
        assert_eq!(first.kept_from_jellyfin, 1);

        // 2. Next sync: user removed "shared" inside Jellyfin AND added "jf_extra" inside Jellyfin
        let second = compute_two_way_collection_diff(
            &["jf_manual".into(), "cg_new".into(), "jf_extra".into()],
            &["shared".into(), "cg_new".into()],
            &first.final_ids,
            &first.new_pinned,
            &first.new_excluded,
        );
        assert!(
            second.to_add.is_empty(),
            "must NOT re-add 'shared' that user removed in Jellyfin"
        );
        assert!(
            second.to_remove.is_empty(),
            "must NOT remove 'jf_extra' that user added in Jellyfin"
        );
        assert_eq!(second.new_excluded, vec!["shared".to_string()]);
        assert_eq!(second.respected_removals, 1);
        assert_eq!(second.kept_from_jellyfin, 2);
    }
}
