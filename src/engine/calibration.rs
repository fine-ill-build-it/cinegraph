// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Critic polarization metrics, Z-score Pearson shrinkage matching, active-learning calibration, and Following predictions.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::Result;
use rayon::prelude::*;
use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlValue;
use rustc_hash::FxHashMap;
use serde::Serialize;

use crate::db::Database;
use crate::db::cache::CachedCriticState;
use crate::db::critics::{
    AutoPullRuleSpec, CriticReviewRow, CriticRow, OutlierTier, UserRatingRow,
};
use crate::db::movies::LibraryInfo;

const BATCH_CHUNK_SIZE: usize = 400;
const MAX_AUTO_PULL_GRABS: usize = 50;

#[derive(Debug, Clone, Copy)]
pub struct DistributionStats {
    pub mean: f64,
    pub stddev: f64,
    pub iqr: f64,
}

impl DistributionStats {
    #[cfg(test)]
    pub fn polarization(&self) -> f64 {
        0.6 * self.stddev + 0.4 * self.iqr
    }
}

/// Computes sample mean, sample std dev, and exact interpolated IQR (`P75 - P25`),
/// filtering out any non-finite inputs.
pub fn compute_distribution_stats(values: &[f64]) -> DistributionStats {
    let mut clean: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if clean.is_empty() {
        return DistributionStats {
            mean: 0.0,
            stddev: 0.0,
            iqr: 0.0,
        };
    }

    let n = clean.len() as f64;
    let mean = clean.iter().sum::<f64>() / n;

    let stddev = if clean.len() > 1 {
        let var = clean.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0);
        var.sqrt()
    } else {
        0.0
    };

    clean.sort_by(f64::total_cmp);
    let q25 = percentile(&clean, 0.25);
    let q75 = percentile(&clean, 0.75);
    let iqr = (q75 - q25).max(0.0);

    DistributionStats { mean, stddev, iqr }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = p.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    let frac = idx - lo as f64;
    let lo_v = sorted.get(lo).copied().unwrap_or(0.0);
    let hi_v = sorted.get(hi).copied().unwrap_or(lo_v);
    lo_v * (1.0 - frac) + hi_v * frac
}

#[derive(Debug, Clone, Serialize)]
pub struct MatchedCritic {
    pub critic_id: String,
    pub name: String,
    pub publication: Option<String>,
    pub scored_count: i64,
    pub mean_score: f64,
    pub stddev_score: f64,
    pub overlap: usize,
    pub raw_pearson: f64,
    pub weight: f64,
    pub muted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalibrationPool {
    Auto,
    Watched,
    Library,
    All,
}

impl CalibrationPool {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).unwrap_or("auto") {
            "watched" => Self::Watched,
            "library" => Self::Library,
            "all" => Self::All,
            _ => Self::Auto,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CalibrationPick {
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
    pub pool_tier: String,
    pub info_gain: f64,
    pub watched: bool,
    pub in_library: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CriticEndorsement {
    pub critic_id: String,
    pub critic_name: String,
    pub publication: Option<String>,
    pub weight: f64,
    pub score_0_100: f64,
    pub original_grade: Option<String>,
    pub review_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FollowingItem {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub genres: Vec<String>,
    pub poster_path: Option<String>,
    pub imdb_rating: Option<f64>,
    pub predicted_score: f64,
    pub matched_critic_count: usize,
    pub endorsements: Vec<CriticEndorsement>,
    /// True when Top Matched Critics score >= 85 AND Top Anti-Critics (r < -0.5) score <= 35
    pub cult_classic_alert: bool,
    pub anti_critic_pans: Vec<CriticEndorsement>,
    pub library: LibraryInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<crate::db::transfers::TransferSummary>,
}

/// Extracts negative-correlation "Anti-Critics" (`raw_pearson < -0.5`, overlap >= 3),
/// deterministically sorted from most negatively correlated first.
pub fn extract_anti_critics(matched: &[MatchedCritic]) -> Vec<MatchedCritic> {
    let mut anti: Vec<MatchedCritic> = matched
        .iter()
        .filter(|c| c.raw_pearson < -0.5 && c.overlap >= 3)
        .cloned()
        .collect();
    anti.sort_by(|a, b| {
        a.raw_pearson
            .total_cmp(&b.raw_pearson)
            .then_with(|| b.overlap.cmp(&a.overlap))
            .then_with(|| a.critic_id.cmp(&b.critic_id))
    });
    anti
}

/// Computes normalized Z-score for a critic rating, preventing division by near-zero std dev.
pub fn z_score(score: f64, mean: f64, stddev: f64) -> f64 {
    if !score.is_finite() || !mean.is_finite() {
        return 0.0;
    }
    let denom = if stddev.is_finite() {
        stddev.max(5.0)
    } else {
        5.0
    };
    (score - mean) / denom
}

/// Computes shrinkage-weighted Pearson correlation across all critics with `overlap >= min_overlap`:
/// `w_c = pearson(z_u, z_c) * (n / (n + 5))`.
pub fn match_critics(
    critics: &[CriticRow],
    reviews: &[CriticReviewRow],
    user_ratings: &[UserRatingRow],
    min_overlap: usize,
) -> (f64, f64, Vec<MatchedCritic>) {
    let rated: Vec<(&str, f64)> = user_ratings
        .iter()
        .filter(|r| !r.skipped)
        .filter_map(|r| {
            r.score_0_100
                .filter(|s| s.is_finite())
                .map(|s| (r.imdb_id.as_str(), s))
        })
        .collect();

    if rated.is_empty() {
        return (70.0, 12.0, Vec::new());
    }

    let user_scores: Vec<f64> = rated.iter().map(|(_, s)| *s).collect();
    let u_stats = compute_distribution_stats(&user_scores);
    let user_mean = u_stats.mean;
    let user_std = u_stats.stddev.max(5.0);

    let user_z: FxHashMap<&str, f64> = rated
        .iter()
        .map(|(id, s)| (*id, z_score(*s, user_mean, user_std)))
        .collect();

    let critic_map: FxHashMap<&str, &CriticRow> =
        critics.iter().map(|c| (c.critic_id.as_str(), c)).collect();

    let mut pairs_by_critic: FxHashMap<&str, Vec<(f64, f64)>> = FxHashMap::default();
    for rev in reviews {
        if !rev.score_0_100.is_finite() {
            continue;
        }
        if let Some(&zu) = user_z.get(rev.imdb_id.as_str())
            && let Some(c) = critic_map.get(rev.critic_id.as_str())
        {
            let zc = z_score(rev.score_0_100, c.mean_score, c.stddev_score);
            pairs_by_critic
                .entry(rev.critic_id.as_str())
                .or_default()
                .push((zu, zc));
        }
    }

    let eligible: Vec<(&CriticRow, Vec<(f64, f64)>)> = pairs_by_critic
        .into_iter()
        .filter(|(_, pairs)| pairs.len() >= min_overlap)
        .filter_map(|(cid, pairs)| critic_map.get(cid).map(|&c| (c, pairs)))
        .collect();

    let score_critic = |(c, pairs): (&CriticRow, Vec<(f64, f64)>)| -> MatchedCritic {
        let n = pairs.len();
        let r = pearson_correlation(&pairs);
        let shrinkage = n as f64 / (n as f64 + 5.0);
        let weight = r * shrinkage;

        MatchedCritic {
            critic_id: c.critic_id.clone(),
            name: c.name.clone(),
            publication: c.publication.clone(),
            scored_count: c.scored_count,
            mean_score: (c.mean_score * 10.0).round() / 10.0,
            stddev_score: (c.stddev_score * 10.0).round() / 10.0,
            overlap: n,
            raw_pearson: (r * 1000.0).round() / 1000.0,
            weight: (weight * 1000.0).round() / 1000.0,
            muted: false,
        }
    };

    let mut matched: Vec<MatchedCritic> = if eligible.len() >= 16 {
        eligible.into_par_iter().map(score_critic).collect()
    } else {
        eligible.into_iter().map(score_critic).collect()
    };

    matched.sort_by(|a, b| {
        b.weight
            .total_cmp(&a.weight)
            .then_with(|| b.overlap.cmp(&a.overlap))
            .then_with(|| a.critic_id.cmp(&b.critic_id))
    });

    (user_mean, user_std, matched)
}

fn pearson_correlation(pairs: &[(f64, f64)]) -> f64 {
    let n = pairs.len() as f64;
    if n < 2.0 {
        return 0.0;
    }
    let mean_x = pairs.iter().map(|(x, _)| *x).sum::<f64>() / n;
    let mean_y = pairs.iter().map(|(_, y)| *y).sum::<f64>() / n;

    let mut cov = 0.0;
    let mut var_x = 0.0;
    let mut var_y = 0.0;
    for (x, y) in pairs {
        let dx = x - mean_x;
        let dy = y - mean_y;
        cov += dx * dy;
        var_x += dx * dx;
        var_y += dy * dy;
    }

    let denom = (var_x * var_y).sqrt();
    if denom <= 1e-12 || !denom.is_finite() {
        0.0
    } else {
        (cov / denom).clamp(-1.0, 1.0)
    }
}

/// Computes personalized predicted score `y_hat = clamp(mu_u + sigma_u * sum(w_c * z_c) / sum(w_c), 0, 100)`
/// across positively correlated Top-K critics (`w_c > 0.15`).
pub fn predict_movie_score(
    user_mean: f64,
    user_std: f64,
    weighted_critic_z: &[(f64, f64)],
) -> Option<f64> {
    if !user_mean.is_finite() || !user_std.is_finite() {
        return None;
    }
    let mut num = 0.0;
    let mut den = 0.0;
    for &(w, z) in weighted_critic_z {
        if w.is_finite() && z.is_finite() && w > 0.15 {
            num += w * z;
            den += w;
        }
    }
    if den <= 0.0 || !num.is_finite() {
        return None;
    }
    let pred = (user_mean + user_std * (num / den)).clamp(0.0, 100.0);
    Some((pred * 10.0).round() / 10.0)
}

/// Watched-First Active-Learning Calibration Picker querying each tier directly in SQL:
/// 1. `Jellyfin Watched AND High-Pol Outliers`
/// 2. `In Library AND High-Pol Outliers`
/// 3. `Global Top 200 Outliers`
pub fn pick_next_calibration_movie(
    db: &Database,
    min_critic_count: i64,
) -> Result<Option<CalibrationPick>> {
    pick_next_calibration_movie_for_pool(db, CalibrationPool::Auto, min_critic_count)
}

/// Active-Learning Calibration Picker targeting a specific pool (`Watched`, `Library`, `All`, or `Auto` fallback).
/// Within the chosen pool, maximizes `Var_{c in top-30}(z_{c,m}) * coverage(m)`.
pub fn pick_next_calibration_movie_for_pool(
    db: &Database,
    pool_filter: CalibrationPool,
    min_critic_count: i64,
) -> Result<Option<CalibrationPick>> {
    let cached = get_cached_critic_state(db)?;
    let critics = db.load_all_critics()?;
    let reviews = db.load_all_critic_reviews()?;
    let matched = &cached.matched;

    // Prefer positively correlated non-muted matched critics when >= 3 exist; otherwise fall back to top-30 prolific critics
    let pos_matched_ids: HashSet<String> = matched
        .iter()
        .filter(|c| !c.muted && c.weight > 0.0)
        .take(30)
        .map(|c| c.critic_id.clone())
        .collect();

    let top_critic_ids: HashSet<String> = if pos_matched_ids.len() >= 3 {
        pos_matched_ids
    } else {
        critics
            .iter()
            .take(30)
            .map(|c| c.critic_id.clone())
            .collect()
    };

    if top_critic_ids.is_empty() {
        return Ok(None);
    }

    let critic_map: HashMap<&str, &CriticRow> =
        critics.iter().map(|c| (c.critic_id.as_str(), c)).collect();

    let mut movie_top_z: HashMap<&str, Vec<f64>> = HashMap::new();
    for rev in &reviews {
        if top_critic_ids.contains(&rev.critic_id)
            && let Some(c) = critic_map.get(rev.critic_id.as_str())
        {
            let z = z_score(rev.score_0_100, c.mean_score, c.stddev_score);
            movie_top_z.entry(rev.imdb_id.as_str()).or_default().push(z);
        }
    }

    let tiers: Vec<(OutlierTier, &str)> = match pool_filter {
        CalibrationPool::Watched => vec![(OutlierTier::JellyfinWatched, "jellyfin_watched")],
        CalibrationPool::Library => vec![(OutlierTier::InLibrary, "in_library")],
        CalibrationPool::All => vec![(OutlierTier::Global, "global_outliers")],
        CalibrationPool::Auto => vec![
            (OutlierTier::JellyfinWatched, "jellyfin_watched"),
            (OutlierTier::InLibrary, "in_library"),
            (OutlierTier::Global, "global_outliers"),
        ],
    };

    let mut thresholds = vec![min_critic_count.max(2)];
    for fallback in [5, 3, 2] {
        if fallback < min_critic_count && !thresholds.contains(&fallback) {
            thresholds.push(fallback);
        }
    }

    let mut chosen_tier: Option<(&str, Vec<crate::db::critics::OutlierMovieRow>)> = None;
    for min_c in thresholds {
        for &(tier, label) in &tiers {
            let rows = db.list_unrated_outlier_movies(tier, min_c, 200)?;
            if !rows.is_empty() {
                chosen_tier = Some((label, rows));
                break;
            }
        }
        if chosen_tier.is_some() {
            break;
        }
    }

    // If user explicitly opened the Watched pool and their watch history predates recent RSS feeds,
    // surface their most divisive watched films (by critic-vs-audience split) so Watched is never empty.
    if chosen_tier.is_none() && pool_filter == CalibrationPool::Watched {
        let fallback_rows = db.list_unrated_watched_divergence_movies(60)?;
        if !fallback_rows.is_empty() {
            chosen_tier = Some(("watched_divergence", fallback_rows));
        }
    }

    let Some((tier_name, pool)) = chosen_tier else {
        return Ok(None);
    };

    let pool_denom = top_critic_ids.len().max(1) as f64;
    let mut best: Option<(&crate::db::critics::OutlierMovieRow, f64)> = None;
    for movie in &pool {
        let zs = movie_top_z
            .get(movie.imdb_id.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let var = if zs.len() > 1 {
            let stats = compute_distribution_stats(zs);
            stats.stddev * stats.stddev
        } else {
            0.0
        };
        let coverage = zs.len() as f64 / pool_denom;
        let info_gain = var * coverage;

        let is_better = match best {
            None => true,
            Some((cur_m, cur_gain)) => {
                info_gain > cur_gain + 1e-9
                    || ((info_gain - cur_gain).abs() <= 1e-9
                        && (movie.polarization > cur_m.polarization + 1e-9
                            || ((movie.polarization - cur_m.polarization).abs() <= 1e-9
                                && movie.imdb_id < cur_m.imdb_id)))
            }
        };
        if is_better {
            best = Some((movie, info_gain));
        }
    }

    let Some((picked, info_gain)) = best else {
        return Ok(None);
    };

    Ok(Some(CalibrationPick {
        imdb_id: picked.imdb_id.clone(),
        tmdb_id: picked.tmdb_id,
        title: picked.title.clone(),
        year: picked.year,
        runtime_min: picked.runtime_min,
        genres: picked.genres.clone(),
        director: picked.director.clone(),
        poster_path: picked.poster_path.clone(),
        overview: picked.overview.clone(),
        imdb_rating: picked.imdb_rating,
        critic_mean: (picked.critic_mean * 10.0).round() / 10.0,
        critic_stddev: (picked.critic_stddev * 10.0).round() / 10.0,
        critic_iqr: (picked.critic_iqr * 10.0).round() / 10.0,
        critic_count: picked.critic_count,
        polarization: picked.polarization,
        pool_tier: tier_name.to_string(),
        info_gain: (info_gain * 1000.0).round() / 1000.0,
        watched: picked.watched,
        in_library: picked.in_library,
    }))
}

/// Computes or retrieves cached Z-score matched critics and per-movie personalized `y_hat` predictions.
/// Automatically invalidated whenever critic reviews or user ratings change.
pub fn get_cached_critic_state(db: &Database) -> Result<Arc<CachedCriticState>> {
    if let Some(cached) = db.cache().get_critic_state() {
        return Ok(cached);
    }
    let version = db.cache().critic_version();
    let critics = db.load_all_critics()?;
    let reviews = db.load_all_critic_reviews()?;
    let user_ratings = db.list_user_ratings()?;
    let muted_ids = db.get_muted_critics()?;
    let (user_mean, user_std, mut matched) = match_critics(&critics, &reviews, &user_ratings, 3);
    for c in &mut matched {
        if muted_ids.contains(&c.critic_id) {
            c.muted = true;
        }
    }
    let matched_map: FxHashMap<&str, &MatchedCritic> = matched
        .iter()
        .filter(|c| !c.muted && c.weight > 0.15)
        .take(20)
        .map(|c| (c.critic_id.as_str(), c))
        .collect();

    let yhat_map = if matched_map.is_empty() {
        HashMap::new()
    } else {
        let mut per_movie: FxHashMap<String, Vec<(f64, f64)>> = FxHashMap::default();
        for rev in &reviews {
            if let Some(mc) = matched_map.get(rev.critic_id.as_str()) {
                let z = z_score(rev.score_0_100, mc.mean_score, mc.stddev_score);
                per_movie
                    .entry(rev.imdb_id.clone())
                    .or_default()
                    .push((mc.weight, z));
            }
        }
        let mut preds = HashMap::with_capacity(per_movie.len());
        for (imdb_id, wz) in per_movie {
            if let Some(y_hat) = predict_movie_score(user_mean, user_std, &wz) {
                preds.insert(imdb_id, y_hat);
            }
        }
        preds
    };

    Ok(db.cache().set_critic_state(
        version,
        CachedCriticState {
            user_mean,
            user_std,
            matched,
            yhat_map,
        },
    ))
}

/// Builds the personalized Following feed: movies rated `>= min_critic_score` by positively
/// correlated Top-K matched critics (`w_c > 0.15`), ranked by personalized predicted score `y_hat`,
/// using batched SQLite hydration (no N+1 loop).
pub fn build_following_feed(
    db: &Database,
    min_critic_score: f64,
    not_in_library: bool,
    unwatched: bool,
    limit: usize,
    jellyfin_public_url: Option<&str>,
) -> Result<(Vec<MatchedCritic>, Vec<FollowingItem>)> {
    let min_score = if min_critic_score.is_finite() {
        min_critic_score.clamp(0.0, 100.0)
    } else {
        80.0
    };
    let cached = get_cached_critic_state(db)?;
    let user_mean = cached.user_mean;
    let user_std = cached.user_std;
    let matched = cached.matched.clone();
    let reviews = db.load_all_critic_reviews()?;
    let top_matched: Vec<MatchedCritic> = matched
        .iter()
        .filter(|c| !c.muted && c.weight > 0.15)
        .take(20)
        .cloned()
        .collect();

    if top_matched.is_empty() {
        return Ok((matched, Vec::new()));
    }

    let matched_map: HashMap<&str, &MatchedCritic> = top_matched
        .iter()
        .map(|c| (c.critic_id.as_str(), c))
        .collect();

    let anti_critics = extract_anti_critics(&matched);
    let anti_map: HashMap<&str, &MatchedCritic> = anti_critics
        .iter()
        .take(15)
        .map(|c| (c.critic_id.as_str(), c))
        .collect();

    type MovieEndorsementMap = HashMap<String, (Vec<(f64, f64)>, Vec<CriticEndorsement>)>;
    let mut per_movie: MovieEndorsementMap = HashMap::new();
    let mut anti_pans_by_movie: HashMap<String, Vec<CriticEndorsement>> = HashMap::new();

    for rev in &reviews {
        if let Some(mc) = matched_map.get(rev.critic_id.as_str()) {
            let z = z_score(rev.score_0_100, mc.mean_score, mc.stddev_score);
            let entry = per_movie.entry(rev.imdb_id.clone()).or_default();
            entry.0.push((mc.weight, z));

            if rev.score_0_100 >= min_score {
                entry.1.push(CriticEndorsement {
                    critic_id: mc.critic_id.clone(),
                    critic_name: mc.name.clone(),
                    publication: mc.publication.clone(),
                    weight: mc.weight,
                    score_0_100: rev.score_0_100,
                    original_grade: rev.original_grade.clone(),
                    review_url: rev.review_url.clone(),
                });
            }
        } else if let Some(ac) = anti_map.get(rev.critic_id.as_str())
            && rev.score_0_100 <= 35.0
        {
            anti_pans_by_movie
                .entry(rev.imdb_id.clone())
                .or_default()
                .push(CriticEndorsement {
                    critic_id: ac.critic_id.clone(),
                    critic_name: ac.name.clone(),
                    publication: ac.publication.clone(),
                    weight: ac.raw_pearson,
                    score_0_100: rev.score_0_100,
                    original_grade: rev.original_grade.clone(),
                    review_url: rev.review_url.clone(),
                });
        }
    }

    // Pre-score & sort qualifying candidate IDs BEFORE SQL hydration
    let mut ranked_candidates: Vec<(String, f64, Vec<CriticEndorsement>)> = Vec::new();
    for (imdb_id, (weighted_z, mut endorsements)) in per_movie {
        if endorsements.is_empty() {
            continue;
        }
        let Some(predicted_score) = predict_movie_score(user_mean, user_std, &weighted_z) else {
            continue;
        };
        endorsements.sort_by(|a, b| {
            b.weight
                .total_cmp(&a.weight)
                .then_with(|| b.score_0_100.total_cmp(&a.score_0_100))
                .then_with(|| a.critic_id.cmp(&b.critic_id))
        });
        ranked_candidates.push((imdb_id, predicted_score, endorsements));
    }

    ranked_candidates.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| b.2.len().cmp(&a.2.len()))
            .then_with(|| a.0.cmp(&b.0))
    });

    let target_limit = limit.clamp(1, 200);
    if !not_in_library && !unwatched {
        ranked_candidates.truncate(target_limit);
    }

    let ids: Vec<String> = ranked_candidates
        .iter()
        .map(|(id, _, _)| id.clone())
        .collect();
    let conn = db.conn()?;
    let mut hydrated: HashMap<String, FollowingMovieMeta> = HashMap::with_capacity(ids.len());

    for chunk in ids.chunks(BATCH_CHUNK_SIZE) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT
                m.imdb_id, m.tmdb_id, m.title, m.year, m.genres_json, m.poster_path, m.imdb_rating,
                COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
                COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
                l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
                COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
                l.media_source AS media_source, l.media_url AS media_url
             FROM movies m
             LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
             WHERE m.imdb_id IN ({placeholders})"
        );
        let sql_params: Vec<SqlValue> = chunk.iter().cloned().map(SqlValue::Text).collect();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(sql_params.iter()), |r| {
            let genres_json: String = r.get(4)?;
            Ok(FollowingMovieMeta {
                imdb_id: r.get(0)?,
                tmdb_id: r.get(1)?,
                title: r.get(2)?,
                year: r.get(3)?,
                genres: serde_json::from_str(&genres_json).unwrap_or_default(),
                poster_path: r.get(5)?,
                imdb_rating: r.get(6)?,
                library: LibraryInfo::from_row_at(r, 7, jellyfin_public_url)?,
            })
        })?;
        for row in rows {
            let meta = row?;
            hydrated.insert(meta.imdb_id.clone(), meta);
        }
    }

    let mut feed = Vec::with_capacity(target_limit);
    for (imdb_id, predicted_score, endorsements) in ranked_candidates {
        if feed.len() >= target_limit {
            break;
        }
        let Some(meta) = hydrated.remove(&imdb_id) else {
            continue;
        };
        if not_in_library && (meta.library.in_arr || meta.library.jellyfin_id.is_some()) {
            continue;
        }
        if unwatched && meta.library.watched {
            continue;
        }

        let has_ally_rave = endorsements.iter().any(|e| e.score_0_100 >= 85.0);
        let mut anti_pans = anti_pans_by_movie.remove(&imdb_id).unwrap_or_default();
        anti_pans.sort_by(|a, b| {
            a.weight
                .total_cmp(&b.weight)
                .then_with(|| a.score_0_100.total_cmp(&b.score_0_100))
                .then_with(|| a.critic_id.cmp(&b.critic_id))
        });

        feed.push(FollowingItem {
            imdb_id: meta.imdb_id,
            tmdb_id: meta.tmdb_id,
            title: meta.title,
            year: meta.year,
            genres: meta.genres,
            poster_path: meta.poster_path,
            imdb_rating: meta.imdb_rating,
            predicted_score,
            matched_critic_count: endorsements.len(),
            cult_classic_alert: has_ally_rave && !anti_pans.is_empty(),
            anti_critic_pans: anti_pans,
            endorsements,
            library: meta.library,
            transfer: None,
        });
    }

    drop(conn);
    if !feed.is_empty() {
        let ids: Vec<String> = feed.iter().map(|f| f.imdb_id.clone()).collect();
        let mut tmap = db.load_transfer_summaries(&ids)?;
        for f in &mut feed {
            f.transfer = tmap.remove(&f.imdb_id);
        }
    }

    Ok((matched, feed))
}

struct FollowingMovieMeta {
    imdb_id: String,
    tmdb_id: Option<i64>,
    title: String,
    year: Option<i32>,
    genres: Vec<String>,
    poster_path: Option<String>,
    imdb_rating: Option<f64>,
    library: LibraryInfo,
}

/// Evaluates an Auto-Pull rule against the current Following feed and returns qualifying items.
/// Setting `max_grabs_per_run == 0` returns an empty list (never fail-open).
pub fn filter_for_auto_pull<'a>(
    feed: &'a [FollowingItem],
    rule: &AutoPullRuleSpec,
) -> Vec<&'a FollowingItem> {
    if rule.max_grabs_per_run == 0 {
        return Vec::new();
    }
    let cap = rule.max_grabs_per_run.min(MAX_AUTO_PULL_GRABS);
    let want_genres: HashSet<String> = rule.genres.iter().map(|g| g.to_ascii_lowercase()).collect();

    feed.iter()
        .filter(|item| {
            if item.predicted_score < rule.min_predicted_score {
                return false;
            }
            let qualifying_critics = item
                .endorsements
                .iter()
                .filter(|e| e.score_0_100 >= rule.min_critic_score)
                .count();
            if qualifying_critics < rule.min_matched_critics {
                return false;
            }
            if let Some(min_y) = rule.min_year
                && item.year.is_none_or(|y| y < min_y)
            {
                return false;
            }
            if rule.only_not_in_library
                && (item.library.in_arr || item.library.jellyfin_id.is_some())
            {
                return false;
            }
            if !want_genres.is_empty()
                && !item
                    .genres
                    .iter()
                    .any(|g| want_genres.contains(&g.to_ascii_lowercase()))
            {
                return false;
            }
            true
        })
        .take(cap)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::JellyfinMovieState;
    use crate::db::critics::{CriticInput, CriticReviewInput};
    use crate::db::movies::ImdbMovieInput;
    use crate::engine::scoring::ScoringConfig;

    #[test]
    fn bimodal_polarization_beats_single_troll_outlier() {
        let bimodal = vec![25.0, 25.0, 30.0, 20.0, 25.0, 95.0, 95.0, 90.0, 100.0, 95.0];
        let single_troll = vec![85.0, 86.0, 84.0, 85.0, 88.0, 87.0, 85.0, 84.0, 86.0, 0.0];

        let b_stats = compute_distribution_stats(&bimodal);
        let t_stats = compute_distribution_stats(&single_troll);

        assert!(b_stats.iqr > 60.0);
        assert!(t_stats.iqr < 5.0);
        assert!(b_stats.polarization() > t_stats.polarization() * 2.0);
    }

    #[test]
    fn z_score_pearson_shrinkage_anti_critics_and_following_cult_classic_alert_work() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();

        let movies: Vec<ImdbMovieInput> = [
            "tt0000001",
            "tt0000002",
            "tt0000003",
            "tt0000004",
            "tt0000005",
        ]
        .into_iter()
        .enumerate()
        .map(|(i, id)| ImdbMovieInput {
            imdb_id: id.into(),
            title: format!("Film {i}"),
            original_title: None,
            year: Some(2015 + i as i32),
            runtime_min: Some(115),
            genres: vec!["Sci-Fi".into()],
            imdb_rating: 7.8,
            imdb_votes: 100_000,
        })
        .collect();
        db.bulk_upsert_imdb_movies(&movies, &scoring).unwrap();

        db.import_critic_corpus(
            &[
                CriticInput {
                    critic_id: "ally".into(),
                    name: "Harsh Ally".into(),
                    publication: None,
                    feed_url: None,
                },
                CriticInput {
                    critic_id: "nemesis".into(),
                    name: "Anti Critic".into(),
                    publication: None,
                    feed_url: None,
                },
            ],
            &[
                CriticReviewInput {
                    critic_id: "ally".into(),
                    imdb_id: "tt0000001".into(),
                    score_0_100: 70.0,
                    original_grade: None,
                    review_url: None,
                    published_at: None,
                },
                CriticReviewInput {
                    critic_id: "ally".into(),
                    imdb_id: "tt0000002".into(),
                    score_0_100: 40.0,
                    original_grade: None,
                    review_url: None,
                    published_at: None,
                },
                CriticReviewInput {
                    critic_id: "ally".into(),
                    imdb_id: "tt0000003".into(),
                    score_0_100: 55.0,
                    original_grade: None,
                    review_url: None,
                    published_at: None,
                },
                CriticReviewInput {
                    critic_id: "ally".into(),
                    imdb_id: "tt0000004".into(),
                    score_0_100: 85.0,
                    original_grade: None,
                    review_url: None,
                    published_at: None,
                },
                CriticReviewInput {
                    critic_id: "ally".into(),
                    imdb_id: "tt0000005".into(),
                    score_0_100: 92.0,
                    original_grade: Some("A".into()),
                    review_url: None,
                    published_at: None,
                },
                CriticReviewInput {
                    critic_id: "nemesis".into(),
                    imdb_id: "tt0000001".into(),
                    score_0_100: 40.0,
                    original_grade: None,
                    review_url: None,
                    published_at: None,
                },
                CriticReviewInput {
                    critic_id: "nemesis".into(),
                    imdb_id: "tt0000002".into(),
                    score_0_100: 95.0,
                    original_grade: None,
                    review_url: None,
                    published_at: None,
                },
                CriticReviewInput {
                    critic_id: "nemesis".into(),
                    imdb_id: "tt0000003".into(),
                    score_0_100: 70.0,
                    original_grade: None,
                    review_url: None,
                    published_at: None,
                },
                CriticReviewInput {
                    critic_id: "nemesis".into(),
                    imdb_id: "tt0000004".into(),
                    score_0_100: 30.0,
                    original_grade: None,
                    review_url: None,
                    published_at: None,
                },
                CriticReviewInput {
                    critic_id: "nemesis".into(),
                    imdb_id: "tt0000005".into(),
                    score_0_100: 20.0,
                    original_grade: Some("F".into()),
                    review_url: None,
                    published_at: None,
                },
            ],
        )
        .unwrap();

        db.save_user_rating("tt0000001", 85.0, "quiz").unwrap();
        db.save_user_rating("tt0000002", 55.0, "quiz").unwrap();
        db.save_user_rating("tt0000003", 70.0, "quiz").unwrap();
        db.save_user_rating("tt0000004", 100.0, "quiz").unwrap();

        let (matched, feed) = build_following_feed(&db, 80.0, false, false, 20, None).unwrap();
        assert_eq!(matched[0].critic_id, "ally");
        let anti = extract_anti_critics(&matched);
        assert_eq!(anti.len(), 1);
        assert_eq!(anti[0].critic_id, "nemesis");

        // tt0000005 has ally=92 (>=85) and nemesis=20 (<=35) -> Personal Cult-Classic Alert!
        let cult = feed.iter().find(|f| f.imdb_id == "tt0000005").unwrap();
        assert!(cult.cult_classic_alert);
        assert_eq!(cult.anti_critic_pans.len(), 1);

        // filter_for_auto_pull with max_grabs_per_run == 0 must return empty (no fail-open!)
        let zero_rule = AutoPullRuleSpec {
            min_predicted_score: 0.0,
            min_matched_critics: 1,
            min_critic_score: 80.0,
            max_grabs_per_run: 0,
            ..Default::default()
        };
        assert!(filter_for_auto_pull(&feed, &zero_rule).is_empty());
    }

    #[test]
    fn active_learning_picker_recovers_from_zero_weight_matched_critics_and_prioritizes_watched() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();

        let movies: Vec<ImdbMovieInput> = (1..=5)
            .map(|i| ImdbMovieInput {
                imdb_id: format!("tt000100{i}"),
                title: format!("Polarizer {i}"),
                original_title: None,
                year: Some(2020),
                runtime_min: Some(120),
                genres: vec!["Drama".into()],
                imdb_rating: 7.5,
                imdb_votes: 100_000,
            })
            .collect();
        db.bulk_upsert_imdb_movies(&movies, &scoring).unwrap();

        let critics: Vec<CriticInput> = (1..=4)
            .map(|i| CriticInput {
                critic_id: format!("c{i}"),
                name: format!("Critic {i}"),
                publication: None,
                feed_url: None,
            })
            .collect();

        let mut reviews = Vec::new();
        for m in 1..=5 {
            for (ci, score) in [(1, 25.0), (2, 30.0), (3, 90.0), (4, 95.0)] {
                reviews.push(CriticReviewInput {
                    critic_id: format!("c{ci}"),
                    imdb_id: format!("tt000100{m}"),
                    score_0_100: score,
                    original_grade: None,
                    review_url: None,
                    published_at: None,
                });
            }
        }
        db.import_critic_corpus(&critics, &reviews).unwrap();

        // Rate 3 films with identical score 85.0 -> matched.len() == 4, ALL weight == 0.0!
        // Picker MUST fall back to top prolific critics rather than returning None.
        db.save_user_rating("tt0001001", 85.0, "quiz").unwrap();
        db.save_user_rating("tt0001002", 85.0, "quiz").unwrap();
        db.save_user_rating("tt0001003", 85.0, "quiz").unwrap();

        // Mark tt0001004 watched in Jellyfin -> must be picked first (Tier 1)
        db.sync_jellyfin_library(&[JellyfinMovieState {
            imdb_id: Some("tt0001004".into()),
            tmdb_id: None,
            jellyfin_id: "jf4".into(),
            watched: true,
            play_count: 1,
            favorite: false,
            tags: vec![],
        }])
        .unwrap();

        let pick1 = pick_next_calibration_movie(&db, 4).unwrap().unwrap();
        assert_eq!(pick1.imdb_id, "tt0001004");
        assert_eq!(pick1.pool_tier, "jellyfin_watched");

        db.skip_user_movie("tt0001004").unwrap();
        let pick2 = pick_next_calibration_movie(&db, 4).unwrap().unwrap();
        assert_eq!(pick2.imdb_id, "tt0001005");
        assert_eq!(pick2.pool_tier, "global_outliers");
    }
}
