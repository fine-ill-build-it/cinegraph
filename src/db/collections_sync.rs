// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::collections::HashSet;

use anyhow::{Context, Result, bail};
use jiff::Timestamp;
use rusqlite::{OptionalExtension, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::db::Database;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JellyfinCollectionSyncRow {
    pub id: i64,
    pub source_kind: String,
    pub source_key: String,
    pub collection_name: String,
    pub jellyfin_collection_id: Option<String>,
    pub sync_mode: String,
    pub enabled: bool,
    pub auto_sync: bool,
    pub last_synced_at: Option<String>,
    pub last_item_count: i64,
    pub last_error: Option<String>,
    #[serde(default, skip_serializing)]
    pub last_synced_ids: Vec<String>,
    #[serde(default)]
    pub pinned_jellyfin_ids: Vec<String>,
    #[serde(default)]
    pub excluded_jellyfin_ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpsertJellyfinCollectionSync {
    pub source_kind: String,
    pub source_key: String,
    pub collection_name: String,
    #[serde(default)]
    pub jellyfin_collection_id: Option<String>,
    #[serde(default = "default_sync_mode")]
    pub sync_mode: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_sync: bool,
}

fn default_true() -> bool {
    true
}

fn default_sync_mode() -> String {
    "two_way".to_string()
}

pub struct CollectionSyncRecordUpdate<'a> {
    pub jellyfin_collection_id: Option<&'a str>,
    pub item_count: usize,
    pub error: Option<&'a str>,
    pub last_synced_ids: Option<&'a [String]>,
    pub pinned_jellyfin_ids: Option<&'a [String]>,
    pub excluded_jellyfin_ids: Option<&'a [String]>,
}

impl Database {
    pub fn list_jellyfin_collection_syncs(&self) -> Result<Vec<JellyfinCollectionSyncRow>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, source_kind, source_key, collection_name, jellyfin_collection_id,
                    sync_mode, enabled, auto_sync, last_synced_at, last_item_count, last_error,
                    last_synced_ids_json, pinned_jellyfin_ids_json, excluded_jellyfin_ids_json
             FROM jellyfin_collection_syncs
             ORDER BY source_kind ASC, collection_name ASC",
        )?;
        let rows = stmt.query_map([], decode_sync_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_jellyfin_collection_sync(
        &self,
        id: i64,
    ) -> Result<Option<JellyfinCollectionSyncRow>> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT id, source_kind, source_key, collection_name, jellyfin_collection_id,
                    sync_mode, enabled, auto_sync, last_synced_at, last_item_count, last_error,
                    last_synced_ids_json, pinned_jellyfin_ids_json, excluded_jellyfin_ids_json
             FROM jellyfin_collection_syncs
             WHERE id = ?1",
            params![id],
            decode_sync_row,
        )
        .optional()
        .context("failed to load jellyfin collection sync")
    }

    pub fn upsert_jellyfin_collection_sync(
        &self,
        input: &UpsertJellyfinCollectionSync,
    ) -> Result<JellyfinCollectionSyncRow> {
        let kind = input.source_kind.trim();
        if !matches!(
            kind,
            "saved_view" | "canon" | "following" | "jellyfin_native"
        ) {
            bail!("source_kind must be one of: saved_view, canon, following, jellyfin_native");
        }
        let mode = input.sync_mode.trim();
        if !matches!(mode, "two_way" | "push_mirror" | "pull_only") {
            bail!("sync_mode must be one of: two_way, push_mirror, pull_only");
        }
        let key = input.source_key.trim();
        let name = input.collection_name.trim();
        if key.is_empty() || key.len() > 160 {
            bail!("source_key must be between 1 and 160 characters");
        }
        if name.is_empty() || name.len() > 120 {
            bail!("collection_name must be between 1 and 120 characters");
        }
        let col_id = match input
            .jellyfin_collection_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => Some(crate::connectors::jellyfin::validate_jellyfin_id(raw)?),
            None => None,
        };

        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO jellyfin_collection_syncs (
                source_kind, source_key, collection_name, jellyfin_collection_id, sync_mode, enabled, auto_sync
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(source_kind, source_key) DO UPDATE SET
                collection_name = excluded.collection_name,
                jellyfin_collection_id = COALESCE(excluded.jellyfin_collection_id, jellyfin_collection_syncs.jellyfin_collection_id),
                sync_mode = excluded.sync_mode,
                enabled = excluded.enabled,
                auto_sync = excluded.auto_sync",
            params![
                kind,
                key,
                name,
                col_id,
                mode,
                i64::from(input.enabled),
                i64::from(input.auto_sync),
            ],
        )
        .context("failed to upsert jellyfin_collection_syncs")?;

        conn.query_row(
            "SELECT id, source_kind, source_key, collection_name, jellyfin_collection_id,
                    sync_mode, enabled, auto_sync, last_synced_at, last_item_count, last_error,
                    last_synced_ids_json, pinned_jellyfin_ids_json, excluded_jellyfin_ids_json
             FROM jellyfin_collection_syncs
             WHERE source_kind = ?1 AND source_key = ?2",
            params![kind, key],
            decode_sync_row,
        )
        .context("failed to reload upserted jellyfin collection sync")
    }

    pub fn delete_jellyfin_collection_sync(&self, id: i64) -> Result<bool> {
        let conn = self.conn()?;
        let affected = conn
            .execute(
                "DELETE FROM jellyfin_collection_syncs WHERE id = ?1",
                params![id],
            )
            .context("failed to delete jellyfin collection sync")?;
        Ok(affected > 0)
    }

    pub fn record_jellyfin_collection_sync_result(
        &self,
        id: i64,
        update: &CollectionSyncRecordUpdate<'_>,
    ) -> Result<()> {
        let conn = self.conn()?;
        let now = Timestamp::now().to_string();
        let synced_json = update
            .last_synced_ids
            .map(|ids| serde_json::to_string(ids).unwrap_or_else(|_| "[]".to_string()));
        let pinned_json = update
            .pinned_jellyfin_ids
            .map(|ids| serde_json::to_string(ids).unwrap_or_else(|_| "[]".to_string()));
        let excluded_json = update
            .excluded_jellyfin_ids
            .map(|ids| serde_json::to_string(ids).unwrap_or_else(|_| "[]".to_string()));

        conn.execute(
            "UPDATE jellyfin_collection_syncs
             SET jellyfin_collection_id = COALESCE(?1, jellyfin_collection_id),
                 last_synced_at = ?2,
                 last_item_count = ?3,
                 last_error = ?4,
                 last_synced_ids_json = COALESCE(?5, last_synced_ids_json),
                 pinned_jellyfin_ids_json = COALESCE(?6, pinned_jellyfin_ids_json),
                 excluded_jellyfin_ids_json = COALESCE(?7, excluded_jellyfin_ids_json)
             WHERE id = ?8",
            params![
                update.jellyfin_collection_id,
                now,
                update.item_count as i64,
                update.error,
                synced_json,
                pinned_json,
                excluded_json,
                id
            ],
        )
        .context("failed to record jellyfin collection sync result")?;
        Ok(())
    }

    /// Maps a list of IMDb IDs to deduplicated Jellyfin item IDs present in `library_state`
    /// (strictly rows synced from Jellyfin, not Plex/Emby).
    pub fn resolve_jellyfin_ids_for_imdb_ids(&self, imdb_ids: &[String]) -> Result<Vec<String>> {
        if imdb_ids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn()?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();

        for chunk in imdb_ids.chunks(500) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT jellyfin_id
                 FROM library_state
                 WHERE imdb_id IN ({placeholders})
                   AND jellyfin_id IS NOT NULL
                   AND (media_source IS NULL OR media_source = 'jellyfin')"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(chunk.iter()), |r| r.get::<_, String>(0))?;
            for row in rows {
                let id = row?;
                if !id.trim().is_empty() && seen.insert(id.clone()) {
                    out.push(id);
                }
            }
        }
        Ok(out)
    }
}

fn decode_json_vec(raw: Option<String>) -> Vec<String> {
    raw.and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default()
}

fn decode_sync_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<JellyfinCollectionSyncRow> {
    Ok(JellyfinCollectionSyncRow {
        id: r.get(0)?,
        source_kind: r.get(1)?,
        source_key: r.get(2)?,
        collection_name: r.get(3)?,
        jellyfin_collection_id: r.get(4)?,
        sync_mode: r
            .get::<_, Option<String>>(5)?
            .unwrap_or_else(default_sync_mode),
        enabled: r.get::<_, i64>(6)? != 0,
        auto_sync: r.get::<_, i64>(7)? != 0,
        last_synced_at: r.get(8)?,
        last_item_count: r.get(9)?,
        last_error: r.get(10)?,
        last_synced_ids: decode_json_vec(r.get(11).ok()),
        pinned_jellyfin_ids: decode_json_vec(r.get(12).ok()),
        excluded_jellyfin_ids: decode_json_vec(r.get(13).ok()),
    })
}
