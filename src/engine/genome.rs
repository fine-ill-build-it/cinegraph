// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Zero-AI TF-IDF Taste Genome profiling, Filmography Gap detection, and Country/Decade Blindspot Radar.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::Arc;

use anyhow::{Context, Result};
use jiff::Timestamp;
use rayon::prelude::*;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params, params_from_iter};
use rustc_hash::FxHashSet;
use serde::{Deserialize, Serialize};

use crate::db::Database;
use crate::db::movies::LibraryInfo;
use crate::engine::scoring::serendipity_gem_score;

const BATCH_CHUNK_SIZE: usize = 400;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GenomeOverride {
    pub feature_key: String,
    pub feature_type: String,
    pub label: String,
    /// User boost multiplier in [0.0, 3.0] (1.0 = neutral)
    pub multiplier: f64,
    pub muted: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct GenomeFeature {
    pub feature_key: String,
    pub feature_type: String,
    pub label: String,
    pub user_count: usize,
    pub corpus_count: usize,
    pub base_tfidf: f64,
    pub multiplier: f64,
    pub muted: bool,
    pub effective_weight: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct GenomeDiscoveryItem {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub runtime_min: Option<i32>,
    pub genres: Vec<String>,
    pub poster_path: Option<String>,
    pub imdb_rating: Option<f64>,
    pub imdb_votes: Option<i64>,
    pub composite_score: f64,
    pub genome_fit: f64,
    pub gem_score: f64,
    pub matched_features: Vec<String>,
    pub library: LibraryInfo,
}

#[derive(Debug, Clone, Serialize)]
pub struct FilmographyGap {
    pub person_id: i64,
    pub person_name: String,
    pub role: String,
    pub watched_count: usize,
    pub total_catalog_count: usize,
    pub completion_pct: f64,
    pub missing_imdb_id: String,
    pub missing_tmdb_id: Option<i64>,
    pub missing_title: String,
    pub missing_year: Option<i32>,
    pub missing_score: Option<f64>,
    pub missing_in_library: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BlindspotItem {
    pub category: String,
    pub bucket: String,
    pub watched_in_bucket: usize,
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub composite_score: Option<f64>,
    pub genome_fit: f64,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TasteGenomeReport {
    pub positive_library_count: usize,
    pub corpus_count: usize,
    pub serendipity_alpha: f64,
    pub top_features: Vec<GenomeFeature>,
    pub recommendations: Vec<GenomeDiscoveryItem>,
    pub filmography_gaps: Vec<FilmographyGap>,
    pub blindspots: Vec<BlindspotItem>,
}

/// Lightweight computed TF-IDF feature profile reusable by `tonight.rs` without hydrating recommendations.
pub struct ComputedGenomeProfile {
    pub positive_library_count: usize,
    pub corpus_count: usize,
    pub top_features: Vec<GenomeFeature>,
    /// `feature_key -> (effective_weight, pretty_label)`
    pub effective_weights: HashMap<String, (f64, String)>,
    pub watched_by_decade: HashMap<i32, usize>,
    pub watched_by_country: HashMap<String, usize>,
}

impl Database {
    pub fn list_genome_overrides(&self) -> Result<Vec<GenomeOverride>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT feature_key, feature_type, label, multiplier, muted
             FROM genome_overrides
             ORDER BY updated_at DESC, feature_key ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(GenomeOverride {
                feature_key: r.get(0)?,
                feature_type: r.get(1)?,
                label: r.get(2)?,
                multiplier: r.get(3)?,
                muted: r.get::<_, i64>(4)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn upsert_genome_override(&self, ov: &GenomeOverride) -> Result<()> {
        let conn = self.conn()?;
        let mult = if ov.multiplier.is_finite() {
            ov.multiplier.clamp(0.0, 3.0)
        } else {
            1.0
        };
        conn.execute(
            "INSERT INTO genome_overrides (feature_key, feature_type, label, multiplier, muted, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(feature_key) DO UPDATE SET
                 feature_type = excluded.feature_type,
                 label = excluded.label,
                 multiplier = excluded.multiplier,
                 muted = excluded.muted,
                 updated_at = excluded.updated_at",
            params![
                ov.feature_key,
                ov.feature_type,
                ov.label,
                mult,
                i64::from(ov.muted),
                Timestamp::now().to_string(),
            ],
        )
        .context("failed to upsert genome override")?;
        drop(conn);
        self.bump_genome();
        Ok(())
    }

    pub fn delete_genome_override(&self, feature_key: &str) -> Result<bool> {
        let conn = self.conn()?;
        let changed = conn.execute(
            "DELETE FROM genome_overrides WHERE feature_key = ?1",
            params![feature_key],
        )?;
        drop(conn);
        if changed > 0 {
            self.bump_genome();
        }
        Ok(changed > 0)
    }
}

pub type GenomeProfile = ComputedGenomeProfile;

/// Returns a generation-cached `ComputedGenomeProfile` (sub-microsecond on repeated calls).
pub fn get_cached_genome_profile(db: &Database) -> Result<Arc<ComputedGenomeProfile>> {
    if let Some(cached) = db.cache().get_genome_profile() {
        return Ok(cached);
    }
    let key = db.cache().genome_key();
    let computed = compute_genome_profile(db)?;
    Ok(db.cache().set_genome_profile(key, computed))
}

/// Computes the user's TF-IDF Taste Genome strictly from their positive library & rating rows
/// (O(library) instead of O(500k catalog)), querying corpus DF via SQL only for active features.
pub fn compute_genome_profile(db: &Database) -> Result<ComputedGenomeProfile> {
    let overrides: HashMap<String, GenomeOverride> = db
        .list_genome_overrides()?
        .into_iter()
        .map(|o| (o.feature_key.clone(), o))
        .collect();
    let conn = db.conn()?;

    let corpus_count: i64 = conn.query_row("SELECT COUNT(*) FROM movies", [], |r| r.get(0))?;
    let corpus_usize = usize::try_from(corpus_count.max(0)).unwrap_or(0);

    // Load ONLY user-signal movies (library_state OR user_ratings)
    struct PositiveMovie {
        imdb_id: String,
        year: Option<i32>,
        genres: Vec<String>,
        countries: Vec<String>,
        original_lang: Option<String>,
        jellyfin_tags: Vec<String>,
        has_file: bool,
        watched: bool,
        user_weight: f64,
    }

    let mut pos_movies: Vec<PositiveMovie> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT
                m.imdb_id, m.year, m.genres_json, m.countries_json, m.original_lang,
                COALESCE(l.has_file, 0), COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
                COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
                ur.score_0_100
             FROM movies m
             LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
             LEFT JOIN user_ratings ur ON ur.imdb_id = m.imdb_id AND ur.skipped = 0
             WHERE l.imdb_id IS NOT NULL OR ur.imdb_id IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| {
            let genres_json: String = r.get(2)?;
            let countries_json: String = r.get(3)?;
            let tags_json: String = r.get(9)?;
            let has_file = r.get::<_, i64>(5)? != 0;
            let watched = r.get::<_, i64>(6)? != 0;
            let play_count: i64 = r.get(7)?;
            let favorite = r.get::<_, i64>(8)? != 0;
            let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
            let user_score: Option<f64> = r.get(10)?;

            let mut uw = 0.0;
            if watched {
                uw += 1.0;
            }
            if play_count >= 2 {
                uw += 0.6;
            }
            if favorite {
                uw += 1.2;
            }
            if !tags.is_empty() {
                uw += 0.5;
            }
            if let Some(s) = user_score.filter(|v| v.is_finite()) {
                if s >= 75.0 {
                    uw += 1.0 + (s - 75.0) / 25.0;
                } else if s <= 40.0 {
                    uw = 0.0;
                }
            }

            Ok(PositiveMovie {
                imdb_id: r.get(0)?,
                year: r.get(1)?,
                genres: serde_json::from_str(&genres_json).unwrap_or_default(),
                countries: serde_json::from_str(&countries_json).unwrap_or_default(),
                original_lang: r.get(4)?,
                jellyfin_tags: tags,
                has_file,
                watched,
                user_weight: uw,
            })
        })?;
        for row in rows {
            pos_movies.push(row?);
        }
    }

    let mut positive_count = pos_movies.iter().filter(|m| m.user_weight > 0.0).count();
    if positive_count == 0 {
        for m in &mut pos_movies {
            if m.has_file {
                m.user_weight = 0.8;
                positive_count += 1;
            }
        }
    }

    let mut watched_by_decade: HashMap<i32, usize> = HashMap::new();
    let mut watched_by_country: HashMap<String, usize> = HashMap::new();
    for m in &pos_movies {
        if m.watched || m.user_weight >= 1.0 {
            if let Some(y) = m.year {
                *watched_by_decade.entry((y / 10) * 10).or_default() += 1;
            }
            if let Some(primary) =
                primary_country_for_cinema(&m.countries, m.original_lang.as_deref())
            {
                *watched_by_country.entry(primary).or_default() += 1;
            }
        }
    }

    let positive_ids: Vec<String> = pos_movies
        .iter()
        .filter(|m| m.user_weight > 0.0)
        .map(|m| m.imdb_id.clone())
        .collect();

    // Load credits & keywords ONLY for positive user movies (batched IN)
    let pos_credits = batch_load_craft_credits(&conn, &positive_ids)?;
    let pos_keywords = batch_load_movie_keywords(&conn, &positive_ids)?;

    struct FeatAccum {
        feature_type: String,
        label: String,
        user_tf: f64,
        user_count: usize,
    }
    let mut feat_tf: HashMap<String, FeatAccum> = HashMap::new();
    let total_user_weight: f64 = pos_movies
        .iter()
        .map(|m| m.user_weight)
        .sum::<f64>()
        .max(1.0);

    for m in &pos_movies {
        if m.user_weight <= 0.0 {
            continue;
        }
        let mut feats = build_base_features(
            m.year,
            &m.genres,
            &m.countries,
            m.original_lang.as_deref(),
            &m.jellyfin_tags,
        );
        let tag_norms: HashSet<String> = m
            .jellyfin_tags
            .iter()
            .filter_map(|t| normalize_tag(t))
            .collect();
        if let Some(creds) = pos_credits.get(&m.imdb_id) {
            for (pid, pname, role) in creds {
                feats.push((format!("{role}:{pid}"), role.clone(), pname.clone()));
            }
        }
        if let Some(kws) = pos_keywords.get(&m.imdb_id) {
            for (kid, kname) in kws {
                let norm_kw = kname.trim().to_ascii_lowercase();
                if norm_kw.is_empty()
                    || is_boilerplate_keyword(&norm_kw)
                    || tag_norms.contains(&norm_kw)
                {
                    continue;
                }
                feats.push((format!("keyword:{kid}"), "keyword".into(), kname.clone()));
            }
        }

        let mut seen_in_doc: HashSet<String> = HashSet::new();
        for (key, ftype, label) in feats {
            if !seen_in_doc.insert(key.clone()) {
                continue;
            }
            let entry = feat_tf.entry(key).or_insert_with(|| FeatAccum {
                feature_type: ftype,
                label,
                user_tf: 0.0,
                user_count: 0,
            });
            entry.user_tf += m.user_weight;
            entry.user_count += 1;
        }
    }

    // Ensure explicit overrides with 0 watched count still appear
    for (k, ov) in &overrides {
        feat_tf.entry(k.clone()).or_insert_with(|| FeatAccum {
            feature_type: ov.feature_type.clone(),
            label: ov.label.clone(),
            user_tf: 0.0,
            user_count: 0,
        });
    }

    // Query corpus document frequency + per-feature-type populated denominators
    let (df_map, denoms) = compute_corpus_df(&conn, &feat_tf, corpus_usize, positive_count)?;

    let mut features_list: Vec<GenomeFeature> = Vec::with_capacity(feat_tf.len());
    let mut effective_weights: HashMap<String, (f64, String)> = HashMap::new();

    for (key, acc) in feat_tf {
        let corpus_df = df_map.get(&key).copied().unwrap_or(acc.user_count.max(1));
        let ov = overrides.get(&key);
        let (denom, type_prior) = match acc.feature_type.as_str() {
            "director" | "cinematographer" | "composer" => (denoms.with_credits, 1.9),
            "writer" => (denoms.with_credits, 1.4),
            "tag" => (denoms.with_tags, 1.5),
            "keyword" => (denoms.with_keywords, 1.15),
            "decade" => (denoms.all, 0.75),
            "genre" => (denoms.all, 0.7),
            "country" => (denoms.with_country, 0.45),
            "language" => (denoms.with_lang, 0.45),
            _ => (denoms.all, 0.65),
        };
        let denom_f = (denom.max(corpus_df).max(1)) as f64;
        let tf = acc.user_tf / total_user_weight;
        let idf = ((denom_f + 2.0) / (corpus_df as f64 + 1.0)).ln().max(0.0);
        let base_tfidf = tf * idf * type_prior;

        let (multiplier, muted) = ov.map(|o| (o.multiplier, o.muted)).unwrap_or((1.0, false));
        let effective = if muted {
            0.0
        } else if base_tfidf > 0.0 {
            base_tfidf * multiplier
        } else {
            0.15 * multiplier
        };

        if effective > 0.0 {
            effective_weights.insert(
                key.clone(),
                (
                    effective,
                    format_feature_chip(&acc.feature_type, &acc.label),
                ),
            );
        }

        features_list.push(GenomeFeature {
            feature_key: key,
            feature_type: acc.feature_type,
            label: acc.label,
            user_count: acc.user_count,
            corpus_count: corpus_df,
            base_tfidf: (base_tfidf * 1000.0).round() / 1000.0,
            multiplier,
            muted,
            effective_weight: (effective * 1000.0).round() / 1000.0,
        });
    }

    features_list.sort_by(|a, b| {
        b.effective_weight
            .total_cmp(&a.effective_weight)
            .then_with(|| b.user_count.cmp(&a.user_count))
            .then_with(|| a.feature_key.cmp(&b.feature_key))
    });

    Ok(ComputedGenomeProfile {
        positive_library_count: positive_count,
        corpus_count: corpus_usize,
        top_features: features_list,
        effective_weights,
        watched_by_decade,
        watched_by_country,
    })
}

pub struct CandidateFeatures<'a> {
    pub year: Option<i32>,
    pub genres: &'a [String],
    pub countries: &'a [String],
    pub original_lang: Option<&'a str>,
    pub jellyfin_tags: &'a [String],
    pub credits: &'a [(i64, String, String)],
    pub keywords: &'a [(i64, String)],
}

/// Scores a single candidate movie against `effective_weights`, deduplicating features cleanly.
pub fn score_candidate_against_genome(
    effective_weights: &HashMap<String, (f64, String)>,
    cand: &CandidateFeatures<'_>,
) -> (f64, Vec<String>) {
    let mut keys: FxHashSet<String> = FxHashSet::default();
    for (k, _, _) in build_base_features(
        cand.year,
        cand.genres,
        cand.countries,
        cand.original_lang,
        cand.jellyfin_tags,
    ) {
        keys.insert(k);
    }
    let tag_norms: FxHashSet<String> = cand
        .jellyfin_tags
        .iter()
        .filter_map(|t| normalize_tag(t))
        .collect();
    for (pid, _, role) in cand.credits {
        keys.insert(format!("{role}:{pid}"));
    }
    for (kid, kname) in cand.keywords {
        let norm_kw = kname.trim().to_ascii_lowercase();
        if !norm_kw.is_empty() && !is_boilerplate_keyword(&norm_kw) && !tag_norms.contains(&norm_kw)
        {
            keys.insert(format!("keyword:{kid}"));
        }
    }

    let mut matched: Vec<(bool, f64, String)> = Vec::new();
    let mut raw_fit = 0.0;
    for k in keys {
        if let Some((w, pretty)) = effective_weights.get(&k) {
            raw_fit += *w;
            let is_generic = k.starts_with("language:") || k.starts_with("country:");
            matched.push((!is_generic, *w, pretty.clone()));
        }
    }
    // Prefer craft/tag/keyword/genre explanations over generic language/country chips
    matched.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.total_cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    let labels = matched.into_iter().take(4).map(|(_, _, s)| s).collect();
    (raw_fit, labels)
}

#[derive(Clone)]
struct TopGenomeCandidate {
    gem_score: f64,
    composite_score: f64,
    genome_fit: f64,
    imdb_id: String,
    matched_features: Vec<String>,
}

impl PartialEq for TopGenomeCandidate {
    fn eq(&self, other: &Self) -> bool {
        self.gem_score.to_bits() == other.gem_score.to_bits()
            && self.composite_score.to_bits() == other.composite_score.to_bits()
            && self.imdb_id == other.imdb_id
    }
}
impl Eq for TopGenomeCandidate {}
impl PartialOrd for TopGenomeCandidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for TopGenomeCandidate {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .gem_score
            .total_cmp(&self.gem_score)
            .then_with(|| other.composite_score.total_cmp(&self.composite_score))
            .then_with(|| self.imdb_id.cmp(&other.imdb_id))
    }
}

/// Computes the inspectable TF-IDF Taste Genome, ranks unseen recommendations with Serendipity `alpha`
/// using bounded candidate selection (never loading all 500k movies/credits/keywords into RAM),
/// and detects Unfinished Filmography Gaps & Blindspots.
pub fn compute_taste_genome(
    db: &Database,
    serendipity_alpha: f64,
    limit: usize,
    jellyfin_public_url: Option<&str>,
) -> Result<TasteGenomeReport> {
    let profile = get_cached_genome_profile(db)?;
    let conn = db.conn()?;
    let alpha = if serendipity_alpha.is_finite() {
        serendipity_alpha.clamp(0.0, 1.5)
    } else {
        0.35
    };
    let target_limit = limit.clamp(1, 100);

    // 1. Bounded candidate pool: movies sharing top craftspeople/keywords + top-2000 quality unseen films
    let mut candidate_ids: HashSet<String> = HashSet::new();
    if !profile.effective_weights.is_empty() {
        let mut top_person_ids: Vec<i64> = Vec::new();
        let mut top_keyword_ids: Vec<i64> = Vec::new();
        for feat in profile
            .top_features
            .iter()
            .filter(|f| f.effective_weight > 0.0)
            .take(30)
        {
            if matches!(
                feat.feature_type.as_str(),
                "director" | "cinematographer" | "composer" | "writer"
            ) && let Some((_, id_s)) = feat.feature_key.split_once(':')
                && let Ok(pid) = id_s.parse::<i64>()
            {
                top_person_ids.push(pid);
            } else if feat.feature_type == "keyword"
                && let Some((_, id_s)) = feat.feature_key.split_once(':')
                && let Ok(kid) = id_s.parse::<i64>()
            {
                top_keyword_ids.push(kid);
            }
        }

        if !top_person_ids.is_empty() {
            let ph = vec!["?"; top_person_ids.len()].join(", ");
            let sql = format!(
                "SELECT DISTINCT mc.imdb_id
                 FROM movie_credits mc
                 LEFT JOIN library_state l ON l.imdb_id = mc.imdb_id
                 LEFT JOIN user_ratings ur ON ur.imdb_id = mc.imdb_id
                 WHERE mc.tmdb_person_id IN ({ph})
                   AND COALESCE(l.watched, 0) = 0
                   AND ur.imdb_id IS NULL
                 ORDER BY mc.imdb_id ASC
                 LIMIT 1000"
            );
            let p: Vec<SqlValue> = top_person_ids.into_iter().map(SqlValue::Integer).collect();
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(p.iter()), |r| r.get::<_, String>(0))?;
            for r in rows {
                candidate_ids.insert(r?);
            }
        }

        if !top_keyword_ids.is_empty() {
            let ph = vec!["?"; top_keyword_ids.len()].join(", ");
            let sql = format!(
                "SELECT mk.imdb_id
                 FROM movie_keywords mk
                 LEFT JOIN library_state l ON l.imdb_id = mk.imdb_id
                 LEFT JOIN user_ratings ur ON ur.imdb_id = mk.imdb_id
                 WHERE mk.keyword_id IN ({ph})
                   AND COALESCE(l.watched, 0) = 0
                   AND ur.imdb_id IS NULL
                 GROUP BY mk.imdb_id
                 ORDER BY COUNT(*) DESC, mk.imdb_id ASC
                 LIMIT 1000"
            );
            let p: Vec<SqlValue> = top_keyword_ids.into_iter().map(SqlValue::Integer).collect();
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(p.iter()), |r| r.get::<_, String>(0))?;
            for r in rows {
                candidate_ids.insert(r?);
            }
        }

        // Top quality unseen films so genre/decade/country matches are always represented
        {
            let mut stmt = conn.prepare(
                "SELECT m.imdb_id
                 FROM movies m
                 LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
                 LEFT JOIN user_ratings ur ON ur.imdb_id = m.imdb_id
                 WHERE m.composite_score IS NOT NULL
                   AND COALESCE(l.watched, 0) = 0
                   AND ur.imdb_id IS NULL
                 ORDER BY m.composite_score DESC, COALESCE(m.imdb_votes, 0) DESC, m.imdb_id ASC
                 LIMIT 1500",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for r in rows {
                candidate_ids.insert(r?);
            }
        }
    }

    let cand_vec: Vec<String> = candidate_ids.into_iter().collect();
    let cand_credits = batch_load_craft_credits(&conn, &cand_vec)?;
    let cand_keywords = batch_load_movie_keywords(&conn, &cand_vec)?;

    type RawCandRow = (
        String,
        Option<i32>,
        Vec<String>,
        Vec<String>,
        Option<String>,
        Option<i64>,
        f64,
        Vec<String>,
    );
    let mut fetched_cands: Vec<RawCandRow> = Vec::with_capacity(cand_vec.len());
    for chunk in cand_vec.chunks(BATCH_CHUNK_SIZE) {
        let ph = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT m.imdb_id, m.year, m.genres_json, m.countries_json, m.original_lang,
                    m.imdb_votes, m.composite_score, COALESCE(l.jellyfin_tags_json, '[]')
             FROM movies m
             LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
             WHERE m.imdb_id IN ({ph}) AND m.composite_score IS NOT NULL"
        );
        let p: Vec<SqlValue> = chunk.iter().cloned().map(SqlValue::Text).collect();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(p.iter()), |r| {
            let genres_json: String = r.get(2)?;
            let countries_json: String = r.get(3)?;
            let tags_json: String = r.get(7)?;
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<i32>>(1)?,
                serde_json::from_str::<Vec<String>>(&genres_json).unwrap_or_default(),
                serde_json::from_str::<Vec<String>>(&countries_json).unwrap_or_default(),
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<i64>>(5)?,
                r.get::<_, f64>(6)?,
                serde_json::from_str::<Vec<String>>(&tags_json).unwrap_or_default(),
            ))
        })?;
        for row in rows {
            fetched_cands.push(row?);
        }
    }

    let score_cand = |(imdb_id, year, genres, countries, lang, votes, quality, tags): RawCandRow|
     -> Option<TopGenomeCandidate> {
        let creds = cand_credits
            .get(&imdb_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let kws = cand_keywords
            .get(&imdb_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let (raw_fit, matched_features) = score_candidate_against_genome(
            &profile.effective_weights,
            &CandidateFeatures {
                year,
                genres: &genres,
                countries: &countries,
                original_lang: lang.as_deref(),
                jellyfin_tags: &tags,
                credits: creds,
                keywords: kws,
            },
        );
        if matched_features.is_empty() {
            return None;
        }
        let taste_mult = 1.0 + (raw_fit * 1.4).min(1.5);
        let gem = serendipity_gem_score(quality, taste_mult, votes.unwrap_or(0), alpha);
        Some(TopGenomeCandidate {
            gem_score: (gem * 10.0).round() / 10.0,
            composite_score: (quality * 10.0).round() / 10.0,
            genome_fit: (raw_fit * 100.0).round() / 100.0,
            imdb_id,
            matched_features,
        })
    };

    let scored_iter: Vec<TopGenomeCandidate> = if fetched_cands.len() >= 128 {
        fetched_cands
            .into_par_iter()
            .filter_map(score_cand)
            .collect()
    } else {
        fetched_cands.into_iter().filter_map(score_cand).collect()
    };

    let mut heap: BinaryHeap<TopGenomeCandidate> = BinaryHeap::with_capacity(target_limit + 1);
    for entry in scored_iter {
        if heap.len() < target_limit {
            heap.push(entry);
        } else if let Some(worst) = heap.peek()
            && entry.cmp(worst) == Ordering::Less
        {
            heap.pop();
            heap.push(entry);
        }
    }

    let mut winners = heap.into_vec();
    winners.sort_by(|a, b| {
        b.gem_score
            .total_cmp(&a.gem_score)
            .then_with(|| b.composite_score.total_cmp(&a.composite_score))
            .then_with(|| a.imdb_id.cmp(&b.imdb_id))
    });

    // Hydrate full GenomeDiscoveryItem ONLY for the final winners (<= 100 rows)
    let recommendations = hydrate_genome_winners(&conn, winners, jellyfin_public_url)?;

    // 2. Unfinished Filmography Radar via SQL GROUP BY (zero full-table credit load!)
    let filmography_gaps = compute_filmography_gaps_sql(&conn)?;

    // 3. Blindspot Radar over top-rated unseen films (uses idx_movies_composite_score)
    let blindspots = compute_blindspots_sql(&conn, &profile)?;

    Ok(TasteGenomeReport {
        positive_library_count: profile.positive_library_count,
        corpus_count: profile.corpus_count,
        serendipity_alpha: alpha,
        top_features: profile.top_features.iter().take(40).cloned().collect(),
        recommendations,
        filmography_gaps,
        blindspots,
    })
}

fn normalize_tag(raw: &str) -> Option<String> {
    let cleaned = raw
        .trim()
        .trim_start_matches('#')
        .trim()
        .to_ascii_lowercase();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn is_boilerplate_keyword(norm_kw: &str) -> bool {
    matches!(
        norm_kw,
        "aftercreditsstinger"
            | "duringcreditsstinger"
            | "post-credits scene"
            | "mid-credits scene"
            | "based on novel or book"
            | "based on book"
            | "based on true story"
            | "based on comic"
            | "based on graphic novel"
            | "based on play or musical"
            | "based on short story"
            | "based on young adult novel"
            | "based on video game"
            | "based on tv series"
            | "woman director"
            | "sequel"
            | "remake"
            | "reboot"
            | "prequel"
            | "spin off"
            | "independent film"
            | "3d"
            | "imax"
            | "biography"
            | "flashback"
            | "narration"
            | "voice over"
            | "opening credits"
            | "end credits"
            | "title spoken by character"
            | "husband wife relationship"
            | "father son relationship"
            | "mother daughter relationship"
            | "brother brother relationship"
            | "female protagonist"
            | "male protagonist"
    )
}

fn is_anglophone_country(code: &str) -> bool {
    matches!(code, "US" | "GB" | "CA" | "AU" | "NZ" | "IE")
}

/// Returns the primary production country code only when it genuinely represents that country's
/// cinema (requiring non-English original language for non-Anglophone countries so English
/// co-productions like *The Lego Movie* or *Life of Pi* are not misclassified as DK/TW cinema).
fn primary_country_for_cinema(countries: &[String], original_lang: Option<&str>) -> Option<String> {
    let primary = countries.first()?.trim().to_ascii_uppercase();
    if primary.is_empty() {
        return None;
    }
    if !is_anglophone_country(&primary) {
        let lang = original_lang?.trim();
        if lang.is_empty() || lang.eq_ignore_ascii_case("en") {
            return None;
        }
    }
    Some(primary)
}

fn format_feature_chip(feature_type: &str, label: &str) -> String {
    let prefix = match feature_type {
        "director" => "Director",
        "cinematographer" => "DP",
        "composer" => "Composer",
        "writer" => "Writer",
        "tag" => "Tag",
        "keyword" => "Theme",
        "genre" => "Genre",
        "decade" => "Era",
        "country" => "Country",
        "language" => "Language",
        other => other,
    };
    format!("{prefix}: {label}")
}

fn build_base_features(
    year: Option<i32>,
    genres: &[String],
    countries: &[String],
    original_lang: Option<&str>,
    jellyfin_tags: &[String],
) -> Vec<(String, String, String)> {
    let mut feats = Vec::with_capacity(genres.len() + countries.len() + jellyfin_tags.len() + 2);
    for g in genres {
        feats.push((
            format!("genre:{}", g.to_ascii_lowercase()),
            "genre".to_string(),
            g.clone(),
        ));
    }
    if let Some(y) = year {
        let dec = (y / 10) * 10;
        feats.push((
            format!("decade:{dec}s"),
            "decade".to_string(),
            format!("{dec}s"),
        ));
    }
    for c in countries {
        let up = c.to_ascii_uppercase();
        feats.push((format!("country:{up}"), "country".to_string(), up));
    }
    if let Some(lang) = original_lang
        && !lang.is_empty()
    {
        let lo = lang.to_ascii_lowercase();
        feats.push((
            format!("language:{lo}"),
            "language".to_string(),
            lo.to_uppercase(),
        ));
    }
    for tag in jellyfin_tags {
        if let Some(norm) = normalize_tag(tag)
            && !is_boilerplate_keyword(&norm)
        {
            let display = tag.trim().trim_start_matches('#').trim();
            feats.push((
                format!("tag:{norm}"),
                "tag".to_string(),
                format!("#{display}"),
            ));
        }
    }
    feats
}

pub type CreditsByMovie = HashMap<String, Vec<(i64, String, String)>>;

pub fn batch_load_craft_credits(conn: &Connection, ids: &[String]) -> Result<CreditsByMovie> {
    let mut out: CreditsByMovie = HashMap::new();
    for chunk in ids.chunks(BATCH_CHUNK_SIZE) {
        let ph = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT mc.imdb_id, mc.tmdb_person_id, p.name, mc.role
             FROM movie_credits mc
             JOIN people p ON p.tmdb_person_id = mc.tmdb_person_id
             WHERE mc.imdb_id IN ({ph})
               AND mc.role IN ('director', 'cinematographer', 'composer', 'writer')"
        );
        let p: Vec<SqlValue> = chunk.iter().cloned().map(SqlValue::Text).collect();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(p.iter()), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (id, pid, name, role) = row?;
            out.entry(id).or_default().push((pid, name, role));
        }
    }
    Ok(out)
}

pub fn batch_load_movie_keywords(
    conn: &Connection,
    ids: &[String],
) -> Result<HashMap<String, Vec<(i64, String)>>> {
    let mut out: HashMap<String, Vec<(i64, String)>> = HashMap::new();
    for chunk in ids.chunks(BATCH_CHUNK_SIZE) {
        let ph = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT imdb_id, keyword_id, keyword_name
             FROM movie_keywords
             WHERE imdb_id IN ({ph})"
        );
        let p: Vec<SqlValue> = chunk.iter().cloned().map(SqlValue::Text).collect();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(p.iter()), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (id, kid, kname) = row?;
            out.entry(id).or_default().push((kid, kname));
        }
    }
    Ok(out)
}

struct CorpusDenominators {
    all: usize,
    with_lang: usize,
    with_country: usize,
    with_credits: usize,
    with_keywords: usize,
    with_tags: usize,
}

fn compute_corpus_df<T>(
    conn: &Connection,
    keys: &HashMap<String, T>,
    corpus_all: usize,
    positive_count: usize,
) -> Result<(HashMap<String, usize>, CorpusDenominators)> {
    let mut df = HashMap::with_capacity(keys.len());

    let with_lang: i64 = conn.query_row(
        "SELECT COUNT(*) FROM movies WHERE original_lang IS NOT NULL AND original_lang != ''",
        [],
        |r| r.get(0),
    )?;
    let with_country: i64 = conn.query_row(
        "SELECT COUNT(*) FROM movies WHERE countries_json IS NOT NULL AND countries_json != '[]'",
        [],
        |r| r.get(0),
    )?;
    let with_credits: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT imdb_id) FROM movie_credits",
        [],
        |r| r.get(0),
    )?;
    let with_keywords: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT imdb_id) FROM movie_keywords",
        [],
        |r| r.get(0),
    )?;
    let with_tags: i64 = conn.query_row(
        "SELECT COUNT(*) FROM library_state WHERE jellyfin_tags_json IS NOT NULL AND jellyfin_tags_json != '[]'",
        [],
        |r| r.get(0),
    )?;
    let denoms = CorpusDenominators {
        all: corpus_all.max(1),
        with_lang: usize::try_from(with_lang.max(1)).unwrap_or(1),
        with_country: usize::try_from(with_country.max(1)).unwrap_or(1),
        with_credits: usize::try_from(with_credits.max(1)).unwrap_or(1),
        with_keywords: usize::try_from(with_keywords.max(1)).unwrap_or(1),
        with_tags: usize::try_from(with_tags.max(1))
            .unwrap_or(1)
            .max(positive_count.max(1)),
    };

    let mut person_ids: Vec<i64> = Vec::new();
    let mut keyword_ids: Vec<i64> = Vec::new();
    let mut decades: Vec<i32> = Vec::new();
    let mut langs: Vec<String> = Vec::new();

    for key in keys.keys() {
        let Some((prefix, rest)) = key.split_once(':') else {
            continue;
        };
        match prefix {
            "director" | "cinematographer" | "composer" | "writer" => {
                if let Ok(pid) = rest.parse::<i64>() {
                    person_ids.push(pid);
                }
            }
            "keyword" => {
                if let Ok(kid) = rest.parse::<i64>() {
                    keyword_ids.push(kid);
                }
            }
            "decade" => {
                if let Some(d_str) = rest.strip_suffix('s')
                    && let Ok(dec) = d_str.parse::<i32>()
                {
                    decades.push(dec);
                }
            }
            "language" => langs.push(rest.to_string()),
            _ => {}
        }
    }

    person_ids.sort_unstable();
    person_ids.dedup();
    for chunk in person_ids.chunks(BATCH_CHUNK_SIZE) {
        let ph = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT role, tmdb_person_id, COUNT(DISTINCT imdb_id)
             FROM movie_credits
             WHERE tmdb_person_id IN ({ph})
             GROUP BY role, tmdb_person_id"
        );
        let p: Vec<SqlValue> = chunk.iter().copied().map(SqlValue::Integer).collect();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(p.iter()), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        for row in rows {
            let (role, pid, cnt) = row?;
            df.insert(format!("{role}:{pid}"), cnt.max(1) as usize);
        }
    }

    keyword_ids.sort_unstable();
    keyword_ids.dedup();
    for chunk in keyword_ids.chunks(BATCH_CHUNK_SIZE) {
        let ph = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT keyword_id, COUNT(DISTINCT imdb_id)
             FROM movie_keywords
             WHERE keyword_id IN ({ph})
             GROUP BY keyword_id"
        );
        let p: Vec<SqlValue> = chunk.iter().copied().map(SqlValue::Integer).collect();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(p.iter()), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (kid, cnt) = row?;
            df.insert(format!("keyword:{kid}"), cnt.max(1) as usize);
        }
    }

    if !decades.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT (year / 10) * 10 AS dec, COUNT(*) FROM movies WHERE year IS NOT NULL GROUP BY dec",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i32>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            let (dec, cnt) = row?;
            df.insert(format!("decade:{dec}s"), cnt.max(1) as usize);
        }
    }

    if !langs.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT lower(original_lang), COUNT(*) FROM movies WHERE original_lang IS NOT NULL GROUP BY lower(original_lang)",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            let (lang, cnt) = row?;
            df.insert(format!("language:{lang}"), cnt.max(1) as usize);
        }
    }

    // Genre & country DF only if requested
    let has_genre = keys.keys().any(|k| k.starts_with("genre:"));
    if has_genre {
        let mut stmt = conn.prepare(
            "SELECT lower(value), COUNT(*) FROM movies, json_each(movies.genres_json) GROUP BY lower(value)",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            let (g, cnt) = row?;
            df.insert(format!("genre:{g}"), cnt.max(1) as usize);
        }
    }

    let has_country = keys.keys().any(|k| k.starts_with("country:"));
    if has_country {
        let mut stmt = conn.prepare(
            "SELECT upper(value), COUNT(*) FROM movies, json_each(movies.countries_json) WHERE movies.countries_json != '[]' GROUP BY upper(value)",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            let (c, cnt) = row?;
            df.insert(format!("country:{c}"), cnt.max(1) as usize);
        }
    }

    let has_tag = keys.keys().any(|k| k.starts_with("tag:"));
    if has_tag {
        let mut stmt = conn.prepare(
            "SELECT lower(ltrim(trim(value), '#')), COUNT(*) FROM library_state, json_each(library_state.jellyfin_tags_json) WHERE library_state.jellyfin_tags_json != '[]' GROUP BY lower(ltrim(trim(value), '#'))",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            let (t, cnt) = row?;
            if !t.is_empty() {
                df.insert(format!("tag:{t}"), cnt.max(1) as usize);
            }
        }
    }

    Ok((df, denoms))
}

fn hydrate_genome_winners(
    conn: &Connection,
    winners: Vec<TopGenomeCandidate>,
    jellyfin_public_url: Option<&str>,
) -> Result<Vec<GenomeDiscoveryItem>> {
    if winners.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = winners.iter().map(|w| w.imdb_id.clone()).collect();
    let ph = vec!["?"; ids.len()].join(", ");
    let sql = format!(
        "SELECT
            m.imdb_id, m.tmdb_id, m.title, m.year, m.runtime_min, m.genres_json,
            m.poster_path, m.imdb_rating, m.imdb_votes,
            COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
            COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
            l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
            COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
            l.media_source AS media_source, l.media_url AS media_url
         FROM movies m
         LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
         WHERE m.imdb_id IN ({ph})"
    );
    let p: Vec<SqlValue> = ids.into_iter().map(SqlValue::Text).collect();
    let mut stmt = conn.prepare(&sql)?;
    let mut meta_map = HashMap::with_capacity(winners.len());
    let rows = stmt.query_map(params_from_iter(p.iter()), |r| {
        let genres_json: String = r.get(5)?;
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<i64>>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<i32>>(3)?,
            r.get::<_, Option<i32>>(4)?,
            serde_json::from_str::<Vec<String>>(&genres_json).unwrap_or_default(),
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<f64>>(7)?,
            r.get::<_, Option<i64>>(8)?,
            LibraryInfo::from_row_at(r, 9, jellyfin_public_url)?,
        ))
    })?;
    for row in rows {
        let item = row?;
        meta_map.insert(item.0.clone(), item);
    }

    let mut out = Vec::with_capacity(winners.len());
    for w in winners {
        if let Some((
            _,
            tmdb_id,
            title,
            year,
            runtime_min,
            genres,
            poster_path,
            imdb_rating,
            imdb_votes,
            library,
        )) = meta_map.remove(&w.imdb_id)
        {
            out.push(GenomeDiscoveryItem {
                imdb_id: w.imdb_id,
                tmdb_id,
                title,
                year,
                runtime_min,
                genres,
                poster_path,
                imdb_rating,
                imdb_votes,
                composite_score: w.composite_score,
                genome_fit: w.genome_fit,
                gem_score: w.gem_score,
                matched_features: w.matched_features,
                library,
            });
        }
    }
    Ok(out)
}

fn compute_filmography_gaps_sql(conn: &Connection) -> Result<Vec<FilmographyGap>> {
    let mut stmt = conn.prepare(
        "SELECT
            mc.tmdb_person_id,
            p.name,
            mc.role,
            SUM(CASE WHEN COALESCE(l.watched, 0) = 1 OR COALESCE(ur.score_0_100, 0.0) >= 75.0 THEN 1 ELSE 0 END) AS watched_n,
            COUNT(DISTINCT mc.imdb_id) AS total_n
         FROM movie_credits mc
         JOIN people p ON p.tmdb_person_id = mc.tmdb_person_id
         LEFT JOIN library_state l ON l.imdb_id = mc.imdb_id
         LEFT JOIN user_ratings ur ON ur.imdb_id = mc.imdb_id
         WHERE mc.role IN ('director', 'cinematographer', 'composer')
         GROUP BY mc.tmdb_person_id, mc.role
         HAVING watched_n >= 2 AND watched_n < total_n
         ORDER BY (CAST(watched_n AS REAL) / CAST(total_n AS REAL)) DESC, watched_n DESC, mc.tmdb_person_id ASC, mc.role ASC
         LIMIT 24",
    )?;
    let groups: Vec<(i64, String, String, usize, usize)> = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)? as usize,
                r.get::<_, i64>(4)? as usize,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut best_missing_stmt = conn.prepare(
        "SELECT m.imdb_id, m.tmdb_id, m.title, m.year, m.composite_score,
                CASE WHEN COALESCE(l.in_arr, 0) = 1 OR l.jellyfin_id IS NOT NULL THEN 1 ELSE 0 END
         FROM movie_credits mc
         JOIN movies m ON m.imdb_id = mc.imdb_id
         LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
         LEFT JOIN user_ratings ur ON ur.imdb_id = m.imdb_id
         WHERE mc.tmdb_person_id = ?1
           AND mc.role = ?2
           AND COALESCE(l.watched, 0) = 0
           AND COALESCE(ur.score_0_100, 0.0) < 75.0
           AND m.composite_score IS NOT NULL
           AND m.composite_score >= 70.0
         ORDER BY m.composite_score DESC, COALESCE(m.imdb_votes, 0) DESC, m.imdb_id ASC
         LIMIT 1",
    )?;

    let mut gaps = Vec::new();
    for (pid, pname, role, watched_count, total) in groups {
        let missing = best_missing_stmt.query_row(params![pid, &role], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i32>>(3)?,
                r.get::<_, Option<f64>>(4)?,
                r.get::<_, i64>(5)? != 0,
            ))
        });
        if let Ok((mid, mtmdb, mtitle, myear, mscore, in_lib)) = missing {
            let pct = ((watched_count as f64 / total as f64) * 1000.0).round() / 10.0;
            gaps.push(FilmographyGap {
                person_id: pid,
                person_name: pname,
                role,
                watched_count,
                total_catalog_count: total,
                completion_pct: pct,
                missing_imdb_id: mid,
                missing_tmdb_id: mtmdb,
                missing_title: mtitle,
                missing_year: myear,
                missing_score: mscore.map(|s| (s * 10.0).round() / 10.0),
                missing_in_library: in_lib,
            });
        }
    }

    gaps.sort_by(|a, b| {
        b.completion_pct
            .total_cmp(&a.completion_pct)
            .then_with(|| b.watched_count.cmp(&a.watched_count))
            .then_with(|| {
                b.missing_score
                    .unwrap_or(0.0)
                    .total_cmp(&a.missing_score.unwrap_or(0.0))
            })
            .then_with(|| a.person_id.cmp(&b.person_id))
            .then_with(|| a.role.cmp(&b.role))
    });
    gaps.truncate(12);
    Ok(gaps)
}

fn compute_blindspots_sql(
    conn: &Connection,
    profile: &ComputedGenomeProfile,
) -> Result<Vec<BlindspotItem>> {
    // Top 500 unseen movies with composite_score >= 75 using idx_movies_composite_score
    let mut stmt = conn.prepare(
        "SELECT m.imdb_id, m.tmdb_id, m.title, m.year, m.genres_json, m.countries_json,
                m.original_lang, m.composite_score
         FROM movies m
         LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
         LEFT JOIN user_ratings ur ON ur.imdb_id = m.imdb_id
         WHERE m.composite_score >= 75.0
           AND COALESCE(l.watched, 0) = 0
           AND ur.imdb_id IS NULL
         ORDER BY m.composite_score DESC, COALESCE(m.imdb_votes, 0) DESC, m.imdb_id ASC
         LIMIT 500",
    )?;

    struct BlindCand {
        imdb_id: String,
        tmdb_id: Option<i64>,
        title: String,
        year: Option<i32>,
        countries: Vec<String>,
        original_lang: Option<String>,
        composite_score: f64,
        raw_fit: f64,
        combined_rank: f64,
    }

    let mut cands: Vec<BlindCand> = Vec::new();
    let rows = stmt.query_map([], |r| {
        let genres_json: String = r.get(4)?;
        let countries_json: String = r.get(5)?;
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<i64>>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<i32>>(3)?,
            serde_json::from_str::<Vec<String>>(&genres_json).unwrap_or_default(),
            serde_json::from_str::<Vec<String>>(&countries_json).unwrap_or_default(),
            r.get::<_, Option<String>>(6)?,
            r.get::<_, f64>(7)?,
        ))
    })?;

    for row in rows {
        let (imdb_id, tmdb_id, title, year, genres, countries, lang, comp) = row?;
        let (raw_fit, _) = score_candidate_against_genome(
            &profile.effective_weights,
            &CandidateFeatures {
                year,
                genres: &genres,
                countries: &countries,
                original_lang: lang.as_deref(),
                jellyfin_tags: &[],
                credits: &[],
                keywords: &[],
            },
        );
        cands.push(BlindCand {
            imdb_id,
            tmdb_id,
            title,
            year,
            countries,
            original_lang: lang,
            composite_score: comp,
            raw_fit,
            combined_rank: comp * (1.0 + raw_fit),
        });
    }

    cands.sort_by(|a, b| {
        b.combined_rank
            .total_cmp(&a.combined_rank)
            .then_with(|| a.imdb_id.cmp(&b.imdb_id))
    });

    let mut blindspots = Vec::new();
    let mut seen_buckets: HashSet<String> = HashSet::new();

    for m in cands {
        if blindspots.len() >= 10 {
            break;
        }
        if let Some(y) = m.year {
            let dec = (y / 10) * 10;
            let watched_n = profile.watched_by_decade.get(&dec).copied().unwrap_or(0);
            let bkey = format!("decade:{dec}");
            if watched_n <= 1 && seen_buckets.insert(bkey) {
                blindspots.push(BlindspotItem {
                    category: "decade".into(),
                    bucket: format!("{dec}s"),
                    watched_in_bucket: watched_n,
                    imdb_id: m.imdb_id,
                    tmdb_id: m.tmdb_id,
                    title: m.title,
                    year: m.year,
                    composite_score: Some((m.composite_score * 10.0).round() / 10.0),
                    genome_fit: (m.raw_fit * 100.0).round() / 100.0,
                    reason: format!("Only {watched_n} watched film(s) from the {dec}s"),
                });
                continue;
            }
        }
        if let Some(up) = primary_country_for_cinema(&m.countries, m.original_lang.as_deref()) {
            let watched_n = profile.watched_by_country.get(&up).copied().unwrap_or(0);
            let bkey = format!("country:{up}");
            if watched_n == 0 && seen_buckets.insert(bkey) {
                blindspots.push(BlindspotItem {
                    category: "country".into(),
                    bucket: up.clone(),
                    watched_in_bucket: 0,
                    imdb_id: m.imdb_id,
                    tmdb_id: m.tmdb_id,
                    title: m.title,
                    year: m.year,
                    composite_score: Some((m.composite_score * 10.0).round() / 10.0),
                    genome_fit: (m.raw_fit * 100.0).round() / 100.0,
                    reason: format!("Zero watched films from {up} cinema"),
                });
            }
        }
    }

    Ok(blindspots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::JellyfinMovieState;
    use crate::db::credits::{CreditInput, KeywordInput, PersonInput, TmdbEnrichmentInput};
    use crate::db::movies::ImdbMovieInput;
    use crate::engine::scoring::ScoringConfig;

    #[test]
    fn tfidf_taste_genome_overrides_and_filmography_radar_work() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();

        db.bulk_upsert_imdb_movies(
            &[
                ImdbMovieInput {
                    imdb_id: "tt0000001".into(),
                    title: "Sicario".into(),
                    original_title: None,
                    year: Some(2015),
                    runtime_min: Some(121),
                    genres: vec!["Crime".into(), "Thriller".into()],
                    imdb_rating: 7.7,
                    imdb_votes: 500_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0000002".into(),
                    title: "Blade Runner 2049".into(),
                    original_title: None,
                    year: Some(2017),
                    runtime_min: Some(164),
                    genres: vec!["Sci-Fi".into(), "Drama".into()],
                    imdb_rating: 8.0,
                    imdb_votes: 680_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0000003".into(),
                    title: "Incendies".into(),
                    original_title: None,
                    year: Some(2010),
                    runtime_min: Some(131),
                    genres: vec!["Drama".into(), "Mystery".into()],
                    imdb_rating: 8.3,
                    imdb_votes: 210_000,
                },
            ],
            &scoring,
        )
        .unwrap();

        let dv = PersonInput {
            tmdb_person_id: 137427,
            imdb_nconst: None,
            name: "Denis Villeneuve".into(),
            profile_path: None,
        };
        for (id, tmdb_id, yr) in [
            ("tt0000001", 1, 2015),
            ("tt0000002", 2, 2017),
            ("tt0000003", 3, 2010),
        ] {
            db.save_tmdb_enrichment(
                &TmdbEnrichmentInput {
                    imdb_id: id.into(),
                    tmdb_id,
                    title: None,
                    original_title: None,
                    year: Some(yr),
                    runtime_min: Some(120),
                    genres: vec!["Drama".into()],
                    countries: vec!["CA".into()],
                    original_lang: Some("en".into()),
                    poster_path: None,
                    backdrop_path: None,
                    overview: None,
                    tagline: None,
                    tmdb_collection_id: None,
                    tmdb_collection_name: None,
                    tmdb_collection_poster: None,
                    tmdb_rating: Some(8.0),
                    tmdb_votes: Some(5000),
                    credits: vec![CreditInput {
                        person: dv.clone(),
                        role: "director".into(),
                        billing_order: 0,
                    }],
                    keywords: vec![KeywordInput {
                        keyword_id: 42,
                        keyword_name: "neo-noir".into(),
                    }],
                    recommended_tmdb_ids: vec![],
                },
                &scoring,
            )
            .unwrap();
        }

        db.sync_jellyfin_library(&[
            JellyfinMovieState {
                imdb_id: Some("tt0000001".into()),
                tmdb_id: Some(1),
                jellyfin_id: "jf1".into(),
                watched: true,
                play_count: 2,
                favorite: true,
                tags: vec!["Vibes".into(), "vibes".into()],
            },
            JellyfinMovieState {
                imdb_id: Some("tt0000002".into()),
                tmdb_id: Some(2),
                jellyfin_id: "jf2".into(),
                watched: true,
                play_count: 1,
                favorite: false,
                tags: vec![],
            },
        ])
        .unwrap();

        let report = compute_taste_genome(&db, 0.3, 10, None).unwrap();
        assert_eq!(report.positive_library_count, 2);
        assert!(
            report
                .top_features
                .iter()
                .any(|f| f.feature_key == "director:137427")
        );
        assert_eq!(report.filmography_gaps.len(), 1);
        assert_eq!(report.filmography_gaps[0].missing_imdb_id, "tt0000003");

        db.upsert_genome_override(&GenomeOverride {
            feature_key: "director:137427".into(),
            feature_type: "director".into(),
            label: "Denis Villeneuve".into(),
            multiplier: 1.0,
            muted: true,
        })
        .unwrap();
        let muted_report = compute_taste_genome(&db, 0.3, 10, None).unwrap();
        let dv_feat = muted_report
            .top_features
            .iter()
            .find(|f| f.feature_key == "director:137427")
            .unwrap();
        assert!(dv_feat.muted);
        assert_eq!(dv_feat.effective_weight, 0.0);
    }

    #[test]
    fn genome_idf_denominator_dedup_quality_floor_and_country_rules() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();

        // Populate 60 unenriched IMDb movies + 6 enriched movies to simulate sparse TMDB enrichment
        let mut batch = Vec::new();
        for i in 1..=60 {
            batch.push(ImdbMovieInput {
                imdb_id: format!("tt900{i:04}"),
                title: format!("Catalog Film {i}"),
                original_title: None,
                year: Some(2005),
                runtime_min: Some(100),
                genres: vec!["Drama".into()],
                imdb_rating: 6.8,
                imdb_votes: 5_000,
            });
        }
        batch.extend([
            ImdbMovieInput {
                imdb_id: "tt1000001".into(),
                title: "Favorite Dir Film 1".into(),
                original_title: None,
                year: Some(2016),
                runtime_min: Some(115),
                genres: vec!["Sci-Fi".into()],
                imdb_rating: 8.2,
                imdb_votes: 400_000,
            },
            ImdbMovieInput {
                imdb_id: "tt1000002".into(),
                title: "Favorite Dir Film 2".into(),
                original_title: None,
                year: Some(2018),
                runtime_min: Some(122),
                genres: vec!["Sci-Fi".into()],
                imdb_rating: 8.1,
                imdb_votes: 350_000,
            },
            ImdbMovieInput {
                imdb_id: "tt1000003".into(),
                title: "Bad Sequel".into(),
                original_title: None,
                year: Some(2019),
                runtime_min: Some(95),
                genres: vec!["Comedy".into()],
                imdb_rating: 5.2,
                imdb_votes: 80_000,
            },
            ImdbMovieInput {
                imdb_id: "tt1000004".into(),
                title: "Lego Coproduction".into(),
                original_title: None,
                year: Some(2014),
                runtime_min: Some(100),
                genres: vec!["Animation".into()],
                imdb_rating: 8.3,
                imdb_votes: 380_000,
            },
            ImdbMovieInput {
                imdb_id: "tt1000005".into(),
                title: "True Danish Gem".into(),
                original_title: None,
                year: Some(2016),
                runtime_min: Some(117),
                genres: vec!["Drama".into()],
                imdb_rating: 8.4,
                imdb_votes: 220_000,
            },
            ImdbMovieInput {
                imdb_id: "tt1000006".into(),
                title: "Other English Film".into(),
                original_title: None,
                year: Some(2015),
                runtime_min: Some(110),
                genres: vec!["Drama".into()],
                imdb_rating: 7.4,
                imdb_votes: 120_000,
            },
        ]);
        db.bulk_upsert_imdb_movies(&batch, &scoring).unwrap();

        let dir_a = PersonInput {
            tmdb_person_id: 777,
            imdb_nconst: None,
            name: "Auteur One".into(),
            profile_path: None,
        };
        let dir_b = PersonInput {
            tmdb_person_id: 888,
            imdb_nconst: None,
            name: "Other Director".into(),
            profile_path: None,
        };

        for (id, tmdb_id, dir, countries, lang, kws) in [
            (
                "tt1000001",
                101,
                &dir_a,
                vec!["US".into()],
                "en",
                vec![
                    KeywordInput {
                        keyword_id: 1,
                        keyword_name: "aftercreditsstinger".into(),
                    },
                    KeywordInput {
                        keyword_id: 2,
                        keyword_name: "vibes".into(),
                    },
                    KeywordInput {
                        keyword_id: 3,
                        keyword_name: "cyberpunk".into(),
                    },
                ],
            ),
            (
                "tt1000002",
                102,
                &dir_a,
                vec!["US".into()],
                "en",
                vec![KeywordInput {
                    keyword_id: 3,
                    keyword_name: "cyberpunk".into(),
                }],
            ),
            ("tt1000003", 103, &dir_a, vec!["US".into()], "en", vec![]),
            (
                "tt1000004",
                104,
                &dir_b,
                vec!["DK".into(), "US".into()],
                "en",
                vec![],
            ),
            ("tt1000005", 105, &dir_b, vec!["DK".into()], "da", vec![]),
            ("tt1000006", 106, &dir_b, vec!["US".into()], "en", vec![]),
        ] {
            db.save_tmdb_enrichment(
                &TmdbEnrichmentInput {
                    imdb_id: id.into(),
                    tmdb_id,
                    title: None,
                    original_title: None,
                    year: Some(2016),
                    runtime_min: Some(110),
                    genres: vec!["Drama".into()],
                    countries,
                    original_lang: Some(lang.into()),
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
                    keywords: kws,
                    recommended_tmdb_ids: vec![],
                },
                &scoring,
            )
            .unwrap();
        }

        db.sync_jellyfin_library(&[
            JellyfinMovieState {
                imdb_id: Some("tt1000001".into()),
                tmdb_id: Some(101),
                jellyfin_id: "j1".into(),
                watched: true,
                play_count: 1,
                favorite: true,
                tags: vec!["#Vibes".into()],
            },
            JellyfinMovieState {
                imdb_id: Some("tt1000002".into()),
                tmdb_id: Some(102),
                jellyfin_id: "j2".into(),
                watched: true,
                play_count: 1,
                favorite: false,
                tags: vec![],
            },
        ])
        .unwrap();

        let report = compute_taste_genome(&db, 0.35, 10, None).unwrap();

        // Director must outrank language:en and country:US despite 60 unenriched catalog rows
        let dir_w = report
            .top_features
            .iter()
            .find(|f| f.feature_key == "director:777")
            .unwrap()
            .effective_weight;
        let en_w = report
            .top_features
            .iter()
            .find(|f| f.feature_key == "language:en")
            .unwrap()
            .effective_weight;
        let us_w = report
            .top_features
            .iter()
            .find(|f| f.feature_key == "country:US")
            .unwrap()
            .effective_weight;
        assert!(
            dir_w > en_w,
            "director {dir_w} should outrank language:en {en_w}"
        );
        assert!(
            dir_w > us_w,
            "director {dir_w} should outrank country:US {us_w}"
        );

        // Boilerplate keyword and duplicate tag keyword must be filtered out
        assert!(
            !report
                .top_features
                .iter()
                .any(|f| f.feature_key == "keyword:1")
        );
        assert!(
            !report
                .top_features
                .iter()
                .any(|f| f.feature_key == "keyword:2")
        );
        assert!(
            report
                .top_features
                .iter()
                .any(|f| f.feature_key == "tag:vibes")
        );

        // Filmography gap for Auteur One has only tt1000003 (composite < 70), so it must be excluded
        assert!(
            !report
                .filmography_gaps
                .iter()
                .any(|g| g.missing_imdb_id == "tt1000003"),
            "low-rated filmography gap should be filtered out"
        );

        // DK country blindspot must pick True Danish Gem (da), never English Lego Coproduction
        let dk_spot = report
            .blindspots
            .iter()
            .find(|b| b.category == "country" && b.bucket == "DK")
            .expect("DK blindspot should exist");
        assert_eq!(dk_spot.imdb_id, "tt1000005");
    }
}
