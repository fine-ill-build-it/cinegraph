// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use anyhow::{Context, Result};
use jiff::{SignedDuration, Timestamp, tz::Offset};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::db::Database;
use crate::db::movies::LibraryInfo;
use crate::engine::scoring::{MovieScores, ScoringConfig, compute_composite_score};

const MAX_ENRICH_LIMIT: i64 = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonInput {
    pub tmdb_person_id: i64,
    pub imdb_nconst: Option<String>,
    pub name: String,
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreditInput {
    pub person: PersonInput,
    /// One of: director, cinematographer, composer, writer, editor, cast
    pub role: String,
    pub billing_order: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeywordInput {
    pub keyword_id: i64,
    pub keyword_name: String,
}

#[derive(Debug, Clone)]
pub struct TmdbEnrichmentInput {
    pub imdb_id: String,
    pub tmdb_id: i64,
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub runtime_min: Option<i32>,
    pub genres: Vec<String>,
    pub countries: Vec<String>,
    pub original_lang: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub overview: Option<String>,
    pub tagline: Option<String>,
    pub tmdb_collection_id: Option<i64>,
    pub tmdb_collection_name: Option<String>,
    pub tmdb_collection_poster: Option<String>,
    pub tmdb_rating: Option<f64>,
    pub tmdb_votes: Option<i64>,
    pub credits: Vec<CreditInput>,
    pub keywords: Vec<KeywordInput>,
    pub recommended_tmdb_ids: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OmdbEnrichmentInput {
    pub imdb_id: String,
    pub rt_critic: Option<i32>,
    pub rt_audience: Option<i32>,
    pub metacritic: Option<i32>,
    pub certification: Option<String>,
    pub awards: Option<String>,
    pub box_office: Option<String>,
    pub plot: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MovieCreditView {
    pub tmdb_person_id: i64,
    pub name: String,
    pub role: String,
    pub billing_order: i32,
    pub profile_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MovieKeywordView {
    pub keyword_id: i64,
    pub keyword_name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MovieDetail {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub runtime_min: Option<i32>,
    pub genres: Vec<String>,
    pub countries: Vec<String>,
    pub original_lang: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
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
    pub source_count: u8,
    pub critic_mean: Option<f64>,
    pub critic_stddev: Option<f64>,
    pub critic_iqr: Option<f64>,
    pub critic_count: i64,
    pub tmdb_enriched_at: Option<String>,
    pub omdb_enriched_at: Option<String>,
    pub credits: Vec<MovieCreditView>,
    pub keywords: Vec<MovieKeywordView>,
    pub library: LibraryInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<crate::db::transfers::TransferGuideEntry>,
}

impl Database {
    /// Checks whether a movie exists in the local `movies` catalog.
    pub fn movie_exists(&self, imdb_id: &str) -> Result<bool> {
        let conn = self.conn()?;
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM movies WHERE imdb_id = ?1)",
            params![imdb_id],
            |r| r.get(0),
        )?;
        Ok(exists)
    }

    /// Saves TMDB metadata, credits (`people` + `movie_credits`), and `movie_keywords`,
    /// recomputes the stored default composite score, and refreshes the movie's FTS5 row by `rowid`.
    pub fn save_tmdb_enrichment(
        &self,
        input: &TmdbEnrichmentInput,
        scoring: &ScoringConfig,
    ) -> Result<()> {
        let mut conn = self.conn()?;
        let now = Timestamp::now().to_string();
        let tx = conn
            .transaction()
            .context("failed to begin tmdb enrichment tx")?;

        let genres_json = if input.genres.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&input.genres).unwrap_or_else(|_| "[]".to_string()))
        };
        let countries_json =
            serde_json::to_string(&input.countries).unwrap_or_else(|_| "[]".to_string());
        let clamped_tmdb_rating = input
            .tmdb_rating
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 10.0));

        tx.execute(
            "UPDATE movies SET tmdb_id = NULL WHERE tmdb_id = ?1 AND imdb_id != ?2",
            params![input.tmdb_id, input.imdb_id],
        )?;

        tx.execute(
            "INSERT INTO movies (
                imdb_id, tmdb_id, title, original_title, year, runtime_min,
                genres_json, countries_json, original_lang, poster_path, backdrop_path,
                overview, tagline, tmdb_collection_id, tmdb_collection_name, tmdb_collection_poster,
                tmdb_rating, tmdb_votes, tmdb_enriched_at
            ) VALUES (?1, ?2, COALESCE(?3, ?1), ?4, ?5, ?6, COALESCE(?7, '[]'), ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
            ON CONFLICT(imdb_id) DO UPDATE SET
                tmdb_id = excluded.tmdb_id,
                title = COALESCE(NULLIF(movies.title, ''), excluded.title),
                original_title = COALESCE(movies.original_title, excluded.original_title),
                year = COALESCE(movies.year, excluded.year),
                runtime_min = COALESCE(movies.runtime_min, excluded.runtime_min),
                genres_json = CASE
                    WHEN movies.genres_json = '[]' AND ?7 IS NOT NULL THEN ?7
                    ELSE movies.genres_json
                END,
                countries_json = excluded.countries_json,
                original_lang = COALESCE(excluded.original_lang, movies.original_lang),
                poster_path = COALESCE(excluded.poster_path, movies.poster_path),
                backdrop_path = COALESCE(excluded.backdrop_path, movies.backdrop_path),
                overview = COALESCE(excluded.overview, movies.overview),
                tagline = COALESCE(excluded.tagline, movies.tagline),
                tmdb_collection_id = COALESCE(excluded.tmdb_collection_id, movies.tmdb_collection_id),
                tmdb_collection_name = COALESCE(excluded.tmdb_collection_name, movies.tmdb_collection_name),
                tmdb_collection_poster = COALESCE(excluded.tmdb_collection_poster, movies.tmdb_collection_poster),
                tmdb_rating = COALESCE(excluded.tmdb_rating, movies.tmdb_rating),
                tmdb_votes = COALESCE(excluded.tmdb_votes, movies.tmdb_votes),
                tmdb_enriched_at = excluded.tmdb_enriched_at",
            params![
                input.imdb_id,
                input.tmdb_id,
                input.title,
                input.original_title,
                input.year,
                input.runtime_min,
                genres_json,
                countries_json,
                input.original_lang,
                input.poster_path,
                input.backdrop_path,
                input.overview,
                input.tagline,
                input.tmdb_collection_id,
                input.tmdb_collection_name,
                input.tmdb_collection_poster,
                clamped_tmdb_rating,
                input.tmdb_votes.filter(|&v| v > 0),
                now,
            ],
        )
        .with_context(|| format!("failed to upsert TMDB fields for {}", input.imdb_id))?;

        tx.execute(
            "DELETE FROM movie_credits WHERE imdb_id = ?1",
            params![input.imdb_id],
        )?;

        {
            let mut upsert_person = tx.prepare_cached(
                "INSERT INTO people (tmdb_person_id, imdb_nconst, name, profile_path)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(tmdb_person_id) DO UPDATE SET
                     imdb_nconst = COALESCE(excluded.imdb_nconst, people.imdb_nconst),
                     name = excluded.name,
                     profile_path = COALESCE(excluded.profile_path, people.profile_path)",
            )?;

            let mut insert_credit = tx.prepare_cached(
                "INSERT OR REPLACE INTO movie_credits (imdb_id, tmdb_person_id, role, billing_order)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;

            for credit in &input.credits {
                if !matches!(
                    credit.role.as_str(),
                    "director" | "cinematographer" | "composer" | "writer" | "editor" | "cast"
                ) {
                    continue;
                }
                upsert_person.execute(params![
                    credit.person.tmdb_person_id,
                    credit.person.imdb_nconst,
                    credit.person.name,
                    credit.person.profile_path,
                ])?;
                insert_credit.execute(params![
                    input.imdb_id,
                    credit.person.tmdb_person_id,
                    credit.role,
                    credit.billing_order,
                ])?;
            }
        }

        tx.execute(
            "DELETE FROM movie_keywords WHERE imdb_id = ?1",
            params![input.imdb_id],
        )?;
        {
            let mut insert_kw = tx.prepare_cached(
                "INSERT OR REPLACE INTO movie_keywords (imdb_id, keyword_id, keyword_name)
                 VALUES (?1, ?2, ?3)",
            )?;
            for kw in &input.keywords {
                insert_kw.execute(params![input.imdb_id, kw.keyword_id, kw.keyword_name])?;
            }
        }

        tx.execute(
            "DELETE FROM movie_tmdb_links WHERE imdb_id = ?1",
            params![input.imdb_id],
        )?;
        if !input.recommended_tmdb_ids.is_empty() {
            let mut insert_link = tx.prepare_cached(
                "INSERT OR REPLACE INTO movie_tmdb_links (imdb_id, target_tmdb_id, rank)
                 VALUES (?1, ?2, ?3)",
            )?;
            for (idx, &target_tmdb_id) in input.recommended_tmdb_ids.iter().take(20).enumerate() {
                if target_tmdb_id > 0 && target_tmdb_id != input.tmdb_id {
                    insert_link.execute(params![
                        input.imdb_id,
                        target_tmdb_id,
                        (idx + 1) as i32
                    ])?;
                }
            }
        }

        recompute_movie_composite_in_tx(&tx, &input.imdb_id, scoring)?;
        refresh_single_fts_in_tx(&tx, &input.imdb_id)?;

        tx.commit().context("failed to commit tmdb enrichment tx")?;
        drop(conn);
        self.bump_catalog();
        Ok(())
    }

    /// Stamps `tmdb_enriched_at` on a definitive TMDB "not found" response so unmatchable
    /// titles are not re-queued endlessly in batch runs.
    pub fn stamp_tmdb_not_found(&self, imdb_id: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE movies SET tmdb_enriched_at = ?1 WHERE imdb_id = ?2 AND tmdb_enriched_at IS NULL",
            params![Timestamp::now().to_string(), imdb_id],
        )?;
        Ok(())
    }

    /// Saves OMDb RT critic/audience & Metacritic scores and recomputes default composite score.
    pub fn save_omdb_enrichment(
        &self,
        input: &OmdbEnrichmentInput,
        scoring: &ScoringConfig,
    ) -> Result<()> {
        let mut conn = self.conn()?;
        let now = Timestamp::now().to_string();
        let tx = conn
            .transaction()
            .context("failed to begin omdb enrichment tx")?;

        tx.execute(
            "UPDATE movies
             SET rt_critic = COALESCE(?1, rt_critic),
                 rt_audience = COALESCE(?2, rt_audience),
                 metacritic = COALESCE(?3, metacritic),
                 certification = COALESCE(?4, certification),
                 awards = COALESCE(?5, awards),
                 box_office = COALESCE(?6, box_office),
                 overview = COALESCE(overview, ?7),
                 omdb_enriched_at = ?8
             WHERE imdb_id = ?9",
            params![
                input.rt_critic.map(|v| v.clamp(0, 100)),
                input.rt_audience.map(|v| v.clamp(0, 100)),
                input.metacritic.map(|v| v.clamp(0, 100)),
                input.certification,
                input.awards,
                input.box_office,
                input.plot,
                now,
                input.imdb_id,
            ],
        )
        .with_context(|| format!("failed to save OMDb scores for {}", input.imdb_id))?;

        recompute_movie_composite_in_tx(&tx, &input.imdb_id, scoring)?;
        tx.commit().context("failed to commit omdb enrichment tx")?;
        drop(conn);
        self.bump_catalog();
        Ok(())
    }

    /// Stamps `omdb_enriched_at` on a definitive OMDb "Movie not found!" response.
    pub fn stamp_omdb_not_found(&self, imdb_id: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE movies SET omdb_enriched_at = ?1 WHERE imdb_id = ?2 AND omdb_enriched_at IS NULL",
            params![Timestamp::now().to_string(), imdb_id],
        )?;
        Ok(())
    }

    /// Returns IMDb IDs prioritized for TMDB enrichment (library + polarizing + top-scored unenriched movies first).
    pub fn list_movies_needing_tmdb(&self, limit: usize) -> Result<Vec<(String, Option<i64>)>> {
        let conn = self.conn()?;
        let bounded = i64::try_from(limit)
            .unwrap_or(MAX_ENRICH_LIMIT)
            .clamp(1, MAX_ENRICH_LIMIT);
        let mut stmt = conn.prepare(
            "SELECT m.imdb_id, COALESCE(m.tmdb_id, l.tmdb_id)
             FROM movies m
             LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
             WHERE m.tmdb_enriched_at IS NULL
             ORDER BY
                 CASE WHEN COALESCE(l.in_arr, 0) = 1 OR l.jellyfin_id IS NOT NULL THEN 0 ELSE 1 END ASC,
                 CASE WHEN m.critic_count >= 2 THEN 0 ELSE 1 END ASC,
                 m.composite_score DESC NULLS LAST,
                 COALESCE(m.imdb_votes, 0) DESC,
                 m.imdb_id ASC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![bounded], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Returns ALL movies in the user's library (Radarr/Scryer/Jellyfin) that still need TMDB enrichment,
    /// up to `limit` (max 10,000). Films already enriched or stamped not-found are excluded so unmatchable
    /// or recommendation-less titles never trigger infinite retry waves.
    pub fn list_library_movies_needing_tmdb(
        &self,
        limit: usize,
    ) -> Result<Vec<(String, Option<i64>)>> {
        let conn = self.conn()?;
        let bounded = i64::try_from(limit).unwrap_or(5000).clamp(1, 10_000);
        let mut stmt = conn.prepare(
            "SELECT m.imdb_id, COALESCE(m.tmdb_id, l.tmdb_id)
             FROM movies m
             JOIN library_state l ON l.imdb_id = m.imdb_id
             WHERE (COALESCE(l.in_arr, 0) = 1 OR l.jellyfin_id IS NOT NULL)
               AND m.tmdb_enriched_at IS NULL
             ORDER BY
                 COALESCE(l.watched, 0) DESC,
                 m.composite_score DESC NULLS LAST,
                 m.imdb_id ASC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![bounded], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Counts how many library movies still lack TMDB metadata (credits/keywords/posters/recommendations).
    pub fn count_library_needing_tmdb(&self) -> Result<(usize, usize)> {
        let conn = self.conn()?;
        let (total_lib, enriched_lib): (i64, i64) = conn.query_row(
            "SELECT
                COUNT(*),
                COALESCE(SUM(CASE WHEN m.tmdb_enriched_at IS NOT NULL THEN 1 ELSE 0 END), 0)
             FROM movies m
             JOIN library_state l ON l.imdb_id = m.imdb_id
             WHERE COALESCE(l.in_arr, 0) = 1 OR l.jellyfin_id IS NOT NULL",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((
            usize::try_from(enriched_lib).unwrap_or(0),
            usize::try_from(total_lib).unwrap_or(0),
        ))
    }

    /// Counts how many library movies already have OMDb ratings/awards enrichment.
    pub fn count_library_needing_omdb(&self) -> Result<(usize, usize)> {
        let conn = self.conn()?;
        let (total_lib, enriched_lib): (i64, i64) = conn.query_row(
            "SELECT
                COUNT(*),
                COALESCE(SUM(CASE WHEN m.omdb_enriched_at IS NOT NULL THEN 1 ELSE 0 END), 0)
             FROM movies m
             JOIN library_state l ON l.imdb_id = m.imdb_id
             WHERE COALESCE(l.in_arr, 0) = 1 OR l.jellyfin_id IS NOT NULL",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((
            usize::try_from(enriched_lib).unwrap_or(0),
            usize::try_from(total_lib).unwrap_or(0),
        ))
    }

    /// Lists owned/monitored library movies needing OMDb enrichment (up to 10,000 for paid full-library sync).
    pub fn list_library_movies_needing_omdb(
        &self,
        limit: usize,
        recent_refresh_days: i64,
    ) -> Result<Vec<String>> {
        let conn = self.conn()?;
        let bounded = i64::try_from(limit).unwrap_or(10_000).clamp(1, 10_000);
        let now = Timestamp::now();
        let current_year = i32::from(Offset::UTC.to_datetime(now).year());
        let recent_year_cutoff = current_year - 2;
        let stale_cutoff = now
            .checked_sub(SignedDuration::from_hours(
                recent_refresh_days.clamp(1, 3650) * 24,
            ))?
            .to_string();

        let mut stmt = conn.prepare(
            "SELECT m.imdb_id
             FROM movies m
             JOIN library_state l ON l.imdb_id = m.imdb_id
             WHERE (COALESCE(l.in_arr, 0) = 1 OR l.jellyfin_id IS NOT NULL)
               AND (
                   m.omdb_enriched_at IS NULL
                   OR (COALESCE(m.year, 0) >= ?1 AND m.omdb_enriched_at < ?2)
               )
             ORDER BY
                 CASE WHEN m.omdb_enriched_at IS NULL THEN 0 ELSE 1 END ASC,
                 COALESCE(l.watched, 0) DESC,
                 m.composite_score DESC NULLS LAST,
                 COALESCE(m.imdb_votes, 0) DESC,
                 m.imdb_id ASC
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![recent_year_cutoff, stale_cutoff, bounded], |r| {
            r.get::<_, String>(0)
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Returns IMDb IDs needing OMDb enrichment: never enriched OR recent release (< 2 years old)
    /// whose cached OMDb timestamp is older than `recent_refresh_days`.
    pub fn list_movies_needing_omdb(
        &self,
        limit: usize,
        recent_refresh_days: i64,
    ) -> Result<Vec<String>> {
        let conn = self.conn()?;
        let bounded = i64::try_from(limit)
            .unwrap_or(MAX_ENRICH_LIMIT)
            .clamp(1, MAX_ENRICH_LIMIT);
        let now = Timestamp::now();
        let current_year = i32::from(Offset::UTC.to_datetime(now).year());
        let recent_year_cutoff = current_year - 2;
        let stale_cutoff = now
            .checked_sub(SignedDuration::from_hours(
                recent_refresh_days.clamp(1, 3650) * 24,
            ))?
            .to_string();

        let mut stmt = conn.prepare(
            "SELECT m.imdb_id
             FROM movies m
             LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
             WHERE m.omdb_enriched_at IS NULL
                OR (COALESCE(m.year, 0) >= ?1 AND m.omdb_enriched_at < ?2)
             ORDER BY
                 CASE WHEN m.omdb_enriched_at IS NULL THEN 0 ELSE 1 END ASC,
                 CASE WHEN COALESCE(l.in_arr, 0) = 1 OR l.jellyfin_id IS NOT NULL THEN 0 ELSE 1 END ASC,
                 CASE WHEN m.critic_count >= 2 THEN 0 ELSE 1 END ASC,
                 m.composite_score DESC NULLS LAST,
                 COALESCE(m.imdb_votes, 0) DESC,
                 m.imdb_id ASC
             LIMIT ?3",
        )?;

        let rows = stmt.query_map(params![recent_year_cutoff, stale_cutoff, bounded], |r| {
            r.get::<_, String>(0)
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Checks whether a single movie needs OMDb fetch under the permanent-cache + <2yr refresh policy.
    pub fn needs_omdb_enrichment(&self, imdb_id: &str, recent_refresh_days: i64) -> Result<bool> {
        let conn = self.conn()?;
        let row: Option<(Option<i32>, Option<String>)> = conn
            .query_row(
                "SELECT year, omdb_enriched_at FROM movies WHERE imdb_id = ?1",
                params![imdb_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        let Some((year, enriched_at)) = row else {
            return Ok(false);
        };
        let Some(ts) = enriched_at else {
            return Ok(true);
        };

        let now = Timestamp::now();
        let current_year = i32::from(Offset::UTC.to_datetime(now).year());
        if year.unwrap_or(0) >= current_year - 2 {
            let stale_cutoff = now
                .checked_sub(SignedDuration::from_hours(
                    recent_refresh_days.clamp(1, 3650) * 24,
                ))?
                .to_string();
            return Ok(ts < stale_cutoff);
        }
        Ok(false)
    }

    pub fn get_movie_detail(
        &self,
        imdb_id: &str,
        scoring: &ScoringConfig,
        jellyfin_public_url: Option<&str>,
    ) -> Result<Option<MovieDetail>> {
        let conn = self.conn()?;
        let row = conn
            .query_row(
                "SELECT
                    m.imdb_id, m.tmdb_id, m.title, m.original_title, m.year, m.runtime_min,
                    m.genres_json, m.countries_json, m.original_lang, m.poster_path,
                    m.backdrop_path, m.overview, m.imdb_rating, m.imdb_votes,
                    m.tmdb_rating, m.tmdb_votes, m.rt_critic, m.rt_audience, m.metacritic,
                    m.critic_mean, m.critic_stddev, m.critic_iqr, m.critic_count,
                    m.tmdb_enriched_at, m.omdb_enriched_at,
                    COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
                    COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
                    l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
                    COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
                    m.tagline, m.certification, m.awards, m.box_office,
                    l.media_source AS media_source, l.media_url AS media_url,
                    l.quality_profile_id AS quality_profile_id,
                    l.quality_profile_name AS quality_profile_name,
                    l.file_edition AS file_edition,
                    l.relative_path AS relative_path
                FROM movies m
                LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
                WHERE m.imdb_id = ?1",
                params![imdb_id],
                |r| {
                    let genres_json: String = r.get(6)?;
                    let countries_json: String = r.get(7)?;
                    let imdb_rating: Option<f64> = r.get(12)?;
                    let imdb_votes: Option<i64> = r.get(13)?;
                    let tmdb_rating: Option<f64> = r.get(14)?;
                    let tmdb_votes: Option<i64> = r.get(15)?;
                    let rt_critic: Option<i32> = r.get(16)?;
                    let rt_audience: Option<i32> = r.get(17)?;
                    let metacritic: Option<i32> = r.get(18)?;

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
                        &scoring.default_weights(),
                        scoring.imdb_prior_votes,
                        scoring.tmdb_prior_votes,
                        scoring.global_mean,
                    );

                    Ok(MovieDetail {
                        imdb_id: r.get(0)?,
                        tmdb_id: r.get(1)?,
                        title: r.get(2)?,
                        original_title: r.get(3)?,
                        year: r.get(4)?,
                        runtime_min: r.get(5)?,
                        genres: serde_json::from_str(&genres_json).unwrap_or_default(),
                        countries: serde_json::from_str(&countries_json).unwrap_or_default(),
                        original_lang: r.get(8)?,
                        poster_path: r.get(9)?,
                        backdrop_path: r.get(10)?,
                        overview: r.get(11)?,
                        tagline: r.get(37)?,
                        certification: r.get(38)?,
                        awards: r.get(39)?,
                        box_office: r.get(40)?,
                        imdb_rating,
                        imdb_votes,
                        tmdb_rating,
                        tmdb_votes,
                        rt_critic,
                        rt_audience,
                        metacritic,
                        composite_score: breakdown
                            .as_ref()
                            .map(|b| (b.composite * 10.0).round() / 10.0),
                        source_count: breakdown.as_ref().map_or(0, |b| b.source_count),
                        critic_mean: r.get(19)?,
                        critic_stddev: r.get(20)?,
                        critic_iqr: r.get(21)?,
                        critic_count: r.get(22)?,
                        tmdb_enriched_at: r.get(23)?,
                        omdb_enriched_at: r.get(24)?,
                        credits: Vec::new(),
                        keywords: Vec::new(),
                        library: LibraryInfo::from_row_at(r, 25, jellyfin_public_url)?,
                        transfer: None,
                    })
                },
            )
            .optional()?;

        let Some(mut detail) = row else {
            return Ok(None);
        };

        let mut credits_stmt = conn.prepare(
            "SELECT mc.tmdb_person_id, p.name, mc.role, mc.billing_order, p.profile_path
             FROM movie_credits mc
             JOIN people p ON p.tmdb_person_id = mc.tmdb_person_id
             WHERE mc.imdb_id = ?1
             ORDER BY
                 CASE mc.role
                     WHEN 'director' THEN 0
                     WHEN 'cinematographer' THEN 1
                     WHEN 'composer' THEN 2
                     WHEN 'writer' THEN 3
                     WHEN 'editor' THEN 4
                     ELSE 5
                 END,
                 mc.billing_order ASC,
                 mc.tmdb_person_id ASC",
        )?;
        let credits_rows = credits_stmt.query_map(params![imdb_id], |r| {
            Ok(MovieCreditView {
                tmdb_person_id: r.get(0)?,
                name: r.get(1)?,
                role: r.get(2)?,
                billing_order: r.get(3)?,
                profile_path: r.get(4)?,
            })
        })?;
        for c in credits_rows {
            detail.credits.push(c?);
        }

        let mut kw_stmt = conn.prepare(
            "SELECT keyword_id, keyword_name
             FROM movie_keywords
             WHERE imdb_id = ?1
             ORDER BY keyword_name ASC, keyword_id ASC",
        )?;
        let kw_rows = kw_stmt.query_map(params![imdb_id], |r| {
            Ok(MovieKeywordView {
                keyword_id: r.get(0)?,
                keyword_name: r.get(1)?,
            })
        })?;
        for k in kw_rows {
            detail.keywords.push(k?);
        }

        drop(kw_stmt);
        drop(credits_stmt);
        drop(conn);
        detail.transfer = self.get_transfer_guide(&detail.imdb_id)?;

        Ok(Some(detail))
    }

    pub fn lookup_tmdb_id(&self, imdb_id: &str) -> Result<Option<i64>> {
        let conn = self.conn()?;
        let tmdb_id = conn
            .query_row(
                "SELECT COALESCE(m.tmdb_id, l.tmdb_id)
                 FROM movies m
                 LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
                 WHERE m.imdb_id = ?1",
                params![imdb_id],
                |r| r.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten();
        Ok(tmdb_id)
    }

    /// Immediately marks a grabbed movie as monitored (with its applied Quality Profile)
    /// in local `library_state` for instant UI and audit accuracy.
    #[allow(clippy::too_many_arguments)]
    pub fn mark_arr_grabbed(
        &self,
        imdb_id: &str,
        tmdb_id: Option<i64>,
        arr_source: &str,
        arr_id: &str,
        monitored: bool,
        quality_profile_id: Option<&str>,
        quality_profile_name: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn()?;
        let now = Timestamp::now().to_string();
        conn.execute(
            "INSERT INTO library_state (
                imdb_id, tmdb_id, in_arr, arr_source, arr_id,
                monitored, has_file, is_downloading,
                quality_profile_id, quality_profile_name, synced_at
            ) VALUES (?1, ?2, 1, ?3, ?4, ?5, 0, 0, ?6, ?7, ?8)
            ON CONFLICT(imdb_id) DO UPDATE SET
                tmdb_id = COALESCE(excluded.tmdb_id, library_state.tmdb_id),
                in_arr = 1,
                arr_source = excluded.arr_source,
                arr_id = excluded.arr_id,
                monitored = excluded.monitored,
                quality_profile_id = COALESCE(excluded.quality_profile_id, library_state.quality_profile_id),
                quality_profile_name = COALESCE(excluded.quality_profile_name, library_state.quality_profile_name),
                synced_at = excluded.synced_at",
            params![
                imdb_id,
                tmdb_id,
                arr_source,
                arr_id,
                i64::from(monitored),
                quality_profile_id,
                quality_profile_name,
                now
            ],
        )?;
        drop(conn);
        self.bump_library();
        Ok(())
    }
}

fn recompute_movie_composite_in_tx(
    conn: &rusqlite::Connection,
    imdb_id: &str,
    scoring: &ScoringConfig,
) -> Result<()> {
    let row: Option<MovieScores> = conn
        .query_row(
            "SELECT imdb_rating, imdb_votes, tmdb_rating, tmdb_votes, metacritic, rt_critic, rt_audience
             FROM movies WHERE imdb_id = ?1",
            params![imdb_id],
            |r| {
                Ok(MovieScores {
                    imdb_rating: r.get(0)?,
                    imdb_votes: r.get(1)?,
                    tmdb_rating: r.get(2)?,
                    tmdb_votes: r.get(3)?,
                    metacritic: r.get(4)?,
                    rt_critic: r.get(5)?,
                    rt_audience: r.get(6)?,
                })
            },
        )
        .optional()?;

    if let Some(scores) = row {
        let score = compute_composite_score(
            &scores,
            &scoring.default_weights(),
            scoring.imdb_prior_votes,
            scoring.tmdb_prior_votes,
            scoring.global_mean,
        )
        .map(|b| b.composite);
        conn.execute(
            "UPDATE movies SET composite_score = ?1 WHERE imdb_id = ?2",
            params![score, imdb_id],
        )?;
    }
    Ok(())
}

fn refresh_single_fts_in_tx(conn: &rusqlite::Connection, imdb_id: &str) -> Result<()> {
    // O(log N) rowid-based delete using movies.rowid instead of scanning UNINDEXED imdb_id
    conn.execute(
        "DELETE FROM movies_fts WHERE rowid = (SELECT rowid FROM movies WHERE imdb_id = ?1)",
        params![imdb_id],
    )?;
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
         FROM movies m
         WHERE m.imdb_id = ?1",
        params![imdb_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::movies::ImdbMovieInput;

    #[test]
    fn needs_omdb_enrichment_handles_extreme_days_and_fts_updates_on_enrichment() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();

        db.bulk_upsert_imdb_movies(
            &[ImdbMovieInput {
                imdb_id: "tt1856101".into(),
                title: "Blade Runner 2049".into(),
                original_title: None,
                year: Some(2017),
                runtime_min: Some(164),
                genres: vec!["Sci-Fi".into()],
                imdb_rating: 8.0,
                imdb_votes: 680_000,
            }],
            &scoring,
        )
        .unwrap();

        db.save_tmdb_enrichment(
            &TmdbEnrichmentInput {
                imdb_id: "tt1856101".into(),
                tmdb_id: 335984,
                title: Some("Blade Runner 2049".into()),
                original_title: None,
                year: Some(2017),
                runtime_min: Some(164),
                genres: vec!["Sci-Fi".into()],
                countries: vec!["US".into()],
                original_lang: Some("en".into()),
                poster_path: None,
                backdrop_path: None,
                overview: None,
                tagline: None,
                tmdb_collection_id: None,
                tmdb_collection_name: None,
                tmdb_collection_poster: None,
                tmdb_rating: Some(7.6),
                tmdb_votes: Some(13_000),
                credits: vec![CreditInput {
                    person: PersonInput {
                        tmdb_person_id: 153,
                        imdb_nconst: None,
                        name: "Roger Deakins".into(),
                        profile_path: None,
                    },
                    role: "cinematographer".into(),
                    billing_order: 1,
                }],
                keywords: vec![],
                recommended_tmdb_ids: vec![],
            },
            &scoring,
        )
        .unwrap();

        // FTS5 search must now match credited cinematographer
        let conn = db.conn().unwrap();
        let found: String = conn
            .query_row(
                "SELECT imdb_id FROM movies_fts WHERE movies_fts MATCH '\"Roger\"* AND \"Deakins\"*'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(found, "tt1856101");
        drop(conn);

        // Extreme refresh days must never panic
        assert!(db.needs_omdb_enrichment("tt1856101", i64::MAX).unwrap());
        db.stamp_omdb_not_found("tt1856101").unwrap();
        assert!(!db.needs_omdb_enrichment("tt1856101", i64::MAX).unwrap());
    }

    #[test]
    fn stamp_tmdb_not_found_and_empty_links_do_not_requeue_library_tmdb() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();

        db.bulk_upsert_imdb_movies(
            &[
                crate::db::movies::ImdbMovieInput {
                    imdb_id: "tt9000001".into(),
                    title: "No TMDB Match".into(),
                    original_title: None,
                    year: Some(2024),
                    runtime_min: Some(90),
                    genres: vec!["Drama".into()],
                    imdb_rating: 7.1,
                    imdb_votes: 800,
                },
                crate::db::movies::ImdbMovieInput {
                    imdb_id: "tt9000002".into(),
                    title: "Zero TMDB Recs".into(),
                    original_title: None,
                    year: Some(2024),
                    runtime_min: Some(95),
                    genres: vec!["Drama".into()],
                    imdb_rating: 7.4,
                    imdb_votes: 900,
                },
            ],
            &scoring,
        )
        .unwrap();

        let conn = db.conn().unwrap();
        conn.execute(
            "INSERT INTO library_state (imdb_id, in_arr, has_file, synced_at) VALUES ('tt9000001', 1, 1, '2026-12-17T00:00:00Z'), ('tt9000002', 1, 1, '2026-12-17T00:00:00Z')",
            [],
        )
        .unwrap();
        drop(conn);

        assert_eq!(db.list_library_movies_needing_tmdb(10).unwrap().len(), 2);

        // 1. Stamping a TMDB 404 / no-match must permanently remove it from library TMDB queue.
        db.stamp_tmdb_not_found("tt9000001").unwrap();
        // 2. Saving a valid TMDB match with zero recommendations must also remove it permanently.
        db.save_tmdb_enrichment(
            &TmdbEnrichmentInput {
                imdb_id: "tt9000002".into(),
                tmdb_id: 999999,
                title: Some("Zero TMDB Recs".into()),
                original_title: None,
                year: Some(2024),
                runtime_min: Some(95),
                genres: vec!["Drama".into()],
                countries: vec!["US".into()],
                original_lang: Some("en".into()),
                poster_path: None,
                backdrop_path: None,
                overview: None,
                tagline: None,
                tmdb_collection_id: None,
                tmdb_collection_name: None,
                tmdb_collection_poster: None,
                tmdb_rating: Some(7.0),
                tmdb_votes: Some(10),
                credits: vec![],
                keywords: vec![],
                recommended_tmdb_ids: vec![],
            },
            &scoring,
        )
        .unwrap();

        assert!(db.list_library_movies_needing_tmdb(10).unwrap().is_empty());
    }
}
