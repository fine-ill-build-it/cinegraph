// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Incomplete Franchise / Trilogy Radar surfacing partially-owned TMDB collections with missing entries.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use jiff::{Timestamp, tz::Offset};
use rustc_hash::FxHashMap;
use serde::Serialize;

use crate::api::{ApiError, AppState};
use crate::db::Database;
use crate::db::movies::LibraryInfo;
use crate::db::transfers::TransferSummary;

#[derive(Debug, Clone, Serialize)]
pub struct FranchiseMovieItem {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    pub composite_score: Option<f64>,
    pub imdb_rating: Option<f64>,
    pub owned: bool,
    pub watched: bool,
    pub library: LibraryInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<TransferSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IncompleteFranchise {
    pub collection_id: i64,
    pub name: String,
    pub poster_path: Option<String>,
    pub total_released: usize,
    pub owned_count: usize,
    pub missing_count: usize,
    pub watched_count: usize,
    pub completion_pct: f64,
    pub movies: Vec<FranchiseMovieItem>,
}

pub async fn list_incomplete_franchises(
    State(state): State<AppState>,
) -> Result<Json<Arc<Vec<IncompleteFranchise>>>, ApiError> {
    let db = state.db.clone();
    let jf_url = state.config().jellyfin.effective_public_url();
    let items =
        tokio::task::spawn_blocking(move || find_incomplete_franchises_arc(&db, jf_url.as_deref()))
            .await
            .map_err(|e| ApiError::internal(anyhow::anyhow!("franchises task failed: {e}")))??;
    Ok(Json(items))
}

#[cfg(test)]
pub fn find_incomplete_franchises(
    db: &Database,
    jellyfin_public_url: Option<&str>,
) -> anyhow::Result<Vec<IncompleteFranchise>> {
    Ok((*find_incomplete_franchises_arc(db, jellyfin_public_url)?).clone())
}

fn find_incomplete_franchises_arc(
    db: &Database,
    jellyfin_public_url: Option<&str>,
) -> anyhow::Result<Arc<Vec<IncompleteFranchise>>> {
    let current_year = i32::from(Offset::UTC.to_datetime(Timestamp::now()).year());
    let mut h = std::collections::hash_map::DefaultHasher::new();
    current_year.hash(&mut h);
    jellyfin_public_url.hash(&mut h);
    let fp = h.finish();
    if let Some(cached) = db
        .cache()
        .get_incomplete_franchises::<Vec<IncompleteFranchise>>(fp)
    {
        return Ok(cached);
    }
    let cache_key = db.cache().library_key(fp);
    let conn = db.conn()?;

    let mut stmt = conn.prepare(
        "SELECT
            m.tmdb_collection_id, m.tmdb_collection_name, m.tmdb_collection_poster,
            m.imdb_id, m.tmdb_id, m.title, m.year, m.poster_path,
            m.composite_score, m.imdb_rating,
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
         FROM movies m
         LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
         WHERE m.tmdb_collection_id IS NOT NULL
           AND m.tmdb_collection_name IS NOT NULL
           AND (m.year IS NULL OR m.year <= ?1)
           AND (l.imdb_id IS NULL OR COALESCE(l.has_file, 0) = 1 OR COALESCE(l.is_available, 1) = 1)
         ORDER BY m.tmdb_collection_id ASC, COALESCE(m.year, 9999) ASC, m.title ASC",
    )?;

    struct Group {
        name: String,
        poster: Option<String>,
        movies: Vec<FranchiseMovieItem>,
    }

    let mut groups: FxHashMap<i64, Group> = FxHashMap::default();
    let rows = stmt.query_map([current_year], |r| {
        let col_id: i64 = r.get(0)?;
        let col_name: String = r.get(1)?;
        let col_poster: Option<String> = r.get(2)?;
        let imdb_id: String = r.get(3)?;
        let tmdb_id: Option<i64> = r.get(4)?;
        let title: String = r.get(5)?;
        let year: Option<i32> = r.get(6)?;
        let poster_path: Option<String> = r.get(7)?;
        let composite_score: Option<f64> = r.get(8)?;
        let imdb_rating: Option<f64> = r.get(9)?;
        let library = LibraryInfo::from_row_at(r, 10, jellyfin_public_url)?;
        Ok((
            col_id,
            col_name,
            col_poster,
            imdb_id,
            tmdb_id,
            title,
            year,
            poster_path,
            composite_score,
            imdb_rating,
            library,
        ))
    })?;

    for row in rows {
        let (
            col_id,
            col_name,
            col_poster,
            imdb_id,
            tmdb_id,
            title,
            year,
            poster_path,
            composite_score,
            imdb_rating,
            library,
        ) = row?;

        let owned = library.has_file || library.in_arr || library.jellyfin_id.is_some();
        let watched = library.watched;

        let entry = groups.entry(col_id).or_insert_with(|| Group {
            name: col_name,
            poster: col_poster.clone(),
            movies: Vec::new(),
        });
        if entry.poster.is_none() && col_poster.is_some() {
            entry.poster = col_poster;
        }
        entry.movies.push(FranchiseMovieItem {
            imdb_id,
            tmdb_id,
            title,
            year,
            poster_path,
            composite_score,
            imdb_rating,
            owned,
            watched,
            library,
            transfer: None,
        });
    }

    drop(stmt);
    drop(conn);

    let mut incomplete = Vec::new();
    let mut all_imdb_ids = Vec::new();

    for (col_id, group) in groups {
        let total = group.movies.len();
        if total < 2 {
            continue;
        }
        let owned_count = group.movies.iter().filter(|m| m.owned).count();
        let missing_count = total.saturating_sub(owned_count);
        if owned_count == 0 || missing_count == 0 {
            continue;
        }
        let watched_count = group.movies.iter().filter(|m| m.watched).count();
        let completion_pct = ((owned_count as f64 / total as f64) * 1000.0).round() / 10.0;
        for m in &group.movies {
            all_imdb_ids.push(m.imdb_id.clone());
        }
        incomplete.push(IncompleteFranchise {
            collection_id: col_id,
            name: group.name,
            poster_path: group.poster,
            total_released: total,
            owned_count,
            missing_count,
            watched_count,
            completion_pct,
            movies: group.movies,
        });
    }

    if let Ok(transfers) = db.load_transfer_summaries(&all_imdb_ids) {
        for f in &mut incomplete {
            for m in &mut f.movies {
                m.transfer = transfers.get(&m.imdb_id).cloned();
            }
        }
    }

    incomplete.sort_by(|a, b| {
        b.completion_pct
            .total_cmp(&a.completion_pct)
            .then_with(|| a.missing_count.cmp(&b.missing_count))
            .then_with(|| b.owned_count.cmp(&a.owned_count))
            .then_with(|| a.name.cmp(&b.name))
    });

    let cached = db.cache().set_incomplete_franchises(cache_key, incomplete);
    Ok(cached)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::ArrLibraryItem;
    use crate::db::credits::TmdbEnrichmentInput;
    use crate::db::movies::ImdbMovieInput;
    use crate::engine::scoring::ScoringConfig;

    #[test]
    fn incomplete_franchise_radar_surfaces_partial_collections_only() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();

        db.bulk_upsert_imdb_movies(
            &[
                ImdbMovieInput {
                    imdb_id: "tt0112471".into(),
                    title: "Before Sunrise".into(),
                    original_title: None,
                    year: Some(1995),
                    runtime_min: Some(101),
                    genres: vec!["Drama".into(), "Romance".into()],
                    imdb_rating: 8.1,
                    imdb_votes: 340_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0381681".into(),
                    title: "Before Sunset".into(),
                    original_title: None,
                    year: Some(2004),
                    runtime_min: Some(80),
                    genres: vec!["Drama".into(), "Romance".into()],
                    imdb_rating: 8.1,
                    imdb_votes: 290_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt2209418".into(),
                    title: "Before Midnight".into(),
                    original_title: None,
                    year: Some(2013),
                    runtime_min: Some(109),
                    genres: vec!["Drama".into(), "Romance".into()],
                    imdb_rating: 7.9,
                    imdb_votes: 180_000,
                },
            ],
            &scoring,
        )
        .unwrap();

        for (imdb, tmdb, title, year) in [
            ("tt0112471", 76, "Before Sunrise", 1995),
            ("tt0381681", 80, "Before Sunset", 2004),
            ("tt2209418", 132344, "Before Midnight", 2013),
        ] {
            db.save_tmdb_enrichment(
                &TmdbEnrichmentInput {
                    imdb_id: imdb.into(),
                    tmdb_id: tmdb,
                    title: Some(title.into()),
                    original_title: None,
                    year: Some(year),
                    runtime_min: Some(100),
                    genres: vec!["Drama".into()],
                    countries: vec!["US".into()],
                    original_lang: Some("en".into()),
                    poster_path: None,
                    backdrop_path: None,
                    overview: None,
                    tagline: None,
                    tmdb_collection_id: Some(123800),
                    tmdb_collection_name: Some("Before Collection".into()),
                    tmdb_collection_poster: Some("/before.jpg".into()),
                    tmdb_rating: Some(8.0),
                    tmdb_votes: Some(3000),
                    credits: vec![],
                    keywords: vec![],
                    recommended_tmdb_ids: vec![],
                },
                &scoring,
            )
            .unwrap();
        }

        // Own 2 of 3 -> should surface with missing_count == 1
        db.sync_arr_library(
            "radarr",
            &[
                ArrLibraryItem {
                    imdb_id: Some("tt0112471".into()),
                    tmdb_id: Some(76),
                    arr_id: "1".into(),
                    monitored: true,
                    has_file: true,
                    is_downloading: false,
                    resolution: Some("1080p".into()),
                    quality_profile_id: None,
                    quality_profile_name: None,
                    file_edition: None,
                    relative_path: None,
                    size_on_disk_bytes: None,
                    ..Default::default()
                },
                ArrLibraryItem {
                    imdb_id: Some("tt0381681".into()),
                    tmdb_id: Some(80),
                    arr_id: "2".into(),
                    monitored: true,
                    has_file: true,
                    is_downloading: false,
                    resolution: Some("1080p".into()),
                    quality_profile_id: None,
                    quality_profile_name: None,
                    file_edition: None,
                    relative_path: None,
                    size_on_disk_bytes: None,
                    ..Default::default()
                },
            ],
        )
        .unwrap();

        let list = find_incomplete_franchises(&db, None).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Before Collection");
        assert_eq!(list[0].owned_count, 2);
        assert_eq!(list[0].missing_count, 1);
        assert_eq!(list[0].total_released, 3);
        let missing: Vec<&str> = list[0]
            .movies
            .iter()
            .filter(|m| !m.owned)
            .map(|m| m.imdb_id.as_str())
            .collect();
        assert_eq!(missing, vec!["tt2209418"]);
    }
}
