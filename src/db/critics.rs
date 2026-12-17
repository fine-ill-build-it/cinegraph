// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, bail};
use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::db::Database;
use crate::db::movies::LibraryInfo;
use crate::engine::calibration::compute_distribution_stats;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CriticInput {
    pub critic_id: String,
    pub name: String,
    pub publication: Option<String>,
    pub feed_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CriticReviewInput {
    pub critic_id: String,
    pub imdb_id: String,
    pub score_0_100: f64,
    pub original_grade: Option<String>,
    pub review_url: Option<String>,
    pub published_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CriticRow {
    pub critic_id: String,
    pub name: String,
    pub publication: Option<String>,
    pub feed_url: Option<String>,
    pub scored_count: i64,
    pub mean_score: f64,
    pub stddev_score: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CriticReviewRow {
    pub critic_id: String,
    pub imdb_id: String,
    pub score_0_100: f64,
    pub original_grade: Option<String>,
    pub review_url: Option<String>,
    pub published_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UserRatingRow {
    pub imdb_id: String,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub score_0_100: Option<f64>,
    pub skipped: bool,
    pub source: String,
    pub rated_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct OutlierMovieRow {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub runtime_min: Option<i32>,
    pub genres: Vec<String>,
    pub director: Option<String>,
    pub poster_path: Option<String>,
    pub overview: Option<String>,
    pub imdb_rating: Option<f64>,
    pub critic_mean: f64,
    pub critic_stddev: f64,
    pub critic_iqr: f64,
    pub critic_count: i64,
    pub polarization: f64,
    pub watched: bool,
    pub in_library: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnseenOutlierItem {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub runtime_min: Option<i32>,
    pub genres: Vec<String>,
    pub poster_path: Option<String>,
    pub imdb_rating: Option<f64>,
    pub critic_count: i64,
    pub polarization: f64,
    pub library: LibraryInfo,
}

#[derive(Debug, Clone, Serialize)]
pub struct CalibrationPoolCounts {
    pub watched: usize,
    pub library: usize,
    pub all: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutlierTier {
    JellyfinWatched,
    InLibrary,
    Global,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct AutoPullRuleSpec {
    pub min_predicted_score: f64,
    pub min_matched_critics: usize,
    pub min_critic_score: f64,
    pub min_year: Option<i32>,
    pub genres: Vec<String>,
    pub only_not_in_library: bool,
    pub max_grabs_per_run: usize,
}

impl Default for AutoPullRuleSpec {
    fn default() -> Self {
        Self {
            min_predicted_score: 82.0,
            min_matched_critics: 2,
            min_critic_score: 80.0,
            min_year: None,
            genres: Vec::new(),
            only_not_in_library: true,
            max_grabs_per_run: 5,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AutoPullRuleRow {
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    pub rule: AutoPullRuleSpec,
    pub last_run_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CriticImportSummary {
    pub critics_upserted: usize,
    pub reviews_upserted: usize,
    pub reviews_skipped_unknown_movie: usize,
    pub reviews_skipped_unknown_critic: usize,
    pub movies_stats_updated: usize,
}

impl Database {
    /// Bulk imports critics + scored reviews (only for known critics & movies present in `movies`),
    /// skipping non-finite scores, then recomputes critic mean/stddev and per-movie outlier stats.
    pub fn import_critic_corpus(
        &self,
        critics: &[CriticInput],
        reviews: &[CriticReviewInput],
    ) -> Result<CriticImportSummary> {
        let mut conn = self.conn()?;
        let tx = conn
            .transaction()
            .context("failed to begin critic import tx")?;

        let mut known_critics: HashSet<String> = HashSet::new();
        {
            let mut stmt = tx.prepare("SELECT critic_id FROM critics")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for r in rows {
                known_critics.insert(r?);
            }
        }

        {
            let mut upsert_critic = tx.prepare_cached(
                "INSERT INTO critics (critic_id, name, publication, feed_url)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(critic_id) DO UPDATE SET
                     name = excluded.name,
                     publication = COALESCE(excluded.publication, critics.publication),
                     feed_url = COALESCE(excluded.feed_url, critics.feed_url)",
            )?;

            for c in critics {
                let cid = c.critic_id.trim();
                if cid.is_empty() || c.name.trim().is_empty() {
                    continue;
                }
                upsert_critic.execute(params![cid, c.name.trim(), c.publication, c.feed_url])?;
                known_critics.insert(cid.to_string());
            }
        }

        let mut reviews_upserted = 0usize;
        let mut reviews_skipped_unknown_movie = 0usize;
        let mut reviews_skipped_unknown_critic = 0usize;

        {
            let mut movie_exists =
                tx.prepare_cached("SELECT EXISTS(SELECT 1 FROM movies WHERE imdb_id = ?1)")?;
            let mut upsert_review = tx.prepare_cached(
                "INSERT INTO critic_reviews (
                    critic_id, imdb_id, score_0_100, original_grade, review_url, published_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(critic_id, imdb_id) DO UPDATE SET
                     score_0_100 = excluded.score_0_100,
                     original_grade = COALESCE(excluded.original_grade, critic_reviews.original_grade),
                     review_url = COALESCE(excluded.review_url, critic_reviews.review_url),
                     published_at = COALESCE(excluded.published_at, critic_reviews.published_at)",
            )?;

            for r in reviews {
                if !r.score_0_100.is_finite() {
                    continue;
                }
                if !known_critics.contains(r.critic_id.trim()) {
                    reviews_skipped_unknown_critic += 1;
                    continue;
                }
                let exists: bool = movie_exists.query_row(params![r.imdb_id], |row| row.get(0))?;
                if !exists {
                    reviews_skipped_unknown_movie += 1;
                    continue;
                }
                let score = r.score_0_100.clamp(0.0, 100.0);
                upsert_review.execute(params![
                    r.critic_id.trim(),
                    r.imdb_id,
                    score,
                    r.original_grade,
                    r.review_url,
                    r.published_at,
                ])?;
                reviews_upserted += 1;
            }
        }

        let movies_stats_updated = recompute_critic_and_movie_stats_in_tx(&tx)?;
        tx.commit().context("failed to commit critic import tx")?;
        drop(conn);
        self.bump_critics();

        Ok(CriticImportSummary {
            critics_upserted: critics.len(),
            reviews_upserted,
            reviews_skipped_unknown_movie,
            reviews_skipped_unknown_critic,
            movies_stats_updated,
        })
    }

    pub fn load_all_critics(&self) -> Result<Vec<CriticRow>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT critic_id, name, publication, feed_url, scored_count,
                    COALESCE(mean_score, 70.0), COALESCE(stddev_score, 10.0)
             FROM critics
             ORDER BY scored_count DESC, name ASC, critic_id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(CriticRow {
                critic_id: r.get(0)?,
                name: r.get(1)?,
                publication: r.get(2)?,
                feed_url: r.get(3)?,
                scored_count: r.get(4)?,
                mean_score: r.get(5)?,
                stddev_score: r.get(6)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn load_all_critic_reviews(&self) -> Result<Vec<CriticReviewRow>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT critic_id, imdb_id, score_0_100, original_grade, review_url, published_at
             FROM critic_reviews
             ORDER BY imdb_id ASC, critic_id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(CriticReviewRow {
                critic_id: r.get(0)?,
                imdb_id: r.get(1)?,
                score_0_100: r.get(2)?,
                original_grade: r.get(3)?,
                review_url: r.get(4)?,
                published_at: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn save_user_rating(&self, imdb_id: &str, score_0_100: f64, source: &str) -> Result<()> {
        if !score_0_100.is_finite() {
            bail!("score_0_100 must be a finite number");
        }
        let conn = self.conn()?;
        let now = Timestamp::now().to_string();
        let src = match source {
            "quiz" | "jellyfin" | "letterboxd" | "manual" => source,
            _ => "manual",
        };
        conn.execute(
            "INSERT INTO user_ratings (imdb_id, score_0_100, skipped, source, rated_at)
             VALUES (?1, ?2, 0, ?3, ?4)
             ON CONFLICT(imdb_id) DO UPDATE SET
                 score_0_100 = excluded.score_0_100,
                 skipped = 0,
                 source = excluded.source,
                 rated_at = excluded.rated_at",
            params![imdb_id, score_0_100.clamp(0.0, 100.0), src, now],
        )
        .with_context(|| format!("failed to save user rating for {imdb_id}"))?;
        drop(conn);
        self.bump_critics();
        Ok(())
    }

    pub fn skip_user_movie(&self, imdb_id: &str) -> Result<()> {
        let conn = self.conn()?;
        let now = Timestamp::now().to_string();
        conn.execute(
            "INSERT INTO user_ratings (imdb_id, score_0_100, skipped, source, rated_at)
             VALUES (?1, NULL, 1, 'quiz', ?2)
             ON CONFLICT(imdb_id) DO UPDATE SET
                 skipped = 1,
                 rated_at = excluded.rated_at",
            params![imdb_id, now],
        )
        .with_context(|| format!("failed to skip movie {imdb_id}"))?;
        drop(conn);
        self.bump_critics();
        Ok(())
    }

    pub fn list_user_ratings(&self) -> Result<Vec<UserRatingRow>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT ur.imdb_id, m.title, m.year, ur.score_0_100, ur.skipped, ur.source, ur.rated_at
             FROM user_ratings ur
             LEFT JOIN movies m ON m.imdb_id = ur.imdb_id
             ORDER BY ur.rated_at DESC, ur.imdb_id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(UserRatingRow {
                imdb_id: r.get(0)?,
                title: r.get(1)?,
                year: r.get(2)?,
                score_0_100: r.get(3)?,
                skipped: r.get::<_, i64>(4)? != 0,
                source: r.get(5)?,
                rated_at: r.get(6)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_outlier_movies(
        &self,
        min_critic_count: i64,
        limit: usize,
    ) -> Result<Vec<OutlierMovieRow>> {
        let conn = self.conn()?;
        let bounded = i64::try_from(limit).unwrap_or(250).clamp(1, 500);
        let mut stmt = conn.prepare(
            "SELECT
                m.imdb_id, m.tmdb_id, m.title, m.year, m.runtime_min, m.genres_json,
                (SELECT p.name FROM movie_credits mc
                 JOIN people p ON p.tmdb_person_id = mc.tmdb_person_id
                 WHERE mc.imdb_id = m.imdb_id AND mc.role = 'director'
                 ORDER BY mc.billing_order ASC LIMIT 1),
                m.poster_path, m.overview, m.imdb_rating,
                COALESCE(m.critic_mean, m.composite_score, m.imdb_rating * 10.0, 70.0),
                COALESCE(m.critic_stddev, 0.0),
                COALESCE(m.critic_iqr, 0.0),
                m.critic_count,
                (0.6 * COALESCE(m.critic_stddev, 0.0) + 0.4 * COALESCE(m.critic_iqr, 0.0)) AS pol,
                COALESCE(l.watched, 0),
                CASE WHEN COALESCE(l.in_arr, 0) = 1 OR l.jellyfin_id IS NOT NULL THEN 1 ELSE 0 END
             FROM movies m
             LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
             WHERE m.critic_count >= ?1
               AND m.critic_stddev IS NOT NULL
               AND m.critic_iqr IS NOT NULL
             ORDER BY pol DESC, m.critic_count DESC, m.imdb_id ASC
             LIMIT ?2",
        )?;

        let rows = stmt.query_map(
            params![min_critic_count.max(1), bounded],
            decode_outlier_row,
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Queries unrated, non-skipped polarizing outlier movies directly within the specified
    /// Watched-First tier (`JellyfinWatched`, `InLibrary`, or `Global`) in SQL so Watched/Library
    /// candidates are never starved behind a global top-N cutoff.
    pub fn list_unrated_outlier_movies(
        &self,
        tier: OutlierTier,
        min_critic_count: i64,
        limit: usize,
    ) -> Result<Vec<OutlierMovieRow>> {
        let conn = self.conn()?;
        let bounded = i64::try_from(limit).unwrap_or(200).clamp(1, 500);
        let tier_clause = match tier {
            OutlierTier::JellyfinWatched => "AND COALESCE(l.watched, 0) = 1",
            OutlierTier::InLibrary => {
                "AND (COALESCE(l.in_arr, 0) = 1 OR l.jellyfin_id IS NOT NULL)"
            }
            OutlierTier::Global => "",
        };

        let sql = format!(
            "SELECT
                m.imdb_id, m.tmdb_id, m.title, m.year, m.runtime_min, m.genres_json,
                (SELECT p.name FROM movie_credits mc
                 JOIN people p ON p.tmdb_person_id = mc.tmdb_person_id
                 WHERE mc.imdb_id = m.imdb_id AND mc.role = 'director'
                 ORDER BY mc.billing_order ASC LIMIT 1),
                m.poster_path, m.overview, m.imdb_rating,
                COALESCE(m.critic_mean, m.composite_score, m.imdb_rating * 10.0, 70.0),
                COALESCE(m.critic_stddev, 0.0),
                COALESCE(m.critic_iqr, 0.0),
                m.critic_count,
                (0.6 * COALESCE(m.critic_stddev, 0.0) + 0.4 * COALESCE(m.critic_iqr, 0.0)) AS pol,
                COALESCE(l.watched, 0),
                CASE WHEN COALESCE(l.in_arr, 0) = 1 OR l.jellyfin_id IS NOT NULL THEN 1 ELSE 0 END
             FROM movies m
             LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
             LEFT JOIN user_ratings ur ON ur.imdb_id = m.imdb_id
             WHERE m.critic_count >= ?1
               AND m.critic_stddev IS NOT NULL
               AND m.critic_iqr IS NOT NULL
               AND ur.imdb_id IS NULL
               {tier_clause}
             ORDER BY pol DESC, m.critic_count DESC, m.imdb_id ASC
             LIMIT ?2"
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params![min_critic_count.max(1), bounded],
            decode_outlier_row,
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Fallback for the `Watched` calibration pool when a user's watched history predates the
    /// recent ~50-entry Letterboxd RSS diary window: returns unrated watched films ranked by real
    /// critic-vs-audience divergence (RT Critic / Metacritic vs RT Audience / IMDb) and critic overlap.
    pub fn list_unrated_watched_divergence_movies(
        &self,
        limit: usize,
    ) -> Result<Vec<OutlierMovieRow>> {
        let conn = self.conn()?;
        let bounded = i64::try_from(limit).unwrap_or(60).clamp(1, 200);
        let mut stmt = conn.prepare(
            "SELECT
                m.imdb_id, m.tmdb_id, m.title, m.year, m.runtime_min, m.genres_json,
                (SELECT p.name FROM movie_credits mc
                 JOIN people p ON p.tmdb_person_id = mc.tmdb_person_id
                 WHERE mc.imdb_id = m.imdb_id AND mc.role = 'director'
                 ORDER BY mc.billing_order ASC LIMIT 1),
                m.poster_path, m.overview, m.imdb_rating,
                COALESCE(m.critic_mean, m.composite_score, m.imdb_rating * 10.0, 70.0),
                COALESCE(m.critic_stddev, 0.0),
                COALESCE(m.critic_iqr, 0.0),
                m.critic_count,
                CASE
                    WHEN m.critic_stddev IS NOT NULL AND m.critic_iqr IS NOT NULL
                        THEN (0.6 * m.critic_stddev + 0.4 * m.critic_iqr)
                    ELSE ABS(
                        COALESCE(CAST(m.rt_critic AS REAL), CAST(m.metacritic AS REAL), m.imdb_rating * 10.0, 70.0)
                        - COALESCE(CAST(m.rt_audience AS REAL), m.imdb_rating * 10.0, 70.0)
                    )
                END AS pol,
                1 AS watched_flag,
                1 AS in_lib_flag
             FROM movies m
             JOIN library_state l ON l.imdb_id = m.imdb_id AND COALESCE(l.watched, 0) = 1
             LEFT JOIN user_ratings ur ON ur.imdb_id = m.imdb_id
             WHERE ur.imdb_id IS NULL
             ORDER BY
                (CASE WHEN m.critic_count >= 1 THEN 1 ELSE 0 END) DESC,
                pol DESC,
                COALESCE(m.imdb_votes, 0) DESC,
                m.imdb_id ASC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![bounded], decode_outlier_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn count_unrated_outliers_by_pool(
        &self,
        min_critic_count: i64,
    ) -> Result<CalibrationPoolCounts> {
        let conn = self.conn()?;
        let min_c = min_critic_count.max(2);
        let (watched_critics, library, all): (i64, i64, i64) = conn.query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN COALESCE(l.watched, 0) = 1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN COALESCE(l.in_arr, 0) = 1 OR l.jellyfin_id IS NOT NULL THEN 1 ELSE 0 END), 0),
                COUNT(*)
             FROM movies m
             LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
             LEFT JOIN user_ratings ur ON ur.imdb_id = m.imdb_id
             WHERE m.critic_count >= ?1
               AND m.critic_stddev IS NOT NULL
               AND m.critic_iqr IS NOT NULL
               AND ur.imdb_id IS NULL",
            params![min_c],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let watched = if watched_critics > 0 {
            watched_critics
        } else {
            conn.query_row(
                "SELECT COUNT(*)
                 FROM movies m
                 JOIN library_state l ON l.imdb_id = m.imdb_id AND COALESCE(l.watched, 0) = 1
                 LEFT JOIN user_ratings ur ON ur.imdb_id = m.imdb_id
                 WHERE ur.imdb_id IS NULL",
                [],
                |r| r.get(0),
            )?
        };
        Ok(CalibrationPoolCounts {
            watched: usize::try_from(watched).unwrap_or(0),
            library: usize::try_from(library).unwrap_or(0),
            all: usize::try_from(all).unwrap_or(0),
        })
    }

    /// Returns high-polarization films the user has not watched or rated yet, with live library overlay.
    pub fn list_unseen_polarizing_outliers(
        &self,
        min_critic_count: i64,
        limit: usize,
        jellyfin_public_url: Option<&str>,
    ) -> Result<Vec<UnseenOutlierItem>> {
        let conn = self.conn()?;
        let bounded = i64::try_from(limit).unwrap_or(12).clamp(1, 40);
        let jf_base = jellyfin_public_url.map(|u| u.trim_end_matches('/').to_string());
        let mut stmt = conn.prepare(
            "SELECT
                m.imdb_id, m.tmdb_id, m.title, m.year, m.runtime_min, m.genres_json,
                m.poster_path, m.imdb_rating, m.critic_count,
                (0.6 * COALESCE(m.critic_stddev, 0.0) + 0.4 * COALESCE(m.critic_iqr, 0.0)) AS pol,
                COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
                COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
                l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
                COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
                l.media_source AS media_source, l.media_url AS media_url
             FROM movies m
             LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
             LEFT JOIN user_ratings ur ON ur.imdb_id = m.imdb_id
             WHERE m.critic_count >= ?1
               AND m.critic_stddev IS NOT NULL
               AND m.critic_iqr IS NOT NULL
               AND COALESCE(l.watched, 0) = 0
               AND (ur.imdb_id IS NULL OR ur.skipped = 1)
             ORDER BY pol DESC, m.critic_count DESC, COALESCE(m.imdb_votes, 0) DESC, m.imdb_id ASC
             LIMIT ?2",
        )?;

        let rows = stmt.query_map(params![min_critic_count.max(2), bounded], |r| {
            let genres_json: String = r.get(5)?;
            Ok(UnseenOutlierItem {
                imdb_id: r.get(0)?,
                tmdb_id: r.get(1)?,
                title: r.get(2)?,
                year: r.get(3)?,
                runtime_min: r.get(4)?,
                genres: serde_json::from_str(&genres_json).unwrap_or_default(),
                poster_path: r.get(6)?,
                imdb_rating: r.get(7)?,
                critic_count: r.get(8)?,
                polarization: ((r.get::<_, f64>(9)?) * 100.0).round() / 100.0,
                library: LibraryInfo::from_row_at(r, 10, jf_base.as_deref())?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Finds an IMDb ID by TMDB movie ID.
    pub fn find_movie_by_tmdb_id(&self, tmdb_id: i64) -> Result<Option<String>> {
        let conn = self.conn()?;
        let found = conn
            .query_row(
                "SELECT imdb_id FROM movies WHERE tmdb_id = ?1 LIMIT 1",
                params![tmdb_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found)
    }

    /// Finds an IMDb ID by case-insensitive title / original_title (and optional year within +/- 1 year).
    pub fn find_movie_by_title(&self, title: &str, year: Option<i32>) -> Result<Option<String>> {
        let conn = self.conn()?;
        let normalized = title
            .trim()
            .replace(['\u{2018}', '\u{2019}'], "'")
            .replace(['\u{201C}', '\u{201D}'], "\"")
            .replace('\u{2013}', "-");
        if normalized.is_empty() {
            return Ok(None);
        }
        let found = if let Some(y) = year {
            conn.query_row(
                "SELECT imdb_id FROM movies
                 WHERE (lower(title) = lower(?1) OR lower(COALESCE(original_title, '')) = lower(?1))
                   AND ABS(COALESCE(year, 0) - ?2) <= 1
                 ORDER BY COALESCE(imdb_votes, 0) DESC, imdb_id ASC
                 LIMIT 1",
                params![normalized, y],
                |r| r.get(0),
            )
            .optional()?
        } else {
            conn.query_row(
                "SELECT imdb_id FROM movies
                 WHERE lower(title) = lower(?1) OR lower(COALESCE(original_title, '')) = lower(?1)
                 ORDER BY COALESCE(imdb_votes, 0) DESC, imdb_id ASC
                 LIMIT 1",
                params![normalized],
                |r| r.get(0),
            )
            .optional()?
        };
        Ok(found)
    }

    /// Imports Jellyfin Favorites as positive user calibration ratings (92/100) without overwriting
    /// existing quiz or manual ratings.
    pub fn import_jellyfin_favorites_as_ratings(&self) -> Result<usize> {
        let conn = self.conn()?;
        let now = Timestamp::now().to_string();
        let inserted = conn.execute(
            "INSERT INTO user_ratings (imdb_id, score_0_100, skipped, source, rated_at)
             SELECT l.imdb_id, 92.0, 0, 'jellyfin', ?1
             FROM library_state l
             JOIN movies m ON m.imdb_id = l.imdb_id
             WHERE l.jellyfin_favorite = 1
             ON CONFLICT(imdb_id) DO NOTHING",
            params![now],
        )?;
        drop(conn);
        if inserted > 0 {
            self.bump_critics();
        }
        Ok(inserted)
    }

    pub fn get_muted_critics(&self) -> Result<HashSet<String>> {
        let raw = self.get_meta("muted_critics_json")?;
        Ok(raw
            .and_then(|s| serde_json::from_str::<HashSet<String>>(&s).ok())
            .unwrap_or_default())
    }

    pub fn set_critic_muted(&self, critic_id: &str, muted: bool) -> Result<()> {
        let mut set = self.get_muted_critics()?;
        if muted {
            set.insert(critic_id.trim().to_string());
        } else {
            set.remove(critic_id.trim());
        }
        self.set_meta("muted_critics_json", &serde_json::to_string(&set)?)?;
        self.bump_critics();
        Ok(())
    }

    pub fn get_disabled_registry_critics(&self) -> Result<HashSet<String>> {
        let raw = self.get_meta("disabled_critics_json")?;
        Ok(raw
            .and_then(|s| serde_json::from_str::<HashSet<String>>(&s).ok())
            .unwrap_or_default())
    }

    pub fn set_registry_critic_enabled(&self, critic_id: &str, enabled: bool) -> Result<()> {
        let mut disabled = self.get_disabled_registry_critics()?;
        if enabled {
            disabled.remove(critic_id.trim());
        } else {
            disabled.insert(critic_id.trim().to_string());
        }
        self.set_meta("disabled_critics_json", &serde_json::to_string(&disabled)?)?;
        Ok(())
    }

    pub fn list_auto_pull_rules(&self) -> Result<Vec<AutoPullRuleRow>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, enabled, rule_json, last_run_at
             FROM auto_pull_rules
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let raw: String = r.get(3)?;
            let rule: AutoPullRuleSpec = serde_json::from_str(&raw).unwrap_or_default();
            Ok(AutoPullRuleRow {
                id: r.get(0)?,
                name: r.get(1)?,
                enabled: r.get::<_, i64>(2)? != 0,
                rule,
                last_run_at: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn create_auto_pull_rule(
        &self,
        name: &str,
        enabled: bool,
        rule: &AutoPullRuleSpec,
    ) -> Result<AutoPullRuleRow> {
        let conn = self.conn()?;
        let rule_json = serde_json::to_string(rule)?;
        conn.execute(
            "INSERT INTO auto_pull_rules (name, enabled, rule_json) VALUES (?1, ?2, ?3)",
            params![name, i64::from(enabled), rule_json],
        )?;
        let id = conn.last_insert_rowid();
        Ok(AutoPullRuleRow {
            id,
            name: name.to_string(),
            enabled,
            rule: rule.clone(),
            last_run_at: None,
        })
    }

    pub fn delete_auto_pull_rule(&self, id: i64) -> Result<bool> {
        let conn = self.conn()?;
        let changed = conn.execute("DELETE FROM auto_pull_rules WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    pub fn mark_auto_pull_rule_run(&self, id: i64) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE auto_pull_rules SET last_run_at = ?1 WHERE id = ?2",
            params![Timestamp::now().to_string(), id],
        )?;
        Ok(())
    }
}

fn decode_outlier_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<OutlierMovieRow> {
    let genres_json: String = r.get(5)?;
    Ok(OutlierMovieRow {
        imdb_id: r.get(0)?,
        tmdb_id: r.get(1)?,
        title: r.get(2)?,
        year: r.get(3)?,
        runtime_min: r.get(4)?,
        genres: serde_json::from_str(&genres_json).unwrap_or_default(),
        director: r.get(6)?,
        poster_path: r.get(7)?,
        overview: r.get(8)?,
        imdb_rating: r.get(9)?,
        critic_mean: r.get(10)?,
        critic_stddev: r.get(11)?,
        critic_iqr: r.get(12)?,
        critic_count: r.get(13)?,
        polarization: ((r.get::<_, f64>(14)?) * 100.0).round() / 100.0,
        watched: r.get::<_, i64>(15)? != 0,
        in_library: r.get::<_, i64>(16)? != 0,
    })
}

fn recompute_critic_and_movie_stats_in_tx(conn: &rusqlite::Connection) -> Result<usize> {
    let mut by_critic: HashMap<String, Vec<f64>> = HashMap::new();
    let mut by_movie: HashMap<String, Vec<f64>> = HashMap::new();

    {
        let mut stmt =
            conn.prepare("SELECT critic_id, imdb_id, score_0_100 FROM critic_reviews")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, f64>(2)?,
            ))
        })?;
        for row in rows {
            let (cid, imdb_id, score) = row?;
            by_critic.entry(cid).or_default().push(score);
            by_movie.entry(imdb_id).or_default().push(score);
        }
    }

    {
        let mut update_critic = conn.prepare_cached(
            "UPDATE critics SET scored_count = ?1, mean_score = ?2, stddev_score = ?3 WHERE critic_id = ?4",
        )?;
        for (cid, scores) in &by_critic {
            let stats = compute_distribution_stats(scores);
            update_critic.execute(params![scores.len() as i64, stats.mean, stats.stddev, cid,])?;
        }
    }

    {
        let mut update_movie = conn.prepare_cached(
            "UPDATE movies
             SET critic_mean = ?1, critic_stddev = ?2, critic_iqr = ?3, critic_count = ?4
             WHERE imdb_id = ?5",
        )?;
        for (imdb_id, scores) in &by_movie {
            let stats = compute_distribution_stats(scores);
            update_movie.execute(params![
                stats.mean,
                stats.stddev,
                stats.iqr,
                scores.len() as i64,
                imdb_id,
            ])?;
        }
    }

    Ok(by_movie.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::movies::ImdbMovieInput;
    use crate::engine::scoring::ScoringConfig;

    #[test]
    fn import_critic_corpus_skips_unknown_critic_and_nan_scores_cleanly() {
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

        let summary = db
            .import_critic_corpus(
                &[CriticInput {
                    critic_id: "c1".into(),
                    name: "Critic One".into(),
                    publication: None,
                    feed_url: None,
                }],
                &[
                    CriticReviewInput {
                        critic_id: "c1".into(),
                        imdb_id: "tt0133093".into(),
                        score_0_100: f64::NAN,
                        original_grade: None,
                        review_url: None,
                        published_at: None,
                    },
                    CriticReviewInput {
                        critic_id: "unknown_critic".into(),
                        imdb_id: "tt0133093".into(),
                        score_0_100: 90.0,
                        original_grade: None,
                        review_url: None,
                        published_at: None,
                    },
                    CriticReviewInput {
                        critic_id: "c1".into(),
                        imdb_id: "tt0133093".into(),
                        score_0_100: 88.0,
                        original_grade: None,
                        review_url: None,
                        published_at: None,
                    },
                ],
            )
            .unwrap();

        assert_eq!(summary.reviews_upserted, 1);
        assert_eq!(summary.reviews_skipped_unknown_critic, 1);
        assert!(db.save_user_rating("tt0133093", f64::NAN, "quiz").is_err());
    }
}
