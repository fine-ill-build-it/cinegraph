// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Deterministic Bayesian multi-source composite scoring, audience-vs-critic weighting, and Serendipity Dial.

use serde::{Deserialize, Serialize};

fn finite_nonneg(v: f64, fallback: f64) -> f64 {
    if v.is_finite() {
        v.max(0.0)
    } else {
        fallback.max(0.0)
    }
}

fn finite_clamped(v: f64, lo: f64, hi: f64, fallback: f64) -> f64 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback.clamp(lo, hi)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ScoringConfig {
    pub imdb_prior_votes: f64,
    pub tmdb_prior_votes: f64,
    pub global_mean: f64,
    pub weight_imdb: f64,
    pub weight_tmdb: f64,
    pub weight_metacritic: f64,
    pub weight_rt_critic: f64,
    pub weight_rt_audience: f64,
}

impl Default for ScoringConfig {
    fn default() -> Self {
        Self {
            imdb_prior_votes: 10_000.0,
            tmdb_prior_votes: 500.0,
            global_mean: 68.0,
            weight_imdb: 0.35,
            weight_tmdb: 0.15,
            weight_metacritic: 0.25,
            weight_rt_critic: 0.15,
            weight_rt_audience: 0.10,
        }
    }
}

impl ScoringConfig {
    pub fn default_weights(&self) -> ScoringWeights {
        ScoringWeights {
            imdb: finite_nonneg(self.weight_imdb, 0.35),
            tmdb: finite_nonneg(self.weight_tmdb, 0.15),
            metacritic: finite_nonneg(self.weight_metacritic, 0.25),
            rt_critic: finite_nonneg(self.weight_rt_critic, 0.15),
            rt_audience: finite_nonneg(self.weight_rt_audience, 0.10),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct ScoringWeights {
    pub imdb: f64,
    pub tmdb: f64,
    pub metacritic: f64,
    pub rt_critic: f64,
    pub rt_audience: f64,
}

impl Default for ScoringWeights {
    fn default() -> Self {
        ScoringConfig::default().default_weights()
    }
}

impl ScoringWeights {
    /// Maps a single Audience (0.0) to Critic (1.0) slider onto normalized source weights.
    ///
    /// - Audience group (scaled by `1.0 - balance`): IMDb 60%, TMDB 25%, RT Audience 15%.
    /// - Critic group (scaled by `balance`): Metacritic 60%, RT Critic 40%.
    pub fn from_audience_critic_balance(balance: f64) -> Self {
        let critic = finite_clamped(balance, 0.0, 1.0, 0.4);
        let audience = 1.0 - critic;
        Self {
            imdb: audience * 0.60,
            tmdb: audience * 0.25,
            rt_audience: audience * 0.15,
            metacritic: critic * 0.60,
            rt_critic: critic * 0.40,
        }
    }

    pub fn resolve(
        defaults: &ScoringConfig,
        balance: Option<f64>,
        w_imdb: Option<f64>,
        w_tmdb: Option<f64>,
        w_mc: Option<f64>,
        w_rt_c: Option<f64>,
        w_rt_a: Option<f64>,
    ) -> Self {
        let mut weights = match balance.filter(|v| v.is_finite()) {
            Some(b) => Self::from_audience_critic_balance(b),
            None => defaults.default_weights(),
        };

        if let Some(v) = w_imdb.filter(|v| v.is_finite()) {
            weights.imdb = v.max(0.0);
        }
        if let Some(v) = w_tmdb.filter(|v| v.is_finite()) {
            weights.tmdb = v.max(0.0);
        }
        if let Some(v) = w_mc.filter(|v| v.is_finite()) {
            weights.metacritic = v.max(0.0);
        }
        if let Some(v) = w_rt_c.filter(|v| v.is_finite()) {
            weights.rt_critic = v.max(0.0);
        }
        if let Some(v) = w_rt_a.filter(|v| v.is_finite()) {
            weights.rt_audience = v.max(0.0);
        }

        weights
    }
}

#[derive(Debug, Clone, Default)]
pub struct MovieScores {
    pub imdb_rating: Option<f64>,
    pub imdb_votes: Option<i64>,
    pub tmdb_rating: Option<f64>,
    pub tmdb_votes: Option<i64>,
    pub metacritic: Option<i32>,
    pub rt_critic: Option<i32>,
    pub rt_audience: Option<i32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScoreBreakdown {
    pub composite: f64,
    pub source_count: u8,
    pub imdb_shrunk: Option<f64>,
    pub tmdb_shrunk: Option<f64>,
    pub metacritic: Option<f64>,
    pub rt_critic: Option<f64>,
    pub rt_audience: Option<f64>,
}

/// Computes Bayesian shrunk score on a 0-100 scale from a 0-10 rating and vote count:
/// `S = (v / (v + m)) * clamp(10 * R, 0, 100) + (m / (v + m)) * clamp(C, 0, 100)`.
/// Non-finite priors or means fall back to safe defaults; non-finite ratings return `global_mean`.
pub fn bayesian_shrink(rating_0_to_10: f64, votes: i64, prior_m: f64, global_mean: f64) -> f64 {
    let mean = finite_clamped(global_mean, 0.0, 100.0, 68.0);
    if !rating_0_to_10.is_finite() {
        return mean;
    }
    let v = (votes.max(0)) as f64;
    let m = finite_nonneg(prior_m, 0.0);
    if v + m <= 0.0 {
        return mean;
    }
    let raw = (rating_0_to_10 * 10.0).clamp(0.0, 100.0);
    (v / (v + m)) * raw + (m / (v + m)) * mean
}

/// Computes the weighted multi-source composite score, automatically renormalizing across
/// whichever rating sources are present, finite, and have positive finite weight.
pub fn compute_composite_score(
    scores: &MovieScores,
    weights: &ScoringWeights,
    imdb_prior_votes: f64,
    tmdb_prior_votes: f64,
    global_mean: f64,
) -> Option<ScoreBreakdown> {
    let mut weighted_sum = 0.0;
    let mut weight_total = 0.0;
    let mut source_count = 0u8;

    let w_imdb = finite_nonneg(weights.imdb, 0.0);
    let w_tmdb = finite_nonneg(weights.tmdb, 0.0);
    let w_mc = finite_nonneg(weights.metacritic, 0.0);
    let w_rt_c = finite_nonneg(weights.rt_critic, 0.0);
    let w_rt_a = finite_nonneg(weights.rt_audience, 0.0);

    let imdb_shrunk = match (scores.imdb_rating, scores.imdb_votes) {
        (Some(rating), Some(votes)) if rating.is_finite() && votes > 0 => {
            let s = bayesian_shrink(rating, votes, imdb_prior_votes, global_mean);
            if w_imdb > 0.0 {
                weighted_sum += s * w_imdb;
                weight_total += w_imdb;
                source_count += 1;
            }
            Some(s)
        }
        _ => None,
    };

    let tmdb_shrunk = match (scores.tmdb_rating, scores.tmdb_votes) {
        (Some(rating), Some(votes)) if rating.is_finite() && votes > 0 => {
            let s = bayesian_shrink(rating, votes, tmdb_prior_votes, global_mean);
            if w_tmdb > 0.0 {
                weighted_sum += s * w_tmdb;
                weight_total += w_tmdb;
                source_count += 1;
            }
            Some(s)
        }
        _ => None,
    };

    let metacritic = scores.metacritic.map(|v| f64::from(v.clamp(0, 100)));
    if let Some(s) = metacritic
        && w_mc > 0.0
    {
        weighted_sum += s * w_mc;
        weight_total += w_mc;
        source_count += 1;
    }

    let rt_critic = scores.rt_critic.map(|v| f64::from(v.clamp(0, 100)));
    if let Some(s) = rt_critic
        && w_rt_c > 0.0
    {
        weighted_sum += s * w_rt_c;
        weight_total += w_rt_c;
        source_count += 1;
    }

    let rt_audience = scores.rt_audience.map(|v| f64::from(v.clamp(0, 100)));
    if let Some(s) = rt_audience
        && w_rt_a > 0.0
    {
        weighted_sum += s * w_rt_a;
        weight_total += w_rt_a;
        source_count += 1;
    }

    if weight_total <= 0.0 || !weighted_sum.is_finite() {
        return None;
    }

    Some(ScoreBreakdown {
        composite: weighted_sum / weight_total,
        source_count,
        imdb_shrunk,
        tmdb_shrunk,
        metacritic,
        rt_critic,
        rt_audience,
    })
}

/// Computes the Serendipity / Anti-Popularity hidden-gem score normalized around 100k votes:
/// `GemScore(m) = Quality(m) * TasteGenome(m) * (5.0 / max(log10(votes + 100), 2.0))^alpha`
///
/// The `5.0` factor (`log10(100_000 + 100) ~= 5.0`) preserves human-readable 0..100 scale
/// while keeping identical rank order to `(1 / log10(votes + 100))^alpha`.
/// At `alpha = 0.0`, equals `Quality * TasteGenome`. Non-finite inputs sanitize safely.
pub fn serendipity_gem_score(
    quality: f64,
    taste_genome_multiplier: f64,
    votes: i64,
    alpha: f64,
) -> f64 {
    let q = finite_nonneg(quality, 0.0);
    let t = finite_nonneg(taste_genome_multiplier, 1.0);
    let a = finite_clamped(alpha, 0.0, 1.5, 0.0);
    let base = q * t;
    if a <= 0.0 {
        return base;
    }
    let log_v = ((votes.max(0) as f64) + 100.0).log10().max(2.0);
    let factor = (5.0 / log_v).powf(a);
    base * factor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bayesian_shrinkage_prevents_low_vote_outliers_from_beating_classics() {
        let obscure_film = bayesian_shrink(9.6, 50, 10_000.0, 68.0);
        let classic_film = bayesian_shrink(8.7, 500_000, 10_000.0, 68.0);

        assert!(obscure_film < 68.5);
        assert!(classic_film > 86.5);
        assert!(classic_film > obscure_film);
        // Zero/negative votes shrink cleanly to global mean
        assert!((bayesian_shrink(9.5, 0, 10_000.0, 68.0) - 68.0).abs() < 1e-9);
        assert!((bayesian_shrink(9.5, -50, 10_000.0, 68.0) - 68.0).abs() < 1e-9);
    }

    #[test]
    fn non_finite_inputs_and_zero_weights_never_produce_nan_or_inf() {
        let w = ScoringWeights::from_audience_critic_balance(f64::NAN);
        assert!(w.imdb.is_finite() && w.metacritic.is_finite());

        let resolved = ScoringWeights::resolve(
            &ScoringConfig::default(),
            Some(f64::INFINITY),
            Some(f64::INFINITY),
            Some(f64::NAN),
            None,
            None,
            None,
        );
        assert!(resolved.imdb.is_finite() && resolved.tmdb.is_finite());

        let g = serendipity_gem_score(80.0, 1.0, 5_000, f64::NAN);
        assert!(g.is_finite());

        let zero_weights = ScoringWeights {
            imdb: 0.0,
            tmdb: 0.0,
            metacritic: 0.0,
            rt_critic: 0.0,
            rt_audience: 0.0,
        };
        assert!(
            compute_composite_score(
                &MovieScores {
                    imdb_rating: Some(8.5),
                    imdb_votes: Some(100_000),
                    ..Default::default()
                },
                &zero_weights,
                10_000.0,
                500.0,
                68.0
            )
            .is_none()
        );
        assert!(
            compute_composite_score(
                &MovieScores::default(),
                &ScoringWeights::default(),
                10_000.0,
                500.0,
                68.0
            )
            .is_none()
        );
    }

    #[test]
    fn missing_sources_renormalize_automatically() {
        let weights = ScoringWeights::default();
        let imdb_only = MovieScores {
            imdb_rating: Some(8.5),
            imdb_votes: Some(100_000),
            ..Default::default()
        };

        let breakdown = compute_composite_score(&imdb_only, &weights, 10_000.0, 500.0, 68.0)
            .expect("should produce score");
        let expected = bayesian_shrink(8.5, 100_000, 10_000.0, 68.0);

        assert_eq!(breakdown.source_count, 1);
        assert!((breakdown.composite - expected).abs() < 1e-9);
    }

    #[test]
    fn audience_critic_slider_flips_ranking_on_divisive_films() {
        let critic_darling = MovieScores {
            imdb_rating: Some(7.0),
            imdb_votes: Some(150_000),
            metacritic: Some(95),
            rt_critic: Some(98),
            rt_audience: Some(62),
            ..Default::default()
        };
        let crowd_pleaser = MovieScores {
            imdb_rating: Some(8.5),
            imdb_votes: Some(400_000),
            metacritic: Some(55),
            rt_critic: Some(58),
            rt_audience: Some(94),
            ..Default::default()
        };

        let audience_weights = ScoringWeights::from_audience_critic_balance(0.0);
        let critic_weights = ScoringWeights::from_audience_critic_balance(1.0);

        let a_aud =
            compute_composite_score(&critic_darling, &audience_weights, 10_000.0, 500.0, 68.0)
                .unwrap()
                .composite;
        let b_aud =
            compute_composite_score(&crowd_pleaser, &audience_weights, 10_000.0, 500.0, 68.0)
                .unwrap()
                .composite;
        assert!(b_aud > a_aud);

        let a_crit =
            compute_composite_score(&critic_darling, &critic_weights, 10_000.0, 500.0, 68.0)
                .unwrap()
                .composite;
        let b_crit =
            compute_composite_score(&crowd_pleaser, &critic_weights, 10_000.0, 500.0, 68.0)
                .unwrap()
                .composite;
        assert!(a_crit > b_crit);
    }

    #[test]
    fn serendipity_dial_surfaces_hidden_gems_when_alpha_increases() {
        let b0 = serendipity_gem_score(86.0, 1.0, 2_000_000, 0.0);
        let g0 = serendipity_gem_score(82.0, 1.0, 4_000, 0.0);
        assert!(b0 > g0);

        let b_ser = serendipity_gem_score(86.0, 1.0, 2_000_000, 0.65);
        let g_ser = serendipity_gem_score(82.0, 1.0, 4_000, 0.65);
        assert!(g_ser > b_ser);
    }

    #[test]
    fn sql_dynamic_score_matches_rust_composite_score_even_with_out_of_range_values() {
        use crate::db::Database;
        use crate::db::movies::{BrowseFilter, ImdbMovieInput};

        let db = Database::open_in_memory().unwrap();
        let cfg = ScoringConfig::default();
        db.bulk_upsert_imdb_movies(
            &[ImdbMovieInput {
                imdb_id: "tt0068646".into(),
                title: "The Godfather".into(),
                original_title: None,
                year: Some(1972),
                runtime_min: Some(175),
                genres: vec!["Crime".into(), "Drama".into()],
                imdb_rating: 9.2,
                imdb_votes: 2_000_000,
            }],
            &cfg,
        )
        .unwrap();

        // Inject extreme out-of-range values to verify SQL clamping matches Rust clamping
        {
            let conn = db.conn().unwrap();
            conn.execute(
                "UPDATE movies SET imdb_rating = 11.5, tmdb_rating = 8.7, tmdb_votes = 20000, metacritic = 120, rt_critic = -5, rt_audience = 98 WHERE imdb_id = 'tt0068646'",
                [],
            )
            .unwrap();
        }

        let weights = ScoringWeights::from_audience_critic_balance(0.65);
        let expected = compute_composite_score(
            &MovieScores {
                imdb_rating: Some(11.5),
                imdb_votes: Some(2_000_000),
                tmdb_rating: Some(8.7),
                tmdb_votes: Some(20_000),
                metacritic: Some(120),
                rt_critic: Some(-5),
                rt_audience: Some(98),
            },
            &weights,
            -100.0,
            cfg.tmdb_prior_votes,
            cfg.global_mean,
        )
        .unwrap();

        let matched = db
            .browse_movies(
                &BrowseFilter {
                    min_score: Some(expected.composite - 0.001),
                    limit: 10,
                    weights: weights.clone(),
                    imdb_prior_votes: -100.0,
                    tmdb_prior_votes: cfg.tmdb_prior_votes,
                    global_mean: cfg.global_mean,
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        assert_eq!(matched.total, 1);

        let excluded = db
            .browse_movies(
                &BrowseFilter {
                    min_score: Some(expected.composite + 0.001),
                    limit: 10,
                    weights,
                    imdb_prior_votes: -100.0,
                    tmdb_prior_votes: cfg.tmdb_prior_votes,
                    global_mean: cfg.global_mean,
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        assert_eq!(excluded.total, 0);
    }
}
