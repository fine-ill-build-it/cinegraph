// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::collections::HashMap;

use anyhow::{Context, Result};
use jiff::Timestamp;
use rusqlite::{ErrorCode, OptionalExtension, params};
use serde::Serialize;

use crate::connectors::{ArrLibraryItem, JellyfinMovieState, MediaServerMovieState};
use crate::db::Database;

#[derive(Debug, Clone)]
pub struct LibrarySyncSummary {
    pub synced_count: usize,
    pub skipped_without_imdb: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryEventRow {
    pub id: i64,
    pub imdb_id: String,
    pub title: String,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    pub event_type: String,
    pub old_value: Option<String>,
    pub new_value: Option<String>,
    pub detected_at: String,
}

impl Database {
    /// Atomically syncs Radarr or Scryer library & queue state into `library_state`,
    /// preserving any Jellyfin playback/tag metadata already cached.
    pub fn sync_arr_library(
        &self,
        arr_source: &str,
        items: &[ArrLibraryItem],
    ) -> Result<LibrarySyncSummary> {
        self.sync_arr_library_inner(arr_source, items, true)
    }

    /// Upserts ONLY the given targeted subset of Radarr/Scryer movies into `library_state`
    /// without clearing or pruning any other movies (used by fast targeted Rescan).
    pub fn sync_arr_library_subset(
        &self,
        arr_source: &str,
        items: &[ArrLibraryItem],
    ) -> Result<LibrarySyncSummary> {
        if items.is_empty() {
            return Ok(LibrarySyncSummary {
                synced_count: 0,
                skipped_without_imdb: 0,
            });
        }
        self.sync_arr_library_inner(arr_source, items, false)
    }

    fn sync_arr_library_inner(
        &self,
        arr_source: &str,
        items: &[ArrLibraryItem],
        replace_all: bool,
    ) -> Result<LibrarySyncSummary> {
        let mut conn = self.conn()?;
        let now = Timestamp::now().to_string();
        let tx = conn.transaction().context("failed to begin arr sync tx")?;

        // Snapshot existing owned files BEFORE updating so the Silent-Upgrade Watchdog
        // detects any quality_name, resolution, or file_edition replacements cleanly.
        struct OwnedSnapshot {
            quality_name: Option<String>,
            resolution: Option<String>,
            file_edition: Option<String>,
        }
        let mut prev_owned: HashMap<String, OwnedSnapshot> = HashMap::new();
        {
            let mut snap_stmt = tx.prepare(
                "SELECT imdb_id, quality_name, resolution, file_edition
                 FROM library_state
                 WHERE arr_source = ?1 AND has_file = 1",
            )?;
            let rows = snap_stmt.query_map(params![arr_source], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    OwnedSnapshot {
                        quality_name: r.get(1)?,
                        resolution: r.get(2)?,
                        file_edition: r.get(3)?,
                    },
                ))
            })?;
            for row in rows {
                let (id, snap) = row?;
                prev_owned.insert(id, snap);
            }
        }

        if replace_all {
            // Clear stale arr state for this source (keeping Jellyfin columns intact)
            tx.execute(
                "UPDATE library_state
                 SET in_arr = 0, arr_source = NULL, monitored = 0, has_file = 0, is_downloading = 0,
                     is_available = 1, release_status = NULL, home_release_date = NULL,
                     arr_id = NULL, resolution = NULL, quality_profile_id = NULL,
                     quality_profile_name = NULL, file_edition = NULL, file_runtime_min = NULL, relative_path = NULL,
                     size_on_disk_bytes = NULL, quality_name = NULL, quality_rank = 0,
                     hdr_format = NULL, audio_format = NULL,
                     audio_languages_json = '[]', subtitle_languages_json = '[]',
                     date_added = NULL, synced_at = ?1
                 WHERE arr_source = ?2",
                params![now, arr_source],
            )
            .context("failed to clear stale arr rows")?;
        }

        let mut synced_count = 0usize;
        let mut skipped_without_imdb = 0usize;
        let mut detected_events: Vec<(String, &'static str, Option<String>, Option<String>)> =
            Vec::new();

        {
            let mut lookup_imdb_by_tmdb =
                tx.prepare_cached("SELECT imdb_id FROM movies WHERE tmdb_id = ?1 LIMIT 1")?;

            let mut upsert = tx
                .prepare_cached(
                    "INSERT INTO library_state (
                        imdb_id, tmdb_id, in_arr, arr_source, arr_id,
                        monitored, has_file, is_downloading, is_available,
                        release_status, home_release_date, resolution,
                        quality_profile_id, quality_profile_name, file_edition, file_runtime_min, relative_path,
                        size_on_disk_bytes, quality_name, quality_rank, hdr_format, audio_format,
                        audio_languages_json, subtitle_languages_json,
                        date_added, synced_at
                    ) VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)
                    ON CONFLICT(imdb_id) DO UPDATE SET
                        tmdb_id = COALESCE(excluded.tmdb_id, library_state.tmdb_id),
                        in_arr = 1,
                        arr_source = excluded.arr_source,
                        arr_id = excluded.arr_id,
                        monitored = excluded.monitored,
                        has_file = excluded.has_file,
                        is_downloading = excluded.is_downloading,
                        is_available = excluded.is_available,
                        release_status = excluded.release_status,
                        home_release_date = excluded.home_release_date,
                        resolution = excluded.resolution,
                        quality_profile_id = excluded.quality_profile_id,
                        quality_profile_name = excluded.quality_profile_name,
                        file_edition = excluded.file_edition,
                        file_runtime_min = excluded.file_runtime_min,
                        relative_path = excluded.relative_path,
                        size_on_disk_bytes = excluded.size_on_disk_bytes,
                        quality_name = excluded.quality_name,
                        quality_rank = excluded.quality_rank,
                        hdr_format = excluded.hdr_format,
                        audio_format = excluded.audio_format,
                        audio_languages_json = excluded.audio_languages_json,
                        subtitle_languages_json = excluded.subtitle_languages_json,
                        date_added = excluded.date_added,
                        synced_at = excluded.synced_at",
                )
                .context("failed to prepare library_state arr upsert")?;

            let mut link_tmdb = tx
                .prepare_cached(
                    "UPDATE movies SET tmdb_id = ?1 WHERE imdb_id = ?2 AND tmdb_id IS NULL",
                )
                .context("failed to prepare movie tmdb_id link")?;

            let mut seed_movie_with_tmdb = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO movies (imdb_id, tmdb_id, title, year)
                     VALUES (?1, ?2, ?3, ?4)",
                )
                .context("failed to prepare library movie stub insert")?;

            let mut seed_movie_no_tmdb = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO movies (imdb_id, title, year)
                     VALUES (?1, ?2, ?3)",
                )
                .context("failed to prepare library movie stub fallback insert")?;

            let mut delete_fts = tx
                .prepare_cached(
                    "DELETE FROM movies_fts WHERE rowid = (SELECT rowid FROM movies WHERE imdb_id = ?1)",
                )
                .context("failed to prepare library movie FTS cleanup")?;

            let mut insert_fts = tx
                .prepare_cached(
                    "INSERT INTO movies_fts (rowid, imdb_id, title, original_title, credits_text)
                     SELECT rowid, imdb_id, title, '', '' FROM movies WHERE imdb_id = ?1",
                )
                .context("failed to prepare library movie FTS insert")?;

            for item in items {
                let mut imdb_id = item.imdb_id.as_deref().and_then(parse_valid_imdb_id);

                if imdb_id.is_none()
                    && let Some(tmdb_id) = item.tmdb_id.filter(|&id| id > 0)
                {
                    imdb_id = lookup_imdb_by_tmdb
                        .query_row(params![tmdb_id], |r| r.get::<_, String>(0))
                        .optional()?;
                }

                let Some(imdb_id) = imdb_id else {
                    skipped_without_imdb += 1;
                    continue;
                };

                // Silent-Upgrade Watchdog comparison for already-owned files
                if item.has_file
                    && let Some(prev) = prev_owned.get(&imdb_id)
                {
                    let mut logged_quality = false;
                    if let (Some(oq), Some(nq)) = (
                        prev.quality_name
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty()),
                        item.quality_name
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty()),
                    ) && oq != nq
                    {
                        detected_events.push((
                            imdb_id.clone(),
                            "quality_changed",
                            Some(oq.to_string()),
                            Some(nq.to_string()),
                        ));
                        logged_quality = true;
                    }
                    if !logged_quality
                        && let (Some(or), Some(nr)) = (
                            prev.resolution
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty()),
                            item.resolution
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty()),
                        )
                        && or != nr
                    {
                        detected_events.push((
                            imdb_id.clone(),
                            "resolution_changed",
                            Some(or.to_string()),
                            Some(nr.to_string()),
                        ));
                    }
                    let old_ed_norm = prev
                        .file_edition
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let new_ed_norm = item
                        .file_edition
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if old_ed_norm != new_ed_norm
                        && (old_ed_norm.is_some() || new_ed_norm.is_some())
                    {
                        detected_events.push((
                            imdb_id.clone(),
                            "edition_changed",
                            old_ed_norm.map(String::from),
                            new_ed_norm.map(String::from),
                        ));
                    }
                }

                let audio_langs_json = serde_json::to_string(&item.audio_languages)
                    .unwrap_or_else(|_| "[]".to_string());
                let sub_langs_json = serde_json::to_string(&item.subtitle_languages)
                    .unwrap_or_else(|_| "[]".to_string());

                let tmdb_opt = item.tmdb_id.filter(|&id| id > 0);
                let is_available = item.is_available.unwrap_or(true);
                upsert.execute(params![
                    imdb_id,
                    tmdb_opt,
                    arr_source,
                    item.arr_id,
                    i64::from(item.monitored),
                    i64::from(item.has_file),
                    i64::from(item.is_downloading),
                    i64::from(is_available),
                    item.release_status,
                    item.home_release_date,
                    item.resolution,
                    item.quality_profile_id,
                    item.quality_profile_name,
                    item.file_edition,
                    item.file_runtime_min.filter(|&m| m > 0),
                    item.relative_path,
                    item.size_on_disk_bytes.filter(|&b| b > 0),
                    item.quality_name,
                    item.quality_rank,
                    item.hdr_format,
                    item.audio_format,
                    audio_langs_json,
                    sub_langs_json,
                    item.date_added,
                    now,
                ])?;

                if let Some(title) = item
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let mut inserted = seed_movie_with_tmdb
                        .execute(params![imdb_id, tmdb_opt, title, item.year])
                        .unwrap_or(0);
                    if inserted == 0 && tmdb_opt.is_some() {
                        inserted = seed_movie_no_tmdb
                            .execute(params![imdb_id, title, item.year])
                            .unwrap_or(0);
                    }
                    if inserted > 0 {
                        delete_fts.execute(params![imdb_id])?;
                        insert_fts.execute(params![imdb_id])?;
                    }
                }

                if let Some(tmdb_id) = tmdb_opt {
                    match link_tmdb.execute(params![tmdb_id, imdb_id]) {
                        Ok(_) => {}
                        Err(rusqlite::Error::SqliteFailure(err, _))
                            if err.code == ErrorCode::ConstraintViolation => {}
                        Err(err) => return Err(err.into()),
                    }
                }

                synced_count += 1;
            }
        }

        // Record detected silent quality/resolution/edition changes and cap log size
        if !detected_events.is_empty() {
            let mut ins_ev = tx.prepare_cached(
                "INSERT INTO library_events (imdb_id, event_type, old_value, new_value, detected_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for (ev_imdb, ev_type, old_v, new_v) in detected_events {
                ins_ev.execute(params![ev_imdb, ev_type, old_v, new_v, now])?;
            }
            drop(ins_ev);
            tx.execute(
                "DELETE FROM library_events
                 WHERE id NOT IN (
                     SELECT id FROM library_events ORDER BY detected_at DESC, id DESC LIMIT 500
                 )",
                [],
            )?;
        }

        if replace_all {
            // Prune rows that are neither in arr nor in jellyfin
            tx.execute(
                "DELETE FROM library_state WHERE in_arr = 0 AND jellyfin_id IS NULL",
                [],
            )?;
        }

        tx.commit().context("failed to commit arr sync tx")?;
        drop(conn);
        self.bump_library();
        Ok(LibrarySyncSummary {
            synced_count,
            skipped_without_imdb,
        })
    }

    /// Atomically syncs Jellyfin watched state, play count, favorites, and custom tags into `library_state`.
    pub fn sync_jellyfin_library(
        &self,
        items: &[JellyfinMovieState],
    ) -> Result<LibrarySyncSummary> {
        let converted: Vec<MediaServerMovieState> = items
            .iter()
            .map(|i| MediaServerMovieState {
                imdb_id: i.imdb_id.clone(),
                tmdb_id: i.tmdb_id,
                item_id: i.jellyfin_id.clone(),
                media_source: "jellyfin".to_string(),
                media_url: None,
                watched: i.watched,
                play_count: i.play_count,
                favorite: i.favorite,
                tags: i.tags.clone(),
            })
            .collect();
        self.sync_media_server_library("jellyfin", &converted)
    }

    /// Atomically syncs any media server (`jellyfin`, `plex`, or `emby`) into `library_state`,
    /// preserving `*arr` columns and other media servers' rows cleanly.
    pub fn sync_media_server_library(
        &self,
        source: &str,
        items: &[MediaServerMovieState],
    ) -> Result<LibrarySyncSummary> {
        let mut conn = self.conn()?;
        let now = Timestamp::now().to_string();
        let tx = conn
            .transaction()
            .with_context(|| format!("failed to begin {source} sync tx"))?;

        tx.execute(
            "UPDATE library_state
             SET jellyfin_id = NULL, media_source = NULL, media_url = NULL,
                 watched = 0, play_count = 0,
                 jellyfin_favorite = 0, jellyfin_tags_json = '[]', synced_at = ?1
             WHERE jellyfin_id IS NOT NULL
               AND COALESCE(media_source, 'jellyfin') = ?2",
            params![now, source],
        )
        .with_context(|| format!("failed to reset stale {source} rows"))?;

        let mut synced_count = 0usize;
        let mut skipped_without_imdb = 0usize;

        {
            let mut lookup_imdb_by_tmdb = tx.prepare_cached(
                "SELECT imdb_id FROM movies WHERE tmdb_id = ?1
                 UNION
                 SELECT imdb_id FROM library_state WHERE tmdb_id = ?1
                 LIMIT 1",
            )?;

            let mut upsert = tx
                .prepare_cached(
                    "INSERT INTO library_state (
                        imdb_id, tmdb_id, jellyfin_id, media_source, media_url,
                        watched, play_count, jellyfin_favorite, jellyfin_tags_json, synced_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                    ON CONFLICT(imdb_id) DO UPDATE SET
                        tmdb_id = COALESCE(excluded.tmdb_id, library_state.tmdb_id),
                        jellyfin_id = excluded.jellyfin_id,
                        media_source = excluded.media_source,
                        media_url = excluded.media_url,
                        watched = CASE
                            WHEN library_state.media_source IS NOT NULL
                                 AND library_state.media_source != excluded.media_source
                            THEN MAX(library_state.watched, excluded.watched)
                            ELSE excluded.watched
                        END,
                        play_count = CASE
                            WHEN library_state.media_source IS NOT NULL
                                 AND library_state.media_source != excluded.media_source
                            THEN MAX(library_state.play_count, excluded.play_count)
                            ELSE excluded.play_count
                        END,
                        jellyfin_favorite = CASE
                            WHEN library_state.media_source IS NOT NULL
                                 AND library_state.media_source != excluded.media_source
                            THEN MAX(library_state.jellyfin_favorite, excluded.jellyfin_favorite)
                            ELSE excluded.jellyfin_favorite
                        END,
                        jellyfin_tags_json = CASE
                            WHEN excluded.jellyfin_tags_json != '[]' THEN excluded.jellyfin_tags_json
                            ELSE library_state.jellyfin_tags_json
                        END,
                        synced_at = excluded.synced_at",
                )
                .with_context(|| format!("failed to prepare library_state {source} upsert"))?;

            for item in items {
                let mut imdb_id = item.imdb_id.as_deref().and_then(parse_valid_imdb_id);

                if imdb_id.is_none()
                    && let Some(tmdb_id) = item.tmdb_id.filter(|&id| id > 0)
                {
                    imdb_id = lookup_imdb_by_tmdb
                        .query_row(params![tmdb_id], |r| r.get::<_, String>(0))
                        .optional()?;
                }

                let Some(imdb_id) = imdb_id else {
                    skipped_without_imdb += 1;
                    continue;
                };

                let tags_json =
                    serde_json::to_string(&item.tags).unwrap_or_else(|_| "[]".to_string());

                upsert.execute(params![
                    imdb_id,
                    item.tmdb_id.filter(|&id| id > 0),
                    item.item_id,
                    source,
                    item.media_url,
                    i64::from(item.watched),
                    item.play_count.max(0),
                    i64::from(item.favorite),
                    tags_json,
                    now,
                ])?;

                synced_count += 1;
            }
        }

        tx.execute(
            "DELETE FROM library_state WHERE in_arr = 0 AND jellyfin_id IS NULL",
            [],
        )?;

        tx.commit()
            .with_context(|| format!("failed to commit {source} sync tx"))?;
        drop(conn);
        self.bump_library();
        Ok(LibrarySyncSummary {
            synced_count,
            skipped_without_imdb,
        })
    }

    /// Batch-updates cached `monitored` flags in a single WAL transaction + single cache bump.
    pub fn batch_update_library_monitored(
        &self,
        imdb_ids: &[String],
        monitored: bool,
    ) -> Result<()> {
        if imdb_ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn()?;
        let now = Timestamp::now().to_string();
        let tx = conn
            .transaction()
            .context("failed to begin batch monitored tx")?;
        {
            let mut stmt = tx.prepare(
                "UPDATE library_state
                 SET monitored = ?2,
                     synced_at = ?3
                 WHERE imdb_id = ?1",
            )?;
            let flag = i64::from(monitored);
            for imdb_id in imdb_ids {
                stmt.execute(params![imdb_id, flag, now])?;
            }
        }
        tx.commit().context("failed to commit batch monitored tx")?;
        drop(conn);
        self.bump_library();
        Ok(())
    }

    /// Batch-updates quality profiles and clears explicitly deleted files in a single WAL
    /// transaction + single cache invalidation bump.
    pub fn batch_update_library_profiles_and_removals(
        &self,
        updates: &[(String, String, Option<String>, bool)],
    ) -> Result<()> {
        if updates.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn()?;
        let now = Timestamp::now().to_string();
        let tx = conn
            .transaction()
            .context("failed to begin batch profile tx")?;
        {
            let mut prof_stmt = tx.prepare(
                "UPDATE library_state
                 SET quality_profile_id = ?2,
                     quality_profile_name = COALESCE(?3, quality_profile_name),
                     synced_at = ?4
                 WHERE imdb_id = ?1",
            )?;
            let mut rm_stmt = tx.prepare(
                "UPDATE library_state
                 SET has_file = 0,
                     resolution = NULL,
                     file_edition = NULL,
                     file_runtime_min = NULL,
                     relative_path = NULL,
                     size_on_disk_bytes = NULL,
                     quality_name = NULL,
                     quality_rank = 0,
                     hdr_format = NULL,
                     audio_format = NULL,
                     audio_languages_json = '[]',
                     subtitle_languages_json = '[]',
                     synced_at = ?2
                 WHERE imdb_id = ?1",
            )?;
            for (imdb_id, profile_id, profile_name, file_deleted) in updates {
                prof_stmt.execute(params![imdb_id, profile_id, profile_name.as_deref(), now])?;
                if *file_deleted {
                    rm_stmt.execute(params![imdb_id, now])?;
                }
            }
        }
        tx.commit().context("failed to commit batch profile tx")?;
        drop(conn);
        self.bump_library();
        Ok(())
    }

    /// Returns the most recent silent quality / resolution / edition replacement events.
    pub fn list_recent_library_events(&self, limit: usize) -> Result<Vec<LibraryEventRow>> {
        let conn = self.conn()?;
        let capped = limit.clamp(1, 100) as i64;
        let mut stmt = conn.prepare(
            "SELECT e.id, e.imdb_id, COALESCE(m.title, e.imdb_id), m.year, m.poster_path,
                    e.event_type, e.old_value, e.new_value, e.detected_at
             FROM library_events e
             LEFT JOIN movies m ON m.imdb_id = e.imdb_id
             ORDER BY e.detected_at DESC, e.id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![capped], |r| {
            Ok(LibraryEventRow {
                id: r.get(0)?,
                imdb_id: r.get(1)?,
                title: r.get(2)?,
                year: r.get(3)?,
                poster_path: r.get(4)?,
                event_type: r.get(5)?,
                old_value: r.get(6)?,
                new_value: r.get(7)?,
                detected_at: r.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }
}

/// Strictly validates and normalizes an IMDb title ID to `tt[0-9]{6,10}`.
/// Rejects path traversal, query parameters, fragments, and non-digit suffixes.
pub fn parse_valid_imdb_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let digits = lower.strip_prefix("tt").unwrap_or(&lower);
    if (6..=10).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) {
        Some(format!("tt{digits}"))
    } else {
        None
    }
}

pub fn normalize_imdb_id(raw: &str) -> String {
    parse_valid_imdb_id(raw).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::movies::ImdbMovieInput;
    use crate::engine::scoring::ScoringConfig;

    #[test]
    fn parse_valid_imdb_id_rejects_injection_and_accepts_valid_ids() {
        assert_eq!(parse_valid_imdb_id("tt0133093"), Some("tt0133093".into()));
        assert_eq!(parse_valid_imdb_id("0133093"), Some("tt0133093".into()));
        assert_eq!(
            parse_valid_imdb_id("  tt17009710  "),
            Some("tt17009710".into())
        );
        assert_eq!(parse_valid_imdb_id("../movie/550"), None);
        assert_eq!(parse_valid_imdb_id("tt0133093&s=matrix"), None);
        assert_eq!(parse_valid_imdb_id("tt0133093#frag"), None);
        assert_eq!(parse_valid_imdb_id("javascript:alert(1)"), None);
        assert_eq!(parse_valid_imdb_id("tt12"), None);
        assert_eq!(parse_valid_imdb_id(""), None);
    }

    #[test]
    fn arr_and_jellyfin_syncs_isolate_columns_and_prune_stale_orphans() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();
        db.bulk_upsert_imdb_movies(
            &[ImdbMovieInput {
                imdb_id: "tt0133093".into(),
                title: "The Matrix".into(),
                original_title: None,
                year: Some(1999),
                runtime_min: Some(136),
                genres: vec!["Sci-Fi".into()],
                imdb_rating: 8.7,
                imdb_votes: 2_100_000,
            }],
            &scoring,
        )
        .unwrap();

        db.sync_arr_library(
            "radarr",
            &[ArrLibraryItem {
                imdb_id: Some("tt0133093".into()),
                tmdb_id: Some(603),
                arr_id: "1".into(),
                monitored: true,
                has_file: true,
                is_downloading: false,
                resolution: Some("2160p".into()),
                quality_profile_id: Some("4".into()),
                quality_profile_name: Some("Ultra-HD".into()),
                file_edition: Some("Theatrical".into()),
                relative_path: Some("The Matrix (1999) [2160p].mkv".into()),
                size_on_disk_bytes: None,
                ..Default::default()
            }],
        )
        .unwrap();

        db.sync_jellyfin_library(&[JellyfinMovieState {
            imdb_id: None, // Resolved lazily via tmdb_id
            tmdb_id: Some(603),
            jellyfin_id: "jf-matrix".into(),
            watched: true,
            play_count: 2,
            favorite: true,
            tags: vec!["Vibes".into()],
        }])
        .unwrap();

        // Removing from Radarr must clear arr columns while preserving Jellyfin watched/tags
        db.sync_arr_library("radarr", &[]).unwrap();
        let detail = db
            .get_movie_detail("tt0133093", &scoring, None)
            .unwrap()
            .unwrap();
        assert!(!detail.library.in_arr);
        assert!(detail.library.arr_source.is_none());
        assert!(detail.library.watched);
        assert_eq!(detail.library.jellyfin_tags, vec!["Vibes"]);

        // Removing from Jellyfin too must prune the orphan row completely
        db.sync_jellyfin_library(&[]).unwrap();
        let conn = db.conn().unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM library_state", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn silent_upgrade_watchdog_logs_quality_and_edition_replacements() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();
        db.bulk_upsert_imdb_movies(
            &[ImdbMovieInput {
                imdb_id: "tt0133093".into(),
                title: "The Matrix".into(),
                original_title: None,
                year: Some(1999),
                runtime_min: Some(136),
                genres: vec!["Sci-Fi".into()],
                imdb_rating: 8.7,
                imdb_votes: 2_100_000,
            }],
            &scoring,
        )
        .unwrap();

        // Initial sync: Remux-1080p Theatrical -> no events yet
        db.sync_arr_library(
            "radarr",
            &[ArrLibraryItem {
                imdb_id: Some("tt0133093".into()),
                arr_id: "1".into(),
                monitored: true,
                has_file: true,
                resolution: Some("1080p".into()),
                quality_name: Some("Remux-1080p".into()),
                quality_rank: 65,
                file_edition: Some("Theatrical".into()),
                ..Default::default()
            }],
        )
        .unwrap();
        assert!(db.list_recent_library_events(10).unwrap().is_empty());

        // Second sync: silent replacement to WEBDL-2160p Director's Cut -> logs 2 events!
        db.sync_arr_library(
            "radarr",
            &[ArrLibraryItem {
                imdb_id: Some("tt0133093".into()),
                arr_id: "1".into(),
                monitored: true,
                has_file: true,
                resolution: Some("2160p".into()),
                quality_name: Some("WEBDL-2160p".into()),
                quality_rank: 80,
                file_edition: Some("Director's Cut".into()),
                ..Default::default()
            }],
        )
        .unwrap();
        let events = db.list_recent_library_events(10).unwrap();
        assert_eq!(events.len(), 2);
        assert!(events.iter().any(|e| {
            e.event_type == "quality_changed"
                && e.old_value.as_deref() == Some("Remux-1080p")
                && e.new_value.as_deref() == Some("WEBDL-2160p")
        }));
        assert!(events.iter().any(|e| {
            e.event_type == "edition_changed"
                && e.old_value.as_deref() == Some("Theatrical")
                && e.new_value.as_deref() == Some("Director's Cut")
        }));
    }

    #[test]
    fn arr_sync_seeds_missing_catalog_movies_with_title_and_year() {
        let db = Database::open_in_memory().unwrap();
        // Seed one existing catalog movie to prove we never clobber IMDb data
        let scoring = crate::engine::scoring::ScoringConfig::default();
        db.bulk_upsert_imdb_movies(
            &[crate::db::movies::ImdbMovieInput {
                imdb_id: "tt0133093".into(),
                title: "The Matrix".into(),
                original_title: Some("The Matrix".into()),
                year: Some(1999),
                runtime_min: Some(136),
                genres: vec!["Sci-Fi".into()],
                imdb_rating: 8.7,
                imdb_votes: 2_100_000,
            }],
            &scoring,
        )
        .unwrap();

        db.sync_arr_library(
            "radarr",
            &[
                ArrLibraryItem {
                    imdb_id: Some("tt0133093".into()),
                    tmdb_id: Some(603),
                    title: Some("Wrong Title Should Not Overwrite".into()),
                    year: Some(2000),
                    arr_id: "1".into(),
                    monitored: true,
                    has_file: true,
                    ..Default::default()
                },
                ArrLibraryItem {
                    imdb_id: Some("tt8060356".into()),
                    tmdb_id: Some(999111),
                    title: Some("Insane Mother".into()),
                    year: Some(2024),
                    arr_id: "2".into(),
                    monitored: true,
                    has_file: false,
                    ..Default::default()
                },
            ],
        )
        .unwrap();

        let conn = db.conn().unwrap();
        let (existing_title, existing_tmdb): (String, Option<i64>) = conn
            .query_row(
                "SELECT title, tmdb_id FROM movies WHERE imdb_id = 'tt0133093'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(existing_title, "The Matrix");
        assert_eq!(existing_tmdb, Some(603));

        let (seeded_title, seeded_year, seeded_tmdb): (String, Option<i32>, Option<i64>) = conn
            .query_row(
                "SELECT title, year, tmdb_id FROM movies WHERE imdb_id = 'tt8060356'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(seeded_title, "Insane Mother");
        assert_eq!(seeded_year, Some(2024));
        assert_eq!(seeded_tmdb, Some(999111));

        // Verify FTS rowid matches movies.rowid invariant so subsequent TMDB refresh never drifts
        let (movie_rowid, fts_rowid): (i64, i64) = conn
            .query_row(
                "SELECT m.rowid, f.rowid
                 FROM movies m
                 JOIN movies_fts f ON f.imdb_id = m.imdb_id
                 WHERE m.imdb_id = 'tt8060356'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(movie_rowid, fts_rowid);
    }
}
