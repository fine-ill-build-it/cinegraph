// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Secret-free portable JSON backup and OWASP CWE-1236-hardened Letterboxd CSV export endpoints.

use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use jiff::Timestamp;
use serde::Serialize;

use crate::api::{ApiError, AppState};
use crate::db::Database;
use crate::db::collections_sync::JellyfinCollectionSyncRow;
use crate::db::movies::SavedViewRow;
use crate::db::transfers::{TransferGuideEntry, decode_transfer_entry};

#[derive(Debug, Serialize)]
pub struct ExportUserRating {
    pub imdb_id: String,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub score_0_100: Option<f64>,
    pub skipped: bool,
    pub source: String,
    pub rated_at: String,
}

#[derive(Debug, Serialize)]
pub struct ExportCriticPreference {
    pub critic_id: String,
    pub muted: bool,
}

#[derive(Debug, Serialize)]
pub struct ExportGenomeOverride {
    pub feature_key: String,
    pub feature_type: String,
    pub label: String,
    pub multiplier: f64,
    pub muted: bool,
    pub updated_at: String,
}

/// Strictly secret-free portable user-state backup (zero API keys, tokens, or URLs with credentials).
#[derive(Debug, Serialize)]
pub struct PortableBackupPayload {
    pub schema_version: u32,
    pub exported_at: String,
    pub user_ratings: Vec<ExportUserRating>,
    pub critic_preferences: Vec<ExportCriticPreference>,
    pub genome_overrides: Vec<ExportGenomeOverride>,
    pub saved_views: Vec<SavedViewRow>,
    pub jellyfin_collection_syncs: Vec<JellyfinCollectionSyncRow>,
    pub custom_transfer_overrides: Vec<TransferGuideEntry>,
}

pub async fn export_backup_json(State(state): State<AppState>) -> Result<Response, ApiError> {
    let db = state.db.clone();
    let payload = tokio::task::spawn_blocking(move || build_portable_backup(&db))
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("backup export task failed: {e}")))??;

    let body = serde_json::to_string_pretty(&payload)
        .map_err(|e| ApiError::internal(anyhow::anyhow!("backup json serialize failed: {e}")))?;

    let mut resp = body.into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"cinegraph-backup.json\""),
    );
    Ok(resp)
}

pub async fn export_letterboxd_csv(State(state): State<AppState>) -> Result<Response, ApiError> {
    let db = state.db.clone();
    let csv_body = tokio::task::spawn_blocking(move || build_letterboxd_csv(&db))
        .await
        .map_err(|e| ApiError::internal(anyhow::anyhow!("letterboxd csv task failed: {e}")))??;

    let mut resp = csv_body.into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"cinegraph-letterboxd.csv\""),
    );
    Ok(resp)
}

pub fn build_portable_backup(db: &Database) -> anyhow::Result<PortableBackupPayload> {
    let conn = db.conn()?;

    let mut ratings_stmt = conn.prepare(
        "SELECT ur.imdb_id, m.title, m.year, ur.score_0_100, ur.skipped, ur.source, ur.rated_at
         FROM user_ratings ur
         LEFT JOIN movies m ON m.imdb_id = ur.imdb_id
         ORDER BY ur.rated_at DESC, ur.imdb_id ASC",
    )?;
    let user_ratings: Vec<ExportUserRating> = ratings_stmt
        .query_map([], |r| {
            Ok(ExportUserRating {
                imdb_id: r.get(0)?,
                title: r.get(1)?,
                year: r.get(2)?,
                score_0_100: r.get(3)?,
                skipped: r.get::<_, i64>(4)? != 0,
                source: r.get(5)?,
                rated_at: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut ov_stmt = conn.prepare(
        "SELECT feature_key, feature_type, label, multiplier, muted, updated_at
         FROM genome_overrides
         ORDER BY feature_key ASC",
    )?;
    let genome_overrides: Vec<ExportGenomeOverride> = ov_stmt
        .query_map([], |r| {
            Ok(ExportGenomeOverride {
                feature_key: r.get(0)?,
                feature_type: r.get(1)?,
                label: r.get(2)?,
                multiplier: r.get(3)?,
                muted: r.get::<_, i64>(4)? != 0,
                updated_at: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut tg_stmt = conn.prepare(
        "SELECT imdb_id, title, year, video_tier, hdr_verdict, audio_verdict,
                recommended_edition, avoid_editions_json, edition_note,
                aspect_ratio_verdict, aspect_note, three_d_verdict,
                transfer_note, sources_json
         FROM transfer_guides
         WHERE source_origin != 'bundled'
         ORDER BY imdb_id ASC",
    )?;
    let custom_transfer_overrides: Vec<TransferGuideEntry> = tg_stmt
        .query_map([], decode_transfer_entry)?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    drop(ratings_stmt);
    drop(ov_stmt);
    drop(tg_stmt);
    drop(conn);

    let mut muted_ids: Vec<String> = db.get_muted_critics()?.into_iter().collect();
    muted_ids.sort();
    let critic_preferences: Vec<ExportCriticPreference> = muted_ids
        .into_iter()
        .map(|critic_id| ExportCriticPreference {
            critic_id,
            muted: true,
        })
        .collect();

    let saved_views = db.list_saved_views()?;
    let jellyfin_collection_syncs = db.list_jellyfin_collection_syncs()?;

    Ok(PortableBackupPayload {
        schema_version: 1,
        exported_at: Timestamp::now().to_string(),
        user_ratings,
        critic_preferences,
        genome_overrides,
        saved_views,
        jellyfin_collection_syncs,
        custom_transfer_overrides,
    })
}

/// Builds a Letterboxd-compatible CSV (`imdbID,Title,Year,Rating,WatchedDate`) over all
/// rated (non-skipped) and Jellyfin/Plex/Emby watched films.
pub fn build_letterboxd_csv(db: &Database) -> anyhow::Result<String> {
    let conn = db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT
            m.imdb_id,
            m.title,
            m.year,
            ur.score_0_100,
            ur.rated_at,
            COALESCE(l.watched, 0),
            l.synced_at
         FROM movies m
         LEFT JOIN user_ratings ur ON ur.imdb_id = m.imdb_id AND ur.skipped = 0
         LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
         WHERE (ur.imdb_id IS NOT NULL AND ur.score_0_100 IS NOT NULL)
            OR COALESCE(l.watched, 0) = 1
         ORDER BY COALESCE(ur.rated_at, l.synced_at, '') DESC, m.title ASC",
    )?;

    let mut out = String::from("imdbID,Title,Year,Rating,WatchedDate\n");
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<i32>>(2)?,
            r.get::<_, Option<f64>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, i64>(5)? != 0,
            r.get::<_, Option<String>>(6)?,
        ))
    })?;

    for row in rows {
        let (imdb_id, title, year, score_opt, rated_at, _watched, synced_at) = row?;
        let year_str = year.map(|y| y.to_string()).unwrap_or_default();
        // Letterboxd expects 0.5..=5.0 in 0.5 increments
        let rating_str = score_opt
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|s| {
                let half_stars = ((s.clamp(0.0, 100.0) / 100.0) * 10.0)
                    .round()
                    .clamp(1.0, 10.0);
                let stars = half_stars / 2.0;
                if (stars - stars.round()).abs() < 1e-6 {
                    format!("{:.0}", stars)
                } else {
                    format!("{:.1}", stars)
                }
            })
            .unwrap_or_default();

        let watched_date = rated_at
            .or(synced_at)
            .and_then(|ts| ts.get(..10).map(String::from))
            .unwrap_or_default();

        out.push_str(&format!(
            "{},{},{},{},{}\n",
            csv_escape(&imdb_id),
            csv_escape(&title),
            year_str,
            rating_str,
            csv_escape(&watched_date)
        ));
    }

    Ok(out)
}

/// Escapes a CSV cell and neutralizes OWASP CWE-1236 spreadsheet formula prefixes.
pub fn csv_escape(raw: &str) -> String {
    // Prevent CSV / spreadsheet formula injection (OWASP CWE-1236), including leading tabs/CR/whitespace.
    let safe = if raw.starts_with(['=', '+', '-', '@', '\t', '\r'])
        || raw.trim_start().starts_with(['=', '+', '-', '@'])
    {
        format!("'{raw}")
    } else {
        raw.to_string()
    };
    if safe.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::collections_sync::UpsertJellyfinCollectionSync;
    use crate::db::movies::ImdbMovieInput;
    use crate::engine::scoring::ScoringConfig;

    #[test]
    fn portable_backup_and_letterboxd_csv_export_cleanly_without_secrets() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();

        db.bulk_upsert_imdb_movies(
            &[ImdbMovieInput {
                imdb_id: "tt0133093".into(),
                title: "The Matrix, Reloaded?".into(),
                original_title: None,
                year: Some(1999),
                runtime_min: Some(136),
                genres: vec!["Sci-Fi".into()],
                imdb_rating: 8.7,
                imdb_votes: 2_000_000,
            }],
            &scoring,
        )
        .unwrap();

        db.save_user_rating("tt0133093", 90.0, "quiz").unwrap();
        db.upsert_jellyfin_collection_sync(&UpsertJellyfinCollectionSync {
            source_kind: "canon".into(),
            source_key: "afi-100".into(),
            collection_name: "AFI Top 100".into(),
            jellyfin_collection_id: None,
            sync_mode: "two_way".into(),
            enabled: true,
            auto_sync: true,
        })
        .unwrap();

        let backup = build_portable_backup(&db).unwrap();
        assert_eq!(backup.schema_version, 1);
        assert_eq!(backup.user_ratings.len(), 1);
        assert_eq!(backup.jellyfin_collection_syncs.len(), 1);
        let json = serde_json::to_string(&backup).unwrap();
        assert!(!json.contains("api_key"));
        assert!(!json.contains("token"));

        let csv = build_letterboxd_csv(&db).unwrap();
        assert!(csv.starts_with("imdbID,Title,Year,Rating,WatchedDate\n"));
        assert!(csv.contains("tt0133093,\"The Matrix, Reloaded?\",1999,4.5,"));

        // CWE-1236: leading formula chars, tabs, CR, and whitespace+formula must all be neutralized
        assert!(csv_escape("=CMD()").starts_with('\''));
        assert!(csv_escape("\t=1+1").starts_with('\''));
        assert!(csv_escape("\r+1").starts_with("\"'"));
        assert!(csv_escape(" =HYPERLINK(\"http://x\")").starts_with("\"' =HYPERLINK"));
    }
}
