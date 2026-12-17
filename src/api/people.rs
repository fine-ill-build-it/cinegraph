// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Person & filmography API returning role breakdowns, ownership/watch stats, and scored catalog credits.

use std::collections::{BTreeMap, HashMap};

use axum::Json;
use axum::extract::{Path, State};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use crate::api::{ApiError, AppState};
use crate::db::Database;
use crate::db::movies::LibraryInfo;
use crate::db::transfers::TransferSummary;

#[derive(Debug, Clone, Serialize)]
pub struct PersonFilmographyItem {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub runtime_min: Option<i32>,
    pub genres: Vec<String>,
    pub poster_path: Option<String>,
    pub imdb_rating: Option<f64>,
    pub composite_score: Option<f64>,
    pub roles: Vec<String>,
    pub library: LibraryInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<TransferSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PersonDetailResponse {
    pub tmdb_person_id: i64,
    pub name: String,
    pub profile_path: Option<String>,
    pub roles_summary: BTreeMap<String, usize>,
    pub total_films: usize,
    pub owned_count: usize,
    pub watched_count: usize,
    pub owned_pct: f64,
    pub watched_pct: f64,
    pub average_composite_score: Option<f64>,
    pub filmography: Vec<PersonFilmographyItem>,
}

pub async fn get_person_detail(
    State(state): State<AppState>,
    Path(tmdb_person_id): Path<i64>,
) -> Result<Json<PersonDetailResponse>, ApiError> {
    if tmdb_person_id <= 0 {
        return Err(ApiError::bad_request("tmdb_person_id must be positive"));
    }
    let db = state.db.clone();
    let jf_url = state.config().jellyfin.effective_public_url();

    let found = tokio::task::spawn_blocking(move || {
        load_person_detail(&db, tmdb_person_id, jf_url.as_deref())
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("person detail task failed: {e}")))??;

    found
        .map(Json)
        .ok_or_else(|| ApiError::not_found("Person not found in local catalog"))
}

pub fn load_person_detail(
    db: &Database,
    tmdb_person_id: i64,
    jellyfin_public_url: Option<&str>,
) -> anyhow::Result<Option<PersonDetailResponse>> {
    let conn = db.conn()?;
    let person_row: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT name, profile_path FROM people WHERE tmdb_person_id = ?1",
            params![tmdb_person_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;

    let Some((name, profile_path)) = person_row else {
        return Ok(None);
    };

    let mut stmt = conn.prepare(
        "SELECT
            m.imdb_id, m.tmdb_id, m.title, m.year, m.runtime_min,
            m.genres_json, m.poster_path, m.imdb_rating, m.composite_score,
            mc.role,
            COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
            COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
            l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
            COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
            l.media_source AS media_source, l.media_url AS media_url,
            l.quality_profile_id AS quality_profile_id,
            l.quality_profile_name AS quality_profile_name,
            l.file_edition AS file_edition,
            l.relative_path AS relative_path,
            l.size_on_disk_bytes AS size_on_disk_bytes
         FROM movie_credits mc
         JOIN movies m ON m.imdb_id = mc.imdb_id
         LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
         WHERE mc.tmdb_person_id = ?1
         ORDER BY COALESCE(m.composite_score, 0.0) DESC, COALESCE(m.imdb_votes, 0) DESC, m.title ASC",
    )?;

    let mut by_imdb: HashMap<String, usize> = HashMap::new();
    let mut filmography: Vec<PersonFilmographyItem> = Vec::new();
    let mut roles_summary: BTreeMap<String, usize> = BTreeMap::new();

    let rows = stmt.query_map(params![tmdb_person_id], |r| {
        let imdb_id: String = r.get(0)?;
        let tmdb_id: Option<i64> = r.get(1)?;
        let title: String = r.get(2)?;
        let year: Option<i32> = r.get(3)?;
        let runtime_min: Option<i32> = r.get(4)?;
        let genres_json: String = r.get(5)?;
        let poster_path: Option<String> = r.get(6)?;
        let imdb_rating: Option<f64> = r.get(7)?;
        let composite_score: Option<f64> = r.get(8)?;
        let role: String = r.get(9)?;
        let library = LibraryInfo::from_row_at(r, 10, jellyfin_public_url)?;
        Ok((
            imdb_id,
            tmdb_id,
            title,
            year,
            runtime_min,
            genres_json,
            poster_path,
            imdb_rating,
            composite_score,
            role,
            library,
        ))
    })?;

    for row in rows {
        let (
            imdb_id,
            tmdb_id,
            title,
            year,
            runtime_min,
            genres_json,
            poster_path,
            imdb_rating,
            composite_score,
            role,
            library,
        ) = row?;

        *roles_summary.entry(role.clone()).or_insert(0) += 1;

        if let Some(&idx) = by_imdb.get(&imdb_id) {
            if !filmography[idx].roles.contains(&role) {
                filmography[idx].roles.push(role);
            }
        } else {
            let idx = filmography.len();
            by_imdb.insert(imdb_id.clone(), idx);
            filmography.push(PersonFilmographyItem {
                imdb_id,
                tmdb_id,
                title,
                year,
                runtime_min,
                genres: serde_json::from_str(&genres_json).unwrap_or_default(),
                poster_path,
                imdb_rating,
                composite_score,
                roles: vec![role],
                library,
                transfer: None,
            });
        }
    }

    drop(stmt);
    drop(conn);

    let imdb_ids: Vec<String> = filmography.iter().map(|f| f.imdb_id.clone()).collect();
    if let Ok(transfers) = db.load_transfer_summaries(&imdb_ids) {
        for item in &mut filmography {
            item.transfer = transfers.get(&item.imdb_id).cloned();
        }
    }

    let total_films = filmography.len();
    let owned_count = filmography
        .iter()
        .filter(|f| f.library.has_file || f.library.in_arr || f.library.jellyfin_id.is_some())
        .count();
    let watched_count = filmography.iter().filter(|f| f.library.watched).count();
    let owned_pct = if total_films > 0 {
        ((owned_count as f64 / total_films as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    let watched_pct = if total_films > 0 {
        ((watched_count as f64 / total_films as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };

    let (score_sum, score_cnt) = filmography.iter().fold((0.0, 0usize), |(s, c), f| {
        if let Some(sc) = f.composite_score {
            (s + sc, c + 1)
        } else {
            (s, c)
        }
    });
    let average_composite_score =
        (score_cnt > 0).then(|| (score_sum / score_cnt as f64 * 10.0).round() / 10.0);

    Ok(Some(PersonDetailResponse {
        tmdb_person_id,
        name,
        profile_path,
        roles_summary,
        total_films,
        owned_count,
        watched_count,
        owned_pct,
        watched_pct,
        average_composite_score,
        filmography,
    }))
}
