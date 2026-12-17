// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Deterministic "Tonight Picker" dealing 3 runtime-bounded, director-diverse owned unwatched recommendations.

use std::collections::HashMap;

use anyhow::Result;
use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlValue;
use serde::{Deserialize, Serialize};

use crate::db::Database;
use crate::db::movies::LibraryInfo;
use crate::engine::calibration::get_cached_critic_state;
use crate::engine::genome::{
    CandidateFeatures, batch_load_craft_credits, batch_load_movie_keywords,
    get_cached_genome_profile, score_candidate_against_genome,
};
use crate::engine::scoring::serendipity_gem_score;

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TonightScope {
    #[default]
    LibraryUnwatched,
    Discover,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TonightTone {
    #[default]
    Any,
    TenseBleak,
    HypnoticVibes,
    KineticFun,
}

#[derive(Debug, Clone, Default)]
pub struct TonightQuery {
    pub scope: TonightScope,
    pub max_runtime_min: Option<i32>,
    pub tone: TonightTone,
    pub serendipity: f64,
    pub offset: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct TonightPick {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub runtime_min: Option<i32>,
    pub genres: Vec<String>,
    pub poster_path: Option<String>,
    pub overview: Option<String>,
    pub composite_score: Option<f64>,
    pub predicted_score: Option<f64>,
    pub tonight_score: f64,
    /// Plain-English deterministic receipt explaining why this film was selected
    pub receipt: String,
    pub reasons: Vec<String>,
    pub library: LibraryInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<crate::db::transfers::TransferSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TonightResponse {
    pub scope: TonightScope,
    pub tone: TonightTone,
    pub max_runtime_min: Option<i32>,
    pub serendipity: f64,
    pub total_candidates: usize,
    pub picks: Vec<TonightPick>,
}

/// Deterministic 10 PM "Tonight Picker": returns up to 3 high-confidence explained picks
/// over either `In Library - Unwatched` or `Discover` with zero LLM calls and zero full-table scans.
pub fn pick_tonight_movies(
    db: &Database,
    query: &TonightQuery,
    jellyfin_public_url: Option<&str>,
) -> Result<TonightResponse> {
    let alpha = if query.serendipity.is_finite() {
        query.serendipity.clamp(0.0, 1.5)
    } else {
        0.25
    };

    // Generation-cached Taste Genome weights + personalized y_hat predictions (sub-microsecond hits)
    let genome_profile = get_cached_genome_profile(db)?;
    let critic_state = get_cached_critic_state(db)?;
    let yhat_map = &critic_state.yhat_map;

    let conn = db.conn()?;

    let mut sql_params: Vec<SqlValue> = Vec::new();
    let runtime_clause = if let Some(cap) = query.max_runtime_min.filter(|&c| c > 0) {
        sql_params.push(SqlValue::Integer(i64::from(cap)));
        "AND m.runtime_min IS NOT NULL AND m.runtime_min <= ?"
    } else {
        ""
    };

    let sql = match query.scope {
        TonightScope::LibraryUnwatched => format!(
            "SELECT
                m.imdb_id, m.tmdb_id, m.title, m.year, m.runtime_min, m.genres_json,
                m.countries_json, m.original_lang, m.poster_path, m.overview,
                m.imdb_votes, m.composite_score,
                COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
                COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
                l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
                COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
                l.media_source AS media_source, l.media_url AS media_url
             FROM movies m
             JOIN library_state l ON l.imdb_id = m.imdb_id
             WHERE (l.has_file = 1 OR l.jellyfin_id IS NOT NULL)
               AND l.watched = 0
               {runtime_clause}
             ORDER BY m.composite_score DESC NULLS LAST, m.imdb_id ASC"
        ),
        TonightScope::Discover => format!(
            "SELECT
                m.imdb_id, m.tmdb_id, m.title, m.year, m.runtime_min, m.genres_json,
                m.countries_json, m.original_lang, m.poster_path, m.overview,
                m.imdb_votes, m.composite_score,
                COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
                COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
                l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
                COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
                l.media_source AS media_source, l.media_url AS media_url
             FROM movies m
             LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
             WHERE COALESCE(l.watched, 0) = 0
               AND m.composite_score IS NOT NULL
               {runtime_clause}
             ORDER BY m.composite_score DESC, COALESCE(m.imdb_votes, 0) DESC, m.imdb_id ASC
             LIMIT 1500"
        ),
    };

    struct RawCandidate {
        imdb_id: String,
        tmdb_id: Option<i64>,
        title: String,
        year: Option<i32>,
        runtime_min: Option<i32>,
        genres: Vec<String>,
        countries: Vec<String>,
        original_lang: Option<String>,
        poster_path: Option<String>,
        overview: Option<String>,
        imdb_votes: Option<i64>,
        composite_score: Option<f64>,
        library: LibraryInfo,
    }

    let mut raw_cands = Vec::new();
    {
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(sql_params.iter()), |r| {
            let genres_json: String = r.get(5)?;
            let countries_json: String = r.get(6)?;
            Ok(RawCandidate {
                imdb_id: r.get(0)?,
                tmdb_id: r.get(1)?,
                title: r.get(2)?,
                year: r.get(3)?,
                runtime_min: r.get(4)?,
                genres: serde_json::from_str(&genres_json).unwrap_or_default(),
                countries: serde_json::from_str(&countries_json).unwrap_or_default(),
                original_lang: r.get(7)?,
                poster_path: r.get(8)?,
                overview: r.get(9)?,
                imdb_votes: r.get(10)?,
                composite_score: r.get(11)?,
                library: LibraryInfo::from_row_at(r, 12, jellyfin_public_url)?,
            })
        })?;
        for row in rows {
            raw_cands.push(row?);
        }
    }

    // Batch-load craft credits for all candidates (needed for director diversity + genome fit)
    let cand_ids: Vec<String> = raw_cands.iter().map(|c| c.imdb_id.clone()).collect();
    let cand_credits = batch_load_craft_credits(&conn, &cand_ids)?;
    let need_keywords = query.tone != TonightTone::Any
        || genome_profile
            .effective_weights
            .keys()
            .any(|k| k.starts_with("keyword:"));
    let cand_keywords = if need_keywords {
        batch_load_movie_keywords(&conn, &cand_ids)?
    } else {
        HashMap::new()
    };

    let runtime_cap = query.max_runtime_min.filter(|&c| c > 0);
    let mut scored_picks: Vec<(TonightPick, Vec<i64>)> = Vec::new();
    for c in raw_cands {
        if let Some(cap) = runtime_cap
            && c.runtime_min.is_none_or(|rt| rt > cap)
        {
            continue;
        }
        let kws_raw = cand_keywords
            .get(&c.imdb_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let kw_lower: Vec<String> = kws_raw
            .iter()
            .map(|(_, k)| k.to_ascii_lowercase())
            .collect();

        let (tone_fit, tone_reason) =
            score_tone(query.tone, &c.genres, &kw_lower, &c.library.jellyfin_tags);
        if query.tone != TonightTone::Any && tone_fit <= 0.0 {
            continue;
        }

        let base_quality = c.composite_score.unwrap_or(68.0);
        let predicted = yhat_map.get(&c.imdb_id).copied();
        let quality = match predicted {
            Some(yh) => 0.55 * yh + 0.45 * base_quality,
            None => base_quality,
        };

        let creds = cand_credits
            .get(&c.imdb_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let director_ids: Vec<i64> = creds
            .iter()
            .filter(|(_, _, role)| role == "director")
            .map(|(pid, _, _)| *pid)
            .collect();
        let (genome_fit, matched_feats) = if !genome_profile.effective_weights.is_empty() {
            score_candidate_against_genome(
                &genome_profile.effective_weights,
                &CandidateFeatures {
                    year: c.year,
                    genres: &c.genres,
                    countries: &c.countries,
                    original_lang: c.original_lang.as_deref(),
                    jellyfin_tags: &c.library.jellyfin_tags,
                    credits: creds,
                    keywords: kws_raw,
                },
            )
        } else {
            (0.0, Vec::new())
        };
        let taste_mult = 1.0 + (genome_fit * 0.9).min(0.8);

        let gem = serendipity_gem_score(quality, taste_mult, c.imdb_votes.unwrap_or(0), alpha);
        let tonight_score = ((gem * (1.0 + 0.25 * tone_fit)) * 10.0).round() / 10.0;

        let mut reasons = Vec::new();
        if c.library.jellyfin_id.is_some() {
            let server_label = match c.library.media_source.as_deref() {
                Some("plex") => "Plex",
                Some("emby") => "Emby",
                _ => "Jellyfin",
            };
            reasons.push(format!("Unwatched in {server_label}"));
        } else if c.library.has_file {
            reasons.push("On Disk - Unwatched".to_string());
        } else {
            reasons.push("Discover Pick".to_string());
        }
        if let Some(rt) = c.runtime_min {
            reasons.push(format!("{rt} min"));
        }
        if let Some(tr) = tone_reason {
            reasons.push(tr);
        }
        if let Some(first_feat) = matched_feats.first() {
            reasons.push(format!("Genome: {first_feat}"));
        }
        if let Some(yh) = predicted {
            reasons.push(format!("Match {yh:.0}/100"));
        } else if let Some(cs) = c.composite_score {
            reasons.push(format!("Score {cs:.0}/100"));
        }

        let receipt = reasons.join(" | ");

        scored_picks.push((
            TonightPick {
                imdb_id: c.imdb_id,
                tmdb_id: c.tmdb_id,
                title: c.title,
                year: c.year,
                runtime_min: c.runtime_min,
                genres: c.genres,
                poster_path: c.poster_path,
                overview: c.overview,
                composite_score: c.composite_score.map(|s| (s * 10.0).round() / 10.0),
                predicted_score: predicted,
                tonight_score,
                receipt,
                reasons,
                library: c.library,
                transfer: None,
            },
            director_ids,
        ));
    }

    scored_picks.sort_by(|a, b| {
        b.0.tonight_score
            .total_cmp(&a.0.tonight_score)
            .then_with(|| a.0.imdb_id.cmp(&b.0.imdb_id))
    });

    let total_candidates = scored_picks.len();
    // Overflow-safe modulo pagination + max 1 film per director per 3-card hand
    let mut picks: Vec<TonightPick> = if total_candidates == 0 {
        Vec::new()
    } else {
        let start = (((query.offset as u128) % (total_candidates as u128)) * 3
            % (total_candidates as u128)) as usize;
        let take_n = 3.min(total_candidates);
        let mut selected: Vec<TonightPick> = Vec::with_capacity(take_n);
        let mut fallback: Vec<TonightPick> = Vec::new();
        let mut used_directors: std::collections::HashSet<i64> = std::collections::HashSet::new();

        for i in 0..total_candidates {
            let idx = (start + i) % total_candidates;
            let (ref pick, ref dirs) = scored_picks[idx];
            let shares_director =
                !dirs.is_empty() && dirs.iter().any(|d| used_directors.contains(d));
            if shares_director {
                if fallback.len() < take_n {
                    fallback.push(pick.clone());
                }
                continue;
            }
            for d in dirs {
                used_directors.insert(*d);
            }
            selected.push(pick.clone());
            if selected.len() == take_n {
                break;
            }
        }
        for fb in fallback {
            if selected.len() >= take_n {
                break;
            }
            selected.push(fb);
        }
        selected
    };

    drop(conn);
    if !picks.is_empty() {
        let ids: Vec<String> = picks.iter().map(|p| p.imdb_id.clone()).collect();
        let mut tmap = db.load_transfer_summaries(&ids)?;
        for p in &mut picks {
            p.transfer = tmap.remove(&p.imdb_id);
        }
    }

    Ok(TonightResponse {
        scope: query.scope,
        tone: query.tone,
        max_runtime_min: query.max_runtime_min.filter(|&c| c > 0),
        serendipity: alpha,
        total_candidates,
        picks,
    })
}

fn score_tone(
    tone: TonightTone,
    genres: &[String],
    keywords: &[String],
    jellyfin_tags: &[String],
) -> (f64, Option<String>) {
    let g_lower: Vec<String> = genres.iter().map(|g| g.to_ascii_lowercase()).collect();
    let t_lower: Vec<String> = jellyfin_tags
        .iter()
        .map(|t| t.to_ascii_lowercase())
        .collect();

    let has_any = |haystack: &[String], needles: &[&str]| -> bool {
        haystack
            .iter()
            .any(|h| needles.iter().any(|n| h.contains(n)))
    };

    match tone {
        TonightTone::Any => (0.5, None),
        TonightTone::TenseBleak => {
            let mut s = 0.0;
            if has_any(
                &g_lower,
                &["thriller", "crime", "horror", "mystery", "war", "film-noir"],
            ) {
                s += 0.6;
            }
            if has_any(
                keywords,
                &[
                    "noir",
                    "paranoia",
                    "revenge",
                    "conspiracy",
                    "bleak",
                    "dystopia",
                ],
            ) || has_any(&t_lower, &["tense", "dark", "bleak", "noir"])
            {
                s += 0.6;
            }
            (s, (s > 0.0).then(|| "Tone: Tense / Bleak".to_string()))
        }
        TonightTone::HypnoticVibes => {
            let mut s = 0.0;
            if has_any(
                &g_lower,
                &["sci-fi", "drama", "fantasy", "music", "mystery"],
            ) {
                s += 0.5;
            }
            if has_any(
                keywords,
                &[
                    "cyberpunk",
                    "dream",
                    "neon",
                    "surreal",
                    "atmospheric",
                    "meditative",
                    "synth",
                ],
            ) || has_any(
                &t_lower,
                &["vibes", "atmospheric", "hypnotic", "cyberpunk", "chill"],
            ) {
                s += 0.8;
            }
            (s, (s > 0.0).then(|| "Tone: Hypnotic / Vibes".to_string()))
        }
        TonightTone::KineticFun => {
            let mut s = 0.0;
            if has_any(
                &g_lower,
                &["action", "adventure", "comedy", "animation", "sport"],
            ) {
                s += 0.6;
            }
            if has_any(
                keywords,
                &["heist", "martial arts", "chase", "buddy", "road trip"],
            ) || has_any(&t_lower, &["fun", "popcorn", "kinetic", "action"])
            {
                s += 0.6;
            }
            (s, (s > 0.0).then(|| "Tone: Kinetic / Fun".to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::JellyfinMovieState;
    use crate::db::movies::ImdbMovieInput;
    use crate::engine::scoring::ScoringConfig;

    #[test]
    fn tonight_picker_handles_runtime_null_extreme_offset_and_unwatched_genome() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();

        db.bulk_upsert_imdb_movies(
            &[
                ImdbMovieInput {
                    imdb_id: "tt0780504".into(),
                    title: "Drive".into(),
                    original_title: None,
                    year: Some(2011),
                    runtime_min: Some(100),
                    genres: vec!["Crime".into(), "Drama".into()],
                    imdb_rating: 7.8,
                    imdb_votes: 710_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0056172".into(),
                    title: "Lawrence of Arabia".into(),
                    original_title: None,
                    year: Some(1962),
                    runtime_min: Some(227),
                    genres: vec!["Adventure".into(), "Drama".into()],
                    imdb_rating: 8.3,
                    imdb_votes: 315_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0009999".into(),
                    title: "Unknown Runtime".into(),
                    original_title: None,
                    year: Some(2020),
                    runtime_min: None,
                    genres: vec!["Drama".into()],
                    imdb_rating: 8.5,
                    imdb_votes: 50_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0133093".into(),
                    title: "The Matrix".into(),
                    original_title: None,
                    year: Some(1999),
                    runtime_min: Some(136),
                    genres: vec!["Action".into(), "Sci-Fi".into()],
                    imdb_rating: 8.7,
                    imdb_votes: 2_100_000,
                },
            ],
            &scoring,
        )
        .unwrap();

        db.sync_jellyfin_library(&[
            JellyfinMovieState {
                imdb_id: Some("tt0780504".into()),
                tmdb_id: None,
                jellyfin_id: "jf-drive".into(),
                watched: false,
                play_count: 0,
                favorite: false,
                tags: vec!["Vibes".into()],
            },
            JellyfinMovieState {
                imdb_id: Some("tt0056172".into()),
                tmdb_id: None,
                jellyfin_id: "jf-lawrence".into(),
                watched: false,
                play_count: 0,
                favorite: false,
                tags: vec![],
            },
            JellyfinMovieState {
                imdb_id: Some("tt0009999".into()),
                tmdb_id: None,
                jellyfin_id: "jf-unknown".into(),
                watched: false,
                play_count: 0,
                favorite: false,
                tags: vec!["Vibes".into()],
            },
            JellyfinMovieState {
                imdb_id: Some("tt0133093".into()),
                tmdb_id: None,
                jellyfin_id: "jf-matrix".into(),
                watched: true,
                play_count: 3,
                favorite: true,
                tags: vec!["Vibes".into()],
            },
        ])
        .unwrap();

        // Unknown runtime must be excluded when max_runtime_min is set; offset=usize::MAX must NOT overflow!
        let res = pick_tonight_movies(
            &db,
            &TonightQuery {
                scope: TonightScope::LibraryUnwatched,
                max_runtime_min: Some(110),
                tone: TonightTone::HypnoticVibes,
                serendipity: 0.2,
                offset: usize::MAX,
            },
            Some("http://jf.local"),
        )
        .unwrap();

        assert_eq!(res.picks.len(), 1);
        assert_eq!(res.picks[0].imdb_id, "tt0780504");
        assert!(res.picks[0].receipt.contains("Unwatched in Jellyfin"));
        assert!(res.picks[0].receipt.contains("Genome:"));
    }

    #[test]
    fn tonight_enforces_strict_runtime_cap_and_director_diversity() {
        use crate::db::credits::{CreditInput, PersonInput, TmdbEnrichmentInput};

        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();

        db.bulk_upsert_imdb_movies(
            &[
                ImdbMovieInput {
                    imdb_id: "tt2000001".into(),
                    title: "Ozu Film 1".into(),
                    original_title: None,
                    year: Some(1949),
                    runtime_min: Some(108),
                    genres: vec!["Drama".into()],
                    imdb_rating: 8.6,
                    imdb_votes: 50_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt2000002".into(),
                    title: "Ozu Film 2".into(),
                    original_title: None,
                    year: Some(1951),
                    runtime_min: Some(115),
                    genres: vec!["Drama".into()],
                    imdb_rating: 8.5,
                    imdb_votes: 45_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt2000003".into(),
                    title: "Early Summer Over Cap".into(),
                    original_title: None,
                    year: Some(1951),
                    runtime_min: Some(125),
                    genres: vec!["Drama".into()],
                    imdb_rating: 8.8,
                    imdb_votes: 40_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt2000004".into(),
                    title: "Kurosawa Film".into(),
                    original_title: None,
                    year: Some(1950),
                    runtime_min: Some(88),
                    genres: vec!["Drama".into()],
                    imdb_rating: 8.2,
                    imdb_votes: 180_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt2000005".into(),
                    title: "Mizoguchi Film".into(),
                    original_title: None,
                    year: Some(1953),
                    runtime_min: Some(97),
                    genres: vec!["Drama".into()],
                    imdb_rating: 8.1,
                    imdb_votes: 35_000,
                },
            ],
            &scoring,
        )
        .unwrap();

        let ozu = PersonInput {
            tmdb_person_id: 10,
            imdb_nconst: None,
            name: "Yasujiro Ozu".into(),
            profile_path: None,
        };
        let kuro = PersonInput {
            tmdb_person_id: 20,
            imdb_nconst: None,
            name: "Akira Kurosawa".into(),
            profile_path: None,
        };
        let mizo = PersonInput {
            tmdb_person_id: 30,
            imdb_nconst: None,
            name: "Kenji Mizoguchi".into(),
            profile_path: None,
        };

        for (id, tmdb_id, rt, dir) in [
            ("tt2000001", 201, 108, &ozu),
            ("tt2000002", 202, 115, &ozu),
            ("tt2000003", 203, 125, &ozu),
            ("tt2000004", 204, 88, &kuro),
            ("tt2000005", 205, 97, &mizo),
        ] {
            db.save_tmdb_enrichment(
                &TmdbEnrichmentInput {
                    imdb_id: id.into(),
                    tmdb_id,
                    title: None,
                    original_title: None,
                    year: Some(1950),
                    runtime_min: Some(rt),
                    genres: vec!["Drama".into()],
                    countries: vec!["JP".into()],
                    original_lang: Some("ja".into()),
                    poster_path: None,
                    backdrop_path: None,
                    overview: None,
                    tagline: None,
                    tmdb_collection_id: None,
                    tmdb_collection_name: None,
                    tmdb_collection_poster: None,
                    tmdb_rating: None,
                    tmdb_votes: None,
                    credits: vec![CreditInput {
                        person: dir.clone(),
                        role: "director".into(),
                        billing_order: 0,
                    }],
                    keywords: vec![],
                    recommended_tmdb_ids: vec![],
                },
                &scoring,
            )
            .unwrap();
        }

        let res = pick_tonight_movies(
            &db,
            &TonightQuery {
                scope: TonightScope::Discover,
                max_runtime_min: Some(120),
                tone: TonightTone::Any,
                serendipity: 0.0,
                offset: 0,
            },
            None,
        )
        .unwrap();

        assert_eq!(res.picks.len(), 3);
        // 125-min film must never appear under <= 120m
        assert!(
            res.picks
                .iter()
                .all(|p| p.runtime_min.unwrap_or(999) <= 120)
        );
        assert!(!res.picks.iter().any(|p| p.imdb_id == "tt2000003"));
        // At most one Ozu film in the 3-card hand
        let ozu_count = res
            .picks
            .iter()
            .filter(|p| p.imdb_id == "tt2000001" || p.imdb_id == "tt2000002")
            .count();
        assert_eq!(
            ozu_count, 1,
            "should deal at most 1 film per director per hand"
        );
    }
}
