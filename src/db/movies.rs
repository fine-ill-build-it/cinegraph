use std::cmp::Ordering;
use std::collections::BinaryHeap;

use anyhow::{Context, Result};
use jiff::Timestamp;
use rayon::prelude::*;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::config::is_valid_http_url;
use crate::db::Database;
use crate::engine::scoring::{
    MovieScores, ScoringConfig, ScoringWeights, compute_composite_score, serendipity_gem_score,
};

const MAX_BROWSE_OFFSET: usize = 100_000;
const MAX_FTS_TOKENS: usize = 16;
const MAX_FTS_INPUT_BYTES: usize = 256;
const IMDB_UPSERT_CHUNK_SIZE: usize = 10_000;

#[derive(Debug, Clone)]
pub struct ImdbMovieInput {
    pub imdb_id: String,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub runtime_min: Option<i32>,
    pub genres: Vec<String>,
    pub imdb_rating: f64,
    pub imdb_votes: i64,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SortBy {
    #[default]
    Composite,
    ImdbRating,
    ImdbVotes,
    YearDesc,
    YearAsc,
    Title,
}

#[derive(Debug, Clone, Default)]
pub struct BrowseFilter {
    pub search: Option<String>,
    pub genre: Option<String>,
    pub year_min: Option<i32>,
    pub year_max: Option<i32>,
    pub min_votes: Option<i64>,
    pub max_votes: Option<i64>,
    pub runtime_min: Option<i32>,
    pub runtime_max: Option<i32>,
    pub min_score: Option<f64>,
    pub min_metacritic: Option<i32>,
    pub min_critic_stddev: Option<f64>,
    pub min_audience_score: Option<f64>,
    pub min_audience_minus_critic: Option<f64>,
    pub max_polarization: bool,
    pub not_in_library: bool,
    pub in_library: bool,
    pub missing_not_downloading: bool,
    pub downloading: bool,
    pub unwatched: bool,
    pub watched: bool,
    pub has_file: Option<bool>,
    pub sort_by: SortBy,
    /// Serendipity / Anti-Popularity dial alpha in [0.0, 1.5] (0.0 = off)
    pub serendipity: f64,
    pub limit: usize,
    pub offset: usize,
    pub weights: ScoringWeights,
    pub imdb_prior_votes: f64,
    pub tmdb_prior_votes: f64,
    pub global_mean: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LibraryInfo {
    pub in_arr: bool,
    pub arr_source: Option<String>,
    pub arr_id: Option<String>,
    pub monitored: bool,
    pub has_file: bool,
    pub is_downloading: bool,
    /// True once available on Blu-ray/physical or digital/streaming (false for TBA/announced/in-cinemas only).
    pub is_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home_release_date: Option<String>,
    pub resolution: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality_profile_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality_profile_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_edition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_runtime_min: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_on_disk_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality_name: Option<String>,
    pub quality_rank: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hdr_format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_format: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_languages: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subtitle_languages: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_added: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arr_url: Option<String>,
    pub jellyfin_id: Option<String>,
    pub jellyfin_url: Option<String>,
    pub media_source: Option<String>,
    pub watched: bool,
    pub play_count: i64,
    pub jellyfin_favorite: bool,
    pub jellyfin_tags: Vec<String>,
}

impl LibraryInfo {
    /// Hydrates a `LibraryInfo` from 12 consecutive SQLite columns starting at `col`:
    /// `(in_arr, arr_source, arr_id, monitored, has_file, is_downloading, resolution,
    ///   jellyfin_id, watched, play_count, jellyfin_favorite, jellyfin_tags_json)`.
    pub fn from_row_at(
        row: &Row<'_>,
        col: usize,
        jellyfin_public_url: Option<&str>,
    ) -> rusqlite::Result<Self> {
        let jellyfin_id: Option<String> = row.get(col + 7)?;
        let raw_media_source: Option<String> = row.get("media_source").ok().flatten();
        let raw_media_url: Option<String> = row.get("media_url").ok().flatten();
        let media_source = if jellyfin_id.is_some() {
            raw_media_source.or_else(|| Some("jellyfin".to_string()))
        } else {
            None
        };
        let jellyfin_url = raw_media_url.filter(|u| is_valid_http_url(u)).or_else(|| {
            if media_source.as_deref() == Some("jellyfin") {
                jellyfin_id
                    .as_deref()
                    .and_then(|id| build_jellyfin_url(jellyfin_public_url, id))
            } else {
                None
            }
        });
        let tags_json: String = row.get(col + 11)?;
        let quality_profile_id: Option<String> = row.get("quality_profile_id").ok().flatten();
        let quality_profile_name: Option<String> = row.get("quality_profile_name").ok().flatten();
        let file_edition: Option<String> = row.get("file_edition").ok().flatten();
        let file_runtime_min: Option<i32> = row.get("file_runtime_min").ok().flatten();
        let relative_path: Option<String> = row.get("relative_path").ok().flatten();
        let size_on_disk_bytes: Option<i64> = row.get("size_on_disk_bytes").ok().flatten();
        let quality_name: Option<String> = row.get("quality_name").ok().flatten();
        let quality_rank: i32 = row.get("quality_rank").ok().unwrap_or(0);
        let hdr_format: Option<String> = row.get("hdr_format").ok().flatten();
        let audio_format: Option<String> = row.get("audio_format").ok().flatten();
        let audio_languages: Vec<String> = row
            .get::<_, Option<String>>("audio_languages_json")
            .ok()
            .flatten()
            .map(|raw| parse_json_string_vec(&raw))
            .unwrap_or_default();
        let subtitle_languages: Vec<String> = row
            .get::<_, Option<String>>("subtitle_languages_json")
            .ok()
            .flatten()
            .map(|raw| parse_json_string_vec(&raw))
            .unwrap_or_default();
        let date_added: Option<String> = row.get("date_added").ok().flatten();
        let is_available: bool = row
            .get::<_, Option<i64>>("is_available")
            .ok()
            .flatten()
            .map(|v| v != 0)
            .unwrap_or(true);
        let release_status: Option<String> = row.get("release_status").ok().flatten();
        let home_release_date: Option<String> = row.get("home_release_date").ok().flatten();
        Ok(Self {
            in_arr: row.get::<_, i64>(col)? != 0,
            arr_source: row.get(col + 1)?,
            arr_id: row.get(col + 2)?,
            monitored: row.get::<_, i64>(col + 3)? != 0,
            has_file: row.get::<_, i64>(col + 4)? != 0,
            is_downloading: row.get::<_, i64>(col + 5)? != 0,
            is_available,
            release_status,
            home_release_date,
            resolution: row.get(col + 6)?,
            quality_profile_id,
            quality_profile_name,
            file_edition,
            file_runtime_min,
            relative_path,
            size_on_disk_bytes,
            quality_name,
            quality_rank,
            hdr_format,
            audio_format,
            audio_languages,
            subtitle_languages,
            date_added,
            arr_url: None,
            jellyfin_id,
            jellyfin_url,
            media_source,
            watched: row.get::<_, i64>(col + 8)? != 0,
            play_count: row.get(col + 9)?,
            jellyfin_favorite: row.get::<_, i64>(col + 10)? != 0,
            jellyfin_tags: parse_json_string_vec(&tags_json),
        })
    }
}

/// Fast-path JSON string array parser skipping `serde_json` entirely for empty `"[]"` blobs.
#[inline]
pub(crate) fn parse_json_string_vec(raw: &str) -> Vec<String> {
    if raw.is_empty() || raw == "[]" {
        return Vec::new();
    }
    serde_json::from_str(raw).unwrap_or_default()
}

/// Constructs a validated http/https Jellyfin deep-link URL with percent-encoded item ID.
pub fn build_jellyfin_url(base_opt: Option<&str>, item_id: &str) -> Option<String> {
    let base = base_opt?.trim().trim_end_matches('/');
    if !is_valid_http_url(base) || item_id.trim().is_empty() {
        return None;
    }
    let encoded_id: String = item_id
        .trim()
        .bytes()
        .flat_map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                vec![b as char]
            } else {
                format!("%{b:02X}").chars().collect()
            }
        })
        .collect();
    Some(format!("{base}/web/index.html#!/details?id={encoded_id}"))
}

#[derive(Debug, Clone, Serialize)]
pub struct MovieBrowseItem {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub runtime_min: Option<i32>,
    pub genres: Vec<String>,
    pub poster_path: Option<String>,
    pub overview: Option<String>,
    pub tagline: Option<String>,
    pub certification: Option<String>,
    pub awards: Option<String>,
    pub box_office: Option<String>,
    pub imdb_rating: Option<f64>,
    pub imdb_votes: Option<i64>,
    pub tmdb_rating: Option<f64>,
    pub tmdb_votes: Option<i64>,
    pub rt_critic: Option<i32>,
    pub rt_audience: Option<i32>,
    pub metacritic: Option<i32>,
    pub composite_score: Option<f64>,
    pub gem_score: Option<f64>,
    pub source_count: u8,
    pub library: LibraryInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<crate::db::transfers::TransferSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BrowseResponse {
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub effective_weights: ScoringWeights,
    pub items: Vec<MovieBrowseItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DbStats {
    pub total_movies: i64,
    pub in_arr: i64,
    pub has_file: i64,
    pub missing_not_downloading: i64,
    pub downloading: i64,
    pub in_jellyfin: i64,
    pub watched: i64,
    pub last_imdb_sync: Option<String>,
    pub last_library_sync: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedViewRow {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub filter: serde_json::Value,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BuiltInSmartView {
    pub slug: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub filter: serde_json::Value,
}

pub fn built_in_smart_views() -> Vec<BuiltInSmartView> {
    use serde_json::json;
    vec![
        BuiltInSmartView {
            slug: "hidden-gems",
            name: "Hidden Gems",
            description: "1.5k-45k votes, score >=74, Serendipity alpha=0.55 - breaks Top-250 popularity gravity",
            filter: json!({ "min_votes": 1500, "max_votes": 45000, "min_score": 74, "serendipity": 0.55 }),
        },
        BuiltInSmartView {
            slug: "70s-cinema",
            name: "70s Cinema",
            description: "1970-1979 feature films, >=3k votes, score >=72",
            filter: json!({ "year_min": 1970, "year_max": 1979, "min_votes": 3000, "min_score": 72 }),
        },
        BuiltInSmartView {
            slug: "80s-cinema",
            name: "80s Cinema",
            description: "1980-1989 feature films, >=3k votes, score >=72",
            filter: json!({ "year_min": 1980, "year_max": 1989, "min_votes": 3000, "min_score": 72 }),
        },
        BuiltInSmartView {
            slug: "90s-cinema",
            name: "90s Cinema",
            description: "1990-1999 feature films, >=3k votes, score >=72",
            filter: json!({ "year_min": 1990, "year_max": 1999, "min_votes": 3000, "min_score": 72 }),
        },
        BuiltInSmartView {
            slug: "audience-cult-classics",
            name: "Audience Cult Classics",
            description: "Critics slept on it: audience >=75 AND (audience - critic) >=20",
            filter: json!({ "min_audience_score": 75, "min_audience_minus_critic": 20 }),
        },
        BuiltInSmartView {
            slug: "critics-darlings",
            name: "Critics' Darlings",
            description: "Audiences missed it: Metacritic >=80 AND <=50k IMDb votes",
            filter: json!({ "min_metacritic": 80, "max_votes": 50000 }),
        },
        BuiltInSmartView {
            slug: "maximum-polarization",
            name: "Maximum Polarization",
            description: "Critic stddev >=25 OR |critic - audience| >=25",
            filter: json!({ "max_polarization": true }),
        },
        BuiltInSmartView {
            slug: "short-and-sharp",
            name: "Short & Sharp",
            description: "75-100 min runtime AND score >=75 - weeknight gold",
            filter: json!({ "runtime_min": 75, "runtime_max": 100, "min_score": 75 }),
        },
        BuiltInSmartView {
            slug: "unwatched-library-gems",
            name: "Unwatched Library Gems",
            description: "In library, unwatched, score >=74",
            filter: json!({ "in_library": true, "unwatched": true, "min_score": 74 }),
        },
        BuiltInSmartView {
            slug: "truly-missing",
            name: "Truly Missing",
            description: "In *arr library, missing file, and NOT downloading",
            filter: json!({ "missing_not_downloading": true }),
        },
    ]
}

/// Min-heap wrapper to retain only the top-K highest `(gem_score, composite_score, imdb_id ASC)` entries.
#[derive(Debug, Clone)]
struct TopGemEntry {
    gem_score: f64,
    composite_score: f64,
    imdb_id: String,
}

impl PartialEq for TopGemEntry {
    fn eq(&self, other: &Self) -> bool {
        self.gem_score.to_bits() == other.gem_score.to_bits()
            && self.composite_score.to_bits() == other.composite_score.to_bits()
            && self.imdb_id == other.imdb_id
    }
}

impl Eq for TopGemEntry {}

impl PartialOrd for TopGemEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TopGemEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reversed ordering so BinaryHeap pops the WORST item when exceeding K
        other
            .gem_score
            .total_cmp(&self.gem_score)
            .then_with(|| other.composite_score.total_cmp(&self.composite_score))
            .then_with(|| self.imdb_id.cmp(&other.imdb_id))
    }
}

/// Canonical fingerprint of the scoring weights and Bayesian priors used to materialize
/// `movies.composite_score` so `browse_movies` only engages the indexed fast path when
/// SQLite's materialized column matches the requested scoring parameters bit-for-bit.
fn scoring_fingerprint(
    weights: &ScoringWeights,
    imdb_prior_votes: f64,
    tmdb_prior_votes: f64,
    global_mean: f64,
) -> String {
    format!(
        "{:.6}:{:.6}:{:.6}:{:.6}:{:.6}|{:.3}:{:.3}:{:.3}",
        weights.imdb,
        weights.tmdb,
        weights.metacritic,
        weights.rt_critic,
        weights.rt_audience,
        imdb_prior_votes,
        tmdb_prior_votes,
        global_mean
    )
}

impl Database {
    /// Bulk upserts IMDb feature films in bounded 10k-row chunks, recomputes stored default
    /// `composite_score` across all upserted rows (including TMDB/OMDb-enriched movies),
    /// and rebuilds `movies_fts` keyed by `movies.rowid`.
    pub fn bulk_upsert_imdb_movies(
        &self,
        movies: &[ImdbMovieInput],
        scoring: &ScoringConfig,
    ) -> Result<usize> {
        let mut conn = self.conn()?;
        let now = Timestamp::now().to_string();
        let default_weights = scoring.default_weights();
        let (recompute_expr, recompute_params) = build_dynamic_score_sql(
            &default_weights,
            scoring.imdb_prior_votes,
            scoring.tmdb_prior_votes,
            scoring.global_mean,
        );

        struct CatalogBumpGuard<'a> {
            db: &'a Database,
            dirty: bool,
        }
        impl Drop for CatalogBumpGuard<'_> {
            fn drop(&mut self) {
                if self.dirty {
                    self.db.bump_catalog();
                }
            }
        }
        let mut bump_guard = CatalogBumpGuard {
            db: self,
            dirty: false,
        };

        for chunk in movies.chunks(IMDB_UPSERT_CHUNK_SIZE) {
            // Compute JSON serialization and Bayesian composite scores across CPU cores before locking SQLite
            let prepared: Vec<(&ImdbMovieInput, String, f64, i64, Option<f64>)> = chunk
                .par_iter()
                .map(|m| {
                    let genres_json =
                        serde_json::to_string(&m.genres).unwrap_or_else(|_| "[]".to_string());
                    let rating = m.imdb_rating.clamp(0.0, 10.0);
                    let votes = m.imdb_votes.max(0);
                    let score = compute_composite_score(
                        &MovieScores {
                            imdb_rating: Some(rating),
                            imdb_votes: Some(votes),
                            ..Default::default()
                        },
                        &default_weights,
                        scoring.imdb_prior_votes,
                        scoring.tmdb_prior_votes,
                        scoring.global_mean,
                    )
                    .map(|b| b.composite);
                    (m, genres_json, rating, votes, score)
                })
                .collect();

            let tx = conn
                .transaction()
                .context("failed to begin imdb upsert tx")?;
            {
                let mut stmt = tx
                    .prepare_cached(
                        "INSERT INTO movies (
                            imdb_id, title, original_title, year, runtime_min, genres_json,
                            imdb_rating, imdb_votes, composite_score, imdb_updated_at
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                        ON CONFLICT(imdb_id) DO UPDATE SET
                            title = excluded.title,
                            original_title = excluded.original_title,
                            year = excluded.year,
                            runtime_min = excluded.runtime_min,
                            genres_json = excluded.genres_json,
                            imdb_rating = excluded.imdb_rating,
                            imdb_votes = excluded.imdb_votes,
                            imdb_updated_at = excluded.imdb_updated_at,
                            composite_score = excluded.composite_score",
                    )
                    .context("failed to prepare movie upsert")?;

                for (m, genres_json, rating, votes, score) in prepared {
                    stmt.execute(rusqlite::params![
                        m.imdb_id,
                        m.title,
                        m.original_title,
                        m.year,
                        m.runtime_min,
                        genres_json,
                        rating,
                        votes,
                        score,
                        now,
                    ])
                    .with_context(|| format!("failed to upsert movie {}", m.imdb_id))?;
                }
            }
            tx.commit()
                .context("failed to commit imdb upsert chunk tx")?;
            bump_guard.dirty = true;
        }

        // Recompute composite_score for any enriched rows whose IMDb ratings updated,
        // and rebuild FTS5 keyed by movies.rowid.
        let tx = conn
            .transaction()
            .context("failed to begin post-imdb sync tx")?;
        let update_enriched_sql = format!(
            "UPDATE movies AS m
             SET composite_score = ({recompute_expr})
             WHERE m.imdb_updated_at = ?
               AND (m.tmdb_rating IS NOT NULL
                 OR m.metacritic IS NOT NULL
                 OR m.rt_critic IS NOT NULL
                 OR m.rt_audience IS NOT NULL)"
        );
        let mut update_params = recompute_params;
        update_params.push(SqlValue::Text(now));
        tx.execute(&update_enriched_sql, params_from_iter(update_params.iter()))
            .context("failed to refresh composite_score for enriched movies")?;

        rebuild_fts_in_tx(&tx)?;
        let fp = scoring_fingerprint(
            &default_weights,
            scoring.imdb_prior_votes,
            scoring.tmdb_prior_votes,
            scoring.global_mean,
        );
        tx.execute(
            "INSERT INTO app_meta (key, value, updated_at)
             VALUES ('scoring_config_fingerprint', ?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![fp, Timestamp::now().to_string()],
        )
        .context("failed to persist scoring_config_fingerprint")?;
        tx.commit().context("failed to commit post-imdb sync tx")?;
        drop(conn);
        bump_guard.dirty = false;
        self.bump_catalog();
        self.optimize();
        Ok(movies.len())
    }

    pub fn browse_movies(
        &self,
        filter: &BrowseFilter,
        jellyfin_public_url: Option<&str>,
    ) -> Result<BrowseResponse> {
        let conn = self.conn()?;
        let limit = filter.limit.clamp(1, 250);
        let offset = filter.offset.min(MAX_BROWSE_OFFSET);

        let mut joins = String::from("LEFT JOIN library_state l ON l.imdb_id = m.imdb_id ");
        let mut where_clauses: Vec<String> = Vec::new();
        let mut filter_params: Vec<SqlValue> = Vec::new();

        if let Some(raw_search) = filter.search.as_deref()
            && let Some(fts_query) = sanitize_fts_query(raw_search)
        {
            // Join via movies primary key (imdb_id) so FTS remains intact even after SQLite VACUUM
            joins.push_str("INNER JOIN movies_fts fts ON fts.imdb_id = m.imdb_id ");
            where_clauses.push("movies_fts MATCH ?".to_string());
            filter_params.push(SqlValue::Text(fts_query));
        }

        if let Some(genre) = filter
            .genre
            .as_deref()
            .map(str::trim)
            .filter(|g| !g.is_empty())
        {
            where_clauses.push(
                "EXISTS (SELECT 1 FROM json_each(m.genres_json) WHERE lower(value) = lower(?))"
                    .to_string(),
            );
            filter_params.push(SqlValue::Text(genre.to_string()));
        }

        if let Some(ymin) = filter.year_min {
            where_clauses.push("m.year >= ?".to_string());
            filter_params.push(SqlValue::Integer(i64::from(ymin)));
        }

        if let Some(ymax) = filter.year_max {
            where_clauses.push("m.year <= ?".to_string());
            filter_params.push(SqlValue::Integer(i64::from(ymax)));
        }

        if let Some(min_votes) = filter.min_votes {
            where_clauses.push("COALESCE(m.imdb_votes, 0) >= ?".to_string());
            filter_params.push(SqlValue::Integer(min_votes));
        }

        if let Some(max_votes) = filter.max_votes {
            where_clauses.push("COALESCE(m.imdb_votes, 0) <= ?".to_string());
            filter_params.push(SqlValue::Integer(max_votes));
        }

        if let Some(rmin) = filter.runtime_min {
            where_clauses.push("m.runtime_min >= ?".to_string());
            filter_params.push(SqlValue::Integer(i64::from(rmin)));
        }

        if let Some(rmax) = filter.runtime_max {
            where_clauses.push("m.runtime_min <= ?".to_string());
            filter_params.push(SqlValue::Integer(i64::from(rmax)));
        }

        if let Some(min_mc) = filter.min_metacritic {
            where_clauses.push("m.metacritic >= ?".to_string());
            filter_params.push(SqlValue::Integer(i64::from(min_mc)));
        }

        if let Some(min_sd) = filter.min_critic_stddev.filter(|v| v.is_finite()) {
            where_clauses.push("COALESCE(m.critic_stddev, 0.0) >= ?".to_string());
            filter_params.push(SqlValue::Real(min_sd));
        }

        let audience_expr =
            "COALESCE(CAST(m.rt_audience AS REAL), 10.0 * m.imdb_rating, 10.0 * m.tmdb_rating)";
        let critic_expr = "CASE \
            WHEN m.metacritic IS NOT NULL AND m.rt_critic IS NOT NULL THEN (CAST(m.metacritic AS REAL) + CAST(m.rt_critic AS REAL)) / 2.0 \
            ELSE COALESCE(CAST(m.metacritic AS REAL), CAST(m.rt_critic AS REAL), m.critic_mean) \
            END";

        if let Some(min_aud) = filter.min_audience_score.filter(|v| v.is_finite()) {
            where_clauses.push(format!("({audience_expr}) >= ?"));
            filter_params.push(SqlValue::Real(min_aud));
        }

        if let Some(min_gap) = filter.min_audience_minus_critic.filter(|v| v.is_finite()) {
            where_clauses.push(format!(
                "(({audience_expr}) IS NOT NULL AND ({critic_expr}) IS NOT NULL AND (({audience_expr}) - ({critic_expr})) >= ?)"
            ));
            filter_params.push(SqlValue::Real(min_gap));
        }

        if filter.max_polarization {
            where_clauses.push(format!(
                "(COALESCE(m.critic_stddev, 0.0) >= 25.0 OR \
                 (({audience_expr}) IS NOT NULL AND ({critic_expr}) IS NOT NULL AND ABS(({critic_expr}) - ({audience_expr})) >= 25.0))"
            ));
        }

        // Real boolean library filters
        if filter.not_in_library {
            where_clauses.push("(COALESCE(l.in_arr, 0) = 0 AND l.jellyfin_id IS NULL)".to_string());
        }
        if filter.in_library {
            where_clauses
                .push("(COALESCE(l.in_arr, 0) = 1 OR l.jellyfin_id IS NOT NULL)".to_string());
        }
        if filter.missing_not_downloading {
            where_clauses.push(
                "(COALESCE(l.in_arr, 0) = 1 AND COALESCE(l.monitored, 0) = 1 AND COALESCE(l.has_file, 0) = 0 AND COALESCE(l.is_downloading, 0) = 0 AND COALESCE(l.is_available, 1) = 1)"
                    .to_string(),
            );
        }
        if filter.downloading {
            where_clauses.push("COALESCE(l.is_downloading, 0) = 1".to_string());
        }
        if filter.unwatched {
            where_clauses.push("COALESCE(l.watched, 0) = 0".to_string());
        }
        if filter.watched {
            where_clauses.push("COALESCE(l.watched, 0) = 1".to_string());
        }
        if let Some(has_file) = filter.has_file {
            where_clauses.push(if has_file {
                "COALESCE(l.has_file, 0) = 1".to_string()
            } else {
                "COALESCE(l.has_file, 0) = 0".to_string()
            });
        }

        let query_fp = scoring_fingerprint(
            &filter.weights,
            filter.imdb_prior_votes,
            filter.tmdb_prior_votes,
            filter.global_mean,
        );
        let stored_fp: Option<String> = conn
            .query_row(
                "SELECT value FROM app_meta WHERE key = 'scoring_config_fingerprint'",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .unwrap_or(None);
        let use_indexed_composite = stored_fp.as_deref() == Some(query_fp.as_str());

        let (score_expr, score_params) = if use_indexed_composite {
            ("m.composite_score".to_string(), Vec::new())
        } else {
            build_dynamic_score_sql(
                &filter.weights,
                filter.imdb_prior_votes,
                filter.tmdb_prior_votes,
                filter.global_mean,
            )
        };
        let alpha = if filter.serendipity.is_finite() {
            filter.serendipity.clamp(0.0, 1.5)
        } else {
            0.0
        };
        let use_bounded_serendipity_heap = alpha > 0.0 && filter.sort_by == SortBy::Composite;

        let mut all_where = where_clauses;
        let mut where_params = filter_params;
        if let Some(min_score) = filter.min_score.filter(|v| v.is_finite()) {
            all_where.push(format!("({score_expr}) >= ?"));
            where_params.extend(score_params.iter().cloned());
            where_params.push(SqlValue::Real(min_score));
        }

        let where_sql = if all_where.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", all_where.join(" AND "))
        };

        let count_sql = format!("SELECT COUNT(*) FROM movies m {joins} {where_sql}");
        let total: i64 = conn
            .query_row(&count_sql, params_from_iter(where_params.iter()), |row| {
                row.get(0)
            })
            .context("failed to count browse query")?;
        let total_usize = usize::try_from(total.max(0)).unwrap_or(0);

        if total_usize == 0 || offset >= total_usize {
            return Ok(BrowseResponse {
                total: total_usize,
                limit,
                offset,
                effective_weights: filter.weights.clone(),
                items: Vec::new(),
            });
        }

        let mut items = if use_bounded_serendipity_heap {
            // Memory-bounded O(N log K) streaming projection: only keep top (offset + limit) IDs,
            // then hydrate full MovieBrowseItem structs ONLY for the final page (`limit` <= 250).
            let keep_k = offset.saturating_add(limit).min(total_usize);
            let proj_sql = format!(
                "SELECT m.imdb_id, ({score_expr}) AS dyn_score, COALESCE(m.imdb_votes, 0)
                 FROM movies m
                 {joins}
                 {where_sql}"
            );
            let mut proj_params = Vec::with_capacity(score_params.len() + where_params.len());
            proj_params.extend(score_params);
            proj_params.extend(where_params);

            let mut raw_rows: Vec<(String, Option<f64>, i64)> =
                Vec::with_capacity(total_usize.min(65_536));
            {
                let mut stmt = conn
                    .prepare(&proj_sql)
                    .context("failed to prepare serendipity projection query")?;
                let rows = stmt.query_map(params_from_iter(proj_params.iter()), |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<f64>>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                })?;
                for row in rows {
                    raw_rows.push(row?);
                }
            }

            // Compute rounded (gem_score, composite_score) in parallel without cloning imdb_id Strings
            let scored_indices: Vec<(f64, f64, usize)> = if raw_rows.len() >= 2048 {
                raw_rows
                    .par_iter()
                    .enumerate()
                    .map(|(idx, (_, dyn_score, votes))| {
                        let comp = dyn_score.unwrap_or(0.0);
                        let gem = dyn_score
                            .map(|c| serendipity_gem_score(c, 1.0, *votes, alpha))
                            .unwrap_or(0.0);
                        (
                            (gem * 10.0).round() / 10.0,
                            (comp * 10.0).round() / 10.0,
                            idx,
                        )
                    })
                    .collect()
            } else {
                raw_rows
                    .iter()
                    .enumerate()
                    .map(|(idx, (_, dyn_score, votes))| {
                        let comp = dyn_score.unwrap_or(0.0);
                        let gem = dyn_score
                            .map(|c| serendipity_gem_score(c, 1.0, *votes, alpha))
                            .unwrap_or(0.0);
                        (
                            (gem * 10.0).round() / 10.0,
                            (comp * 10.0).round() / 10.0,
                            idx,
                        )
                    })
                    .collect()
            };

            let mut heap: BinaryHeap<TopGemEntry> = BinaryHeap::with_capacity(keep_k.min(4096) + 1);
            for (gem_score, composite_score, idx) in scored_indices {
                let entry = TopGemEntry {
                    gem_score,
                    composite_score,
                    imdb_id: raw_rows[idx].0.clone(),
                };
                if heap.len() < keep_k {
                    heap.push(entry);
                } else if let Some(worst) = heap.peek()
                    && entry.cmp(worst) == Ordering::Less
                {
                    heap.pop();
                    heap.push(entry);
                }
            }

            let mut sorted = heap.into_vec();
            sorted.sort_by(|a, b| {
                b.gem_score
                    .total_cmp(&a.gem_score)
                    .then_with(|| b.composite_score.total_cmp(&a.composite_score))
                    .then_with(|| a.imdb_id.cmp(&b.imdb_id))
            });
            let page_ids: Vec<String> = sorted
                .into_iter()
                .skip(offset)
                .take(limit)
                .map(|e| e.imdb_id)
                .collect();

            hydrate_browse_items_by_ids(&conn, &page_ids, filter, alpha, jellyfin_public_url)?
        } else {
            let order_sql = match filter.sort_by {
                SortBy::Composite if use_indexed_composite => {
                    "ORDER BY m.composite_score DESC, m.imdb_votes DESC, m.imdb_id ASC"
                }
                SortBy::Composite => {
                    "ORDER BY dyn_score DESC NULLS LAST, COALESCE(m.imdb_votes, 0) DESC, m.imdb_id ASC"
                }
                SortBy::ImdbRating => {
                    "ORDER BY m.imdb_rating DESC NULLS LAST, COALESCE(m.imdb_votes, 0) DESC, m.imdb_id ASC"
                }
                SortBy::ImdbVotes if use_indexed_composite => {
                    "ORDER BY m.imdb_votes DESC, m.composite_score DESC, m.imdb_id ASC"
                }
                SortBy::ImdbVotes => {
                    "ORDER BY COALESCE(m.imdb_votes, 0) DESC, dyn_score DESC NULLS LAST, m.imdb_id ASC"
                }
                SortBy::YearDesc => {
                    "ORDER BY m.year DESC NULLS LAST, dyn_score DESC NULLS LAST, m.imdb_id ASC"
                }
                SortBy::YearAsc => {
                    "ORDER BY m.year ASC NULLS LAST, dyn_score DESC NULLS LAST, m.imdb_id ASC"
                }
                SortBy::Title => {
                    "ORDER BY m.title COLLATE NOCASE ASC, m.year DESC NULLS LAST, m.imdb_id ASC"
                }
            };

            let select_sql = format!(
                "SELECT
                    m.imdb_id, m.tmdb_id, m.title, m.original_title, m.year, m.runtime_min,
                    m.genres_json, m.poster_path, m.imdb_rating, m.imdb_votes,
                    m.tmdb_rating, m.tmdb_votes, m.rt_critic, m.rt_audience, m.metacritic,
                    ({score_expr}) AS dyn_score,
                    COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
                    COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
                    l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
                    COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
                    m.overview, m.tagline, m.certification, m.awards, m.box_office,
                    l.media_source AS media_source, l.media_url AS media_url,
                    l.file_edition AS file_edition, l.file_runtime_min AS file_runtime_min, l.relative_path AS relative_path,
                    COALESCE(l.is_available, 1) AS is_available,
                    l.release_status AS release_status,
                    l.home_release_date AS home_release_date
                FROM movies m
                {joins}
                {where_sql}
                {order_sql}
                LIMIT ? OFFSET ?"
            );

            let mut select_params: Vec<SqlValue> =
                Vec::with_capacity(score_params.len() + where_params.len() + 2);
            select_params.extend(score_params);
            select_params.extend(where_params);
            select_params.push(SqlValue::Integer(i64::try_from(limit).unwrap_or(250)));
            select_params.push(SqlValue::Integer(
                i64::try_from(offset).unwrap_or(MAX_BROWSE_OFFSET as i64),
            ));

            let mut stmt = conn
                .prepare(&select_sql)
                .context("failed to prepare browse query")?;

            let rows = stmt
                .query_map(params_from_iter(select_params.iter()), |row| {
                    decode_browse_row(row, filter, alpha, jellyfin_public_url)
                })
                .context("failed to execute browse query")?;

            let mut out = Vec::with_capacity(limit);
            for row in rows {
                out.push(row.context("failed to decode movie row")?);
            }
            out
        };

        drop(conn);
        if !items.is_empty() {
            let ids: Vec<String> = items.iter().map(|i| i.imdb_id.clone()).collect();
            let mut tmap = self.load_transfer_summaries(&ids)?;
            for item in &mut items {
                item.transfer = tmap.remove(&item.imdb_id);
            }
        }

        Ok(BrowseResponse {
            total: total_usize,
            limit,
            offset,
            effective_weights: filter.weights.clone(),
            items,
        })
    }

    pub fn list_genres(&self) -> Result<Vec<String>> {
        if let Some(cached) = self.cache().get_genres() {
            return Ok((*cached).clone());
        }
        let version = self.cache().catalog_version();
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(
                "SELECT DISTINCT value
                 FROM movies, json_each(movies.genres_json)
                 WHERE value IS NOT NULL AND value != ''
                 ORDER BY value ASC",
            )
            .context("failed to prepare genres query")?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .context("failed to query genres")?;
        let mut genres = Vec::new();
        for g in rows {
            genres.push(g?);
        }
        self.cache().set_genres(version, genres.clone());
        Ok(genres)
    }

    pub fn get_stats(&self) -> Result<DbStats> {
        if let Some(cached) = self.cache().get_stats() {
            return Ok(cached);
        }
        let key = (
            self.cache().catalog_version(),
            self.cache().library_version(),
        );
        let conn = self.conn()?;
        let (total_movies, last_imdb_sync): (i64, Option<String>) = conn.query_row(
            "SELECT COUNT(*), MAX(imdb_updated_at) FROM movies",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (in_arr, has_file, missing_not_downloading, downloading, in_jellyfin, watched, last_library_sync): (
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
            Option<String>,
        ) = conn.query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN in_arr = 1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN has_file = 1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN in_arr = 1 AND monitored = 1 AND has_file = 0 AND is_downloading = 0 AND COALESCE(is_available, 1) = 1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN is_downloading = 1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN jellyfin_id IS NOT NULL THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN watched = 1 THEN 1 ELSE 0 END), 0),
                MAX(synced_at)
             FROM library_state",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )?;

        let stats = DbStats {
            total_movies,
            in_arr,
            has_file,
            missing_not_downloading,
            downloading,
            in_jellyfin,
            watched,
            last_imdb_sync,
            last_library_sync,
        };
        self.cache().set_stats(key, stats.clone());
        Ok(stats)
    }

    pub fn list_saved_views(&self) -> Result<Vec<SavedViewRow>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, description, filter_json, created_at
             FROM saved_views
             ORDER BY id DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            let raw: String = r.get(3)?;
            Ok(SavedViewRow {
                id: r.get(0)?,
                name: r.get(1)?,
                description: r.get(2)?,
                filter: serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({})),
                created_at: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn create_saved_view(
        &self,
        name: &str,
        description: Option<&str>,
        filter: &serde_json::Value,
    ) -> Result<SavedViewRow> {
        let conn = self.conn()?;
        let now = Timestamp::now().to_string();
        let filter_json = serde_json::to_string(filter)?;
        conn.execute(
            "INSERT INTO saved_views (name, description, filter_json, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![name, description, filter_json, now],
        )?;
        let id = conn.last_insert_rowid();
        Ok(SavedViewRow {
            id,
            name: name.to_string(),
            description: description.map(ToOwned::to_owned),
            filter: filter.clone(),
            created_at: now,
        })
    }

    pub fn delete_saved_view(&self, id: i64) -> Result<bool> {
        let conn = self.conn()?;
        let changed = conn.execute("DELETE FROM saved_views WHERE id = ?1", [id])?;
        Ok(changed > 0)
    }
}

fn hydrate_browse_items_by_ids(
    conn: &Connection,
    ordered_ids: &[String],
    filter: &BrowseFilter,
    alpha: f64,
    jellyfin_public_url: Option<&str>,
) -> Result<Vec<MovieBrowseItem>> {
    if ordered_ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = vec!["?"; ordered_ids.len()].join(", ");
    let sql = format!(
        "SELECT
            m.imdb_id, m.tmdb_id, m.title, m.original_title, m.year, m.runtime_min,
            m.genres_json, m.poster_path, m.imdb_rating, m.imdb_votes,
            m.tmdb_rating, m.tmdb_votes, m.rt_critic, m.rt_audience, m.metacritic,
            m.composite_score,
            COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
            COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
            l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
            COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
            m.overview, m.tagline, m.certification, m.awards, m.box_office,
            l.media_source AS media_source, l.media_url AS media_url,
            l.file_edition AS file_edition, l.file_runtime_min AS file_runtime_min, l.relative_path AS relative_path,
            COALESCE(l.is_available, 1) AS is_available,
            l.release_status AS release_status,
            l.home_release_date AS home_release_date
         FROM movies m
         LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
         WHERE m.imdb_id IN ({placeholders})"
    );
    let params: Vec<SqlValue> = ordered_ids.iter().cloned().map(SqlValue::Text).collect();
    let mut stmt = conn.prepare(&sql)?;
    let mut by_id = std::collections::HashMap::with_capacity(ordered_ids.len());
    let rows = stmt.query_map(params_from_iter(params.iter()), |row| {
        decode_browse_row(row, filter, alpha, jellyfin_public_url)
    })?;
    for row in rows {
        let item = row?;
        by_id.insert(item.imdb_id.clone(), item);
    }
    Ok(ordered_ids
        .iter()
        .filter_map(|id| by_id.remove(id))
        .collect())
}

fn decode_browse_row(
    row: &Row<'_>,
    filter: &BrowseFilter,
    alpha: f64,
    jellyfin_public_url: Option<&str>,
) -> rusqlite::Result<MovieBrowseItem> {
    let imdb_rating: Option<f64> = row.get(8)?;
    let imdb_votes: Option<i64> = row.get(9)?;
    let tmdb_rating: Option<f64> = row.get(10)?;
    let tmdb_votes: Option<i64> = row.get(11)?;
    let rt_critic: Option<i32> = row.get(12)?;
    let rt_audience: Option<i32> = row.get(13)?;
    let metacritic: Option<i32> = row.get(14)?;
    let dyn_score: Option<f64> = row.get(15)?;
    let genres_json: String = row.get(6)?;
    let genres: Vec<String> = serde_json::from_str(&genres_json).unwrap_or_default();

    let breakdown = compute_composite_score(
        &MovieScores {
            imdb_rating,
            imdb_votes,
            tmdb_rating,
            tmdb_votes,
            rt_critic,
            rt_audience,
            metacritic,
        },
        &filter.weights,
        filter.imdb_prior_votes,
        filter.tmdb_prior_votes,
        filter.global_mean,
    );

    let composite_rounded = breakdown
        .as_ref()
        .map(|b| (b.composite * 10.0).round() / 10.0)
        .or(dyn_score);
    let gem_score = breakdown.as_ref().map(|b| {
        let g = serendipity_gem_score(b.composite, 1.0, imdb_votes.unwrap_or(0), alpha);
        (g * 10.0).round() / 10.0
    });

    Ok(MovieBrowseItem {
        imdb_id: row.get(0)?,
        tmdb_id: row.get(1)?,
        title: row.get(2)?,
        original_title: row.get(3)?,
        year: row.get(4)?,
        runtime_min: row.get(5)?,
        genres,
        poster_path: row.get(7)?,
        overview: row.get(28)?,
        tagline: row.get(29)?,
        certification: row.get(30)?,
        awards: row.get(31)?,
        box_office: row.get(32)?,
        imdb_rating,
        imdb_votes,
        tmdb_rating,
        tmdb_votes,
        rt_critic,
        rt_audience,
        metacritic,
        composite_score: composite_rounded,
        gem_score,
        source_count: breakdown.as_ref().map_or(0, |b| b.source_count),
        library: LibraryInfo::from_row_at(row, 16, jellyfin_public_url)?,
        transfer: None,
    })
}

fn rebuild_fts_in_tx(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM movies_fts", [])
        .context("failed to clear movies_fts")?;
    conn.execute(
        "INSERT INTO movies_fts (rowid, imdb_id, title, original_title, credits_text)
         SELECT
             m.rowid,
             m.imdb_id,
             m.title,
             COALESCE(m.original_title, ''),
             COALESCE((
                 SELECT GROUP_CONCAT(p.name, ' ')
                 FROM movie_credits mc
                 JOIN people p ON p.tmdb_person_id = mc.tmdb_person_id
                 WHERE mc.imdb_id = m.imdb_id
             ), '')
         FROM movies m",
        [],
    )
    .context("failed to rebuild movies_fts")?;
    Ok(())
}

/// Converts raw user input into a bounded, safe FTS5 prefix query (max 16 tokens / 256 bytes),
/// avoiding syntax errors and expression-tree DoS on hostile inputs.
pub fn sanitize_fts_query(raw: &str) -> Option<String> {
    let mut end = raw.len().min(MAX_FTS_INPUT_BYTES);
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    let bounded = &raw[..end];

    let tokens: Vec<String> = bounded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .take(MAX_FTS_TOKENS)
        .map(|tok| format!("\"{tok}\"*"))
        .collect();

    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" AND "))
    }
}

/// Builds the exact SQLite expression mirroring `engine::scoring::compute_composite_score`,
/// including non-negative prior clamping and `0..=100` source score clamping.
fn build_dynamic_score_sql(
    weights: &ScoringWeights,
    m_imdb: f64,
    m_tmdb: f64,
    global_mean: f64,
) -> (String, Vec<SqlValue>) {
    let expr = "\
        CASE WHEN ( \
            (CASE WHEN m.imdb_rating IS NOT NULL AND COALESCE(m.imdb_votes, 0) > 0 AND ? > 0 THEN ? ELSE 0.0 END) + \
            (CASE WHEN m.tmdb_rating IS NOT NULL AND COALESCE(m.tmdb_votes, 0) > 0 AND ? > 0 THEN ? ELSE 0.0 END) + \
            (CASE WHEN m.metacritic IS NOT NULL AND ? > 0 THEN ? ELSE 0.0 END) + \
            (CASE WHEN m.rt_critic IS NOT NULL AND ? > 0 THEN ? ELSE 0.0 END) + \
            (CASE WHEN m.rt_audience IS NOT NULL AND ? > 0 THEN ? ELSE 0.0 END) \
        ) > 0.0 THEN ( \
            (CASE WHEN m.imdb_rating IS NOT NULL AND COALESCE(m.imdb_votes, 0) > 0 AND ? > 0 \
                THEN (((CAST(m.imdb_votes AS REAL) / (CAST(m.imdb_votes AS REAL) + ?)) * MIN(100.0, MAX(0.0, 10.0 * m.imdb_rating)) \
                     + (? / (CAST(m.imdb_votes AS REAL) + ?)) * ?) * ?) ELSE 0.0 END) + \
            (CASE WHEN m.tmdb_rating IS NOT NULL AND COALESCE(m.tmdb_votes, 0) > 0 AND ? > 0 \
                THEN (((CAST(m.tmdb_votes AS REAL) / (CAST(m.tmdb_votes AS REAL) + ?)) * MIN(100.0, MAX(0.0, 10.0 * m.tmdb_rating)) \
                     + (? / (CAST(m.tmdb_votes AS REAL) + ?)) * ?) * ?) ELSE 0.0 END) + \
            (CASE WHEN m.metacritic IS NOT NULL AND ? > 0 THEN (MIN(100.0, MAX(0.0, CAST(m.metacritic AS REAL))) * ?) ELSE 0.0 END) + \
            (CASE WHEN m.rt_critic IS NOT NULL AND ? > 0 THEN (MIN(100.0, MAX(0.0, CAST(m.rt_critic AS REAL))) * ?) ELSE 0.0 END) + \
            (CASE WHEN m.rt_audience IS NOT NULL AND ? > 0 THEN (MIN(100.0, MAX(0.0, CAST(m.rt_audience AS REAL))) * ?) ELSE 0.0 END) \
        ) / ( \
            (CASE WHEN m.imdb_rating IS NOT NULL AND COALESCE(m.imdb_votes, 0) > 0 AND ? > 0 THEN ? ELSE 0.0 END) + \
            (CASE WHEN m.tmdb_rating IS NOT NULL AND COALESCE(m.tmdb_votes, 0) > 0 AND ? > 0 THEN ? ELSE 0.0 END) + \
            (CASE WHEN m.metacritic IS NOT NULL AND ? > 0 THEN ? ELSE 0.0 END) + \
            (CASE WHEN m.rt_critic IS NOT NULL AND ? > 0 THEN ? ELSE 0.0 END) + \
            (CASE WHEN m.rt_audience IS NOT NULL AND ? > 0 THEN ? ELSE 0.0 END) \
        ) ELSE NULL END";

    let clean_nonneg = |v: f64| if v.is_finite() { v.max(0.0) } else { 0.0 };
    let w_imdb = clean_nonneg(weights.imdb);
    let w_tmdb = clean_nonneg(weights.tmdb);
    let w_mc = clean_nonneg(weights.metacritic);
    let w_rt_c = clean_nonneg(weights.rt_critic);
    let w_rt_a = clean_nonneg(weights.rt_audience);
    let m_imdb_c = clean_nonneg(m_imdb);
    let m_tmdb_c = clean_nonneg(m_tmdb);
    let g_mean = if global_mean.is_finite() {
        global_mean.clamp(0.0, 100.0)
    } else {
        68.0
    };

    let params = vec![
        // Guard denominator
        SqlValue::Real(w_imdb),
        SqlValue::Real(w_imdb),
        SqlValue::Real(w_tmdb),
        SqlValue::Real(w_tmdb),
        SqlValue::Real(w_mc),
        SqlValue::Real(w_mc),
        SqlValue::Real(w_rt_c),
        SqlValue::Real(w_rt_c),
        SqlValue::Real(w_rt_a),
        SqlValue::Real(w_rt_a),
        // Numerator: IMDb
        SqlValue::Real(w_imdb),
        SqlValue::Real(m_imdb_c),
        SqlValue::Real(m_imdb_c),
        SqlValue::Real(m_imdb_c),
        SqlValue::Real(g_mean),
        SqlValue::Real(w_imdb),
        // Numerator: TMDB
        SqlValue::Real(w_tmdb),
        SqlValue::Real(m_tmdb_c),
        SqlValue::Real(m_tmdb_c),
        SqlValue::Real(m_tmdb_c),
        SqlValue::Real(g_mean),
        SqlValue::Real(w_tmdb),
        // Numerator: Metacritic, RT Critic, RT Audience
        SqlValue::Real(w_mc),
        SqlValue::Real(w_mc),
        SqlValue::Real(w_rt_c),
        SqlValue::Real(w_rt_c),
        SqlValue::Real(w_rt_a),
        SqlValue::Real(w_rt_a),
        // Division denominator
        SqlValue::Real(w_imdb),
        SqlValue::Real(w_imdb),
        SqlValue::Real(w_tmdb),
        SqlValue::Real(w_tmdb),
        SqlValue::Real(w_mc),
        SqlValue::Real(w_mc),
        SqlValue::Real(w_rt_c),
        SqlValue::Real(w_rt_c),
        SqlValue::Real(w_rt_a),
        SqlValue::Real(w_rt_a),
    ];

    (expr.to_string(), params)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::{ArrLibraryItem, JellyfinMovieState};

    fn sample_movies() -> Vec<ImdbMovieInput> {
        vec![
            ImdbMovieInput {
                imdb_id: "tt0133093".into(),
                title: "The Matrix".into(),
                original_title: Some("The Matrix".into()),
                year: Some(1999),
                runtime_min: Some(136),
                genres: vec!["Action".into(), "Sci-Fi".into()],
                imdb_rating: 8.7,
                imdb_votes: 2_100_000,
            },
            ImdbMovieInput {
                imdb_id: "tt0111161".into(),
                title: "The Shawshank Redemption".into(),
                original_title: Some("The Shawshank Redemption".into()),
                year: Some(1994),
                runtime_min: Some(142),
                genres: vec!["Drama".into()],
                imdb_rating: 9.3,
                imdb_votes: 2_900_000,
            },
            ImdbMovieInput {
                imdb_id: "tt1856101".into(),
                title: "Blade Runner 2049".into(),
                original_title: Some("Blade Runner 2049".into()),
                year: Some(2017),
                runtime_min: Some(164),
                genres: vec!["Drama".into(), "Sci-Fi".into()],
                imdb_rating: 8.0,
                imdb_votes: 680_000,
            },
            ImdbMovieInput {
                imdb_id: "tt1160419".into(),
                title: "Dune".into(),
                original_title: Some("Dune: Part One".into()),
                year: Some(2021),
                runtime_min: Some(155),
                genres: vec!["Adventure".into(), "Sci-Fi".into()],
                imdb_rating: 8.0,
                imdb_votes: 900_000,
            },
        ]
    }

    #[test]
    fn boolean_library_filters_fts_serendipity_and_saved_views_work_end_to_end() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();
        let inserted = db
            .bulk_upsert_imdb_movies(&sample_movies(), &scoring)
            .unwrap();
        assert_eq!(inserted, 4);

        db.sync_arr_library(
            "radarr",
            &[
                ArrLibraryItem {
                    imdb_id: Some("tt0133093".into()),
                    tmdb_id: Some(603),
                    arr_id: "1".into(),
                    monitored: true,
                    has_file: true,
                    is_downloading: false,
                    resolution: Some("2160p".into()),
                    quality_profile_id: None,
                    quality_profile_name: None,
                    file_edition: None,
                    relative_path: None,
                    size_on_disk_bytes: None,
                    ..Default::default()
                },
                ArrLibraryItem {
                    imdb_id: Some("tt1856101".into()),
                    tmdb_id: Some(335984),
                    arr_id: "2".into(),
                    monitored: true,
                    has_file: false,
                    is_downloading: false,
                    resolution: None,
                    quality_profile_id: None,
                    quality_profile_name: None,
                    file_edition: None,
                    relative_path: None,
                    size_on_disk_bytes: None,
                    ..Default::default()
                },
                ArrLibraryItem {
                    imdb_id: Some("tt1160419".into()),
                    tmdb_id: Some(438631),
                    arr_id: "3".into(),
                    monitored: true,
                    has_file: false,
                    is_downloading: true,
                    resolution: None,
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

        db.sync_jellyfin_library(&[JellyfinMovieState {
            imdb_id: Some("tt0133093".into()),
            tmdb_id: Some(603),
            jellyfin_id: "jf-matrix".into(),
            watched: true,
            play_count: 3,
            favorite: true,
            tags: vec!["Vibes".into(), "Cyberpunk".into()],
        }])
        .unwrap();

        let base = BrowseFilter {
            limit: 50,
            weights: scoring.default_weights(),
            imdb_prior_votes: scoring.imdb_prior_votes,
            tmdb_prior_votes: scoring.tmdb_prior_votes,
            global_mean: scoring.global_mean,
            ..Default::default()
        };

        // 1. NOT in library -> only Shawshank
        let res = db
            .browse_movies(
                &BrowseFilter {
                    not_in_library: true,
                    ..base.clone()
                },
                Some("http://jf.local"),
            )
            .unwrap();
        assert_eq!(res.total, 1);
        assert_eq!(res.items[0].imdb_id, "tt0111161");

        // 2. Missing AND NOT downloading -> only Blade Runner 2049
        let res = db
            .browse_movies(
                &BrowseFilter {
                    missing_not_downloading: true,
                    ..base.clone()
                },
                None,
            )
            .unwrap();
        assert_eq!(res.total, 1);
        assert_eq!(res.items[0].imdb_id, "tt1856101");

        // 3. Unwatched + Sci-Fi -> Blade Runner 2049 & Dune
        let res = db
            .browse_movies(
                &BrowseFilter {
                    unwatched: true,
                    genre: Some("Sci-Fi".into()),
                    ..base.clone()
                },
                None,
            )
            .unwrap();
        assert_eq!(res.total, 2);
        assert!(res.items.iter().all(|m| m.imdb_id != "tt0133093"));

        // 4. FTS5 search with punctuation & huge hostile token spam
        let res = db
            .browse_movies(
                &BrowseFilter {
                    search: Some("blade runner: 2049".into()),
                    ..base.clone()
                },
                None,
            )
            .unwrap();
        assert_eq!(res.total, 1);
        assert_eq!(res.items[0].imdb_id, "tt1856101");

        let huge_q = "a ".repeat(5_000);
        let huge_res = db
            .browse_movies(
                &BrowseFilter {
                    search: Some(huge_q),
                    ..base.clone()
                },
                None,
            )
            .unwrap();
        assert!(huge_res.total <= 4);

        // 5. Jellyfin deep link blocks unsafe schemes and preserves http/https
        assert!(build_jellyfin_url(Some("javascript:alert(1)"), "id").is_none());
        let res = db
            .browse_movies(
                &BrowseFilter {
                    watched: true,
                    ..base.clone()
                },
                Some("http://jf.local"),
            )
            .unwrap();
        assert_eq!(res.total, 1);
        assert_eq!(
            res.items[0].library.jellyfin_url.as_deref(),
            Some("http://jf.local/web/index.html#!/details?id=jf-matrix")
        );

        // 6. Bounded serendipity heap + offset=usize::MAX must NOT wrap to page 0
        let ser_res = db
            .browse_movies(
                &BrowseFilter {
                    serendipity: 0.65,
                    runtime_min: Some(130),
                    runtime_max: Some(150),
                    ..base.clone()
                },
                None,
            )
            .unwrap();
        assert_eq!(ser_res.total, 2);
        assert!(ser_res.items.iter().all(|m| m.gem_score.is_some()));

        let max_off = db
            .browse_movies(
                &BrowseFilter {
                    offset: usize::MAX,
                    ..base.clone()
                },
                None,
            )
            .unwrap();
        assert!(max_off.items.is_empty());

        // 7. Stats consolidated query
        let stats = db.get_stats().unwrap();
        assert_eq!(stats.total_movies, 4);
        assert_eq!(stats.in_arr, 3);
        assert_eq!(stats.missing_not_downloading, 1);
        assert_eq!(stats.watched, 1);

        // 8. Saved views CRUD
        let saved = db
            .create_saved_view(
                "90s Sci-Fi",
                Some("Personal preset"),
                &serde_json::json!({ "year_min": 1990, "year_max": 1999, "genre": "Sci-Fi" }),
            )
            .unwrap();
        assert_eq!(db.list_saved_views().unwrap().len(), 1);

        // 9. Unreleased / theatrical-only monitored movie (is_available = false) must NOT appear
        //    in missing_not_downloading or stats.missing_not_downloading.
        db.bulk_upsert_imdb_movies(
            &[ImdbMovieInput {
                imdb_id: "tt9999991".into(),
                title: "Unreleased Future Film".into(),
                original_title: None,
                year: Some(2026),
                runtime_min: Some(120),
                genres: vec!["Action".into()],
                imdb_rating: 8.0,
                imdb_votes: 5_000,
            }],
            &scoring,
        )
        .unwrap();
        db.sync_arr_library(
            "radarr",
            &[
                ArrLibraryItem {
                    imdb_id: Some("tt1856101".into()),
                    tmdb_id: Some(335984),
                    arr_id: "2".into(),
                    monitored: true,
                    has_file: false,
                    is_downloading: false,
                    is_available: Some(true),
                    release_status: Some("released".into()),
                    ..Default::default()
                },
                ArrLibraryItem {
                    imdb_id: Some("tt9999991".into()),
                    tmdb_id: Some(999991),
                    arr_id: "99".into(),
                    monitored: true,
                    has_file: false,
                    is_downloading: false,
                    is_available: Some(false),
                    release_status: Some("inCinemas".into()),
                    home_release_date: Some("2027-01-15".into()),
                    ..Default::default()
                },
            ],
        )
        .unwrap();
        let missing_after = db
            .browse_movies(
                &BrowseFilter {
                    missing_not_downloading: true,
                    ..base.clone()
                },
                None,
            )
            .unwrap();
        assert_eq!(missing_after.total, 1);
        assert_eq!(missing_after.items[0].imdb_id, "tt1856101");
        let stats_after = db.get_stats().unwrap();
        assert_eq!(stats_after.missing_not_downloading, 1);
        assert!(db.delete_saved_view(saved.id).unwrap());
        assert!(db.list_saved_views().unwrap().is_empty());
        assert_eq!(built_in_smart_views().len(), 10);
    }

    #[test]
    fn bulk_imdb_reupsert_refreshes_composite_score_for_enriched_movies() {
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
                imdb_rating: 6.0,
                imdb_votes: 500_000,
            }],
            &scoring,
        )
        .unwrap();

        {
            let conn = db.conn().unwrap();
            conn.execute(
                "UPDATE movies SET metacritic = 73 WHERE imdb_id = 'tt0133093'",
                [],
            )
            .unwrap();
        }

        // Re-upsert with updated IMDb rating 9.0 -> stored composite_score must refresh!
        db.bulk_upsert_imdb_movies(
            &[ImdbMovieInput {
                imdb_id: "tt0133093".into(),
                title: "The Matrix".into(),
                original_title: None,
                year: Some(1999),
                runtime_min: Some(136),
                genres: vec!["Sci-Fi".into()],
                imdb_rating: 9.0,
                imdb_votes: 2_000_000,
            }],
            &scoring,
        )
        .unwrap();

        let stored: f64 = db
            .conn()
            .unwrap()
            .query_row(
                "SELECT composite_score FROM movies WHERE imdb_id = 'tt0133093'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let expected = compute_composite_score(
            &MovieScores {
                imdb_rating: Some(9.0),
                imdb_votes: Some(2_000_000),
                metacritic: Some(73),
                ..Default::default()
            },
            &scoring.default_weights(),
            scoring.imdb_prior_votes,
            scoring.tmdb_prior_votes,
            scoring.global_mean,
        )
        .unwrap()
        .composite;
        assert!((stored - expected).abs() < 1e-6);
    }
}
