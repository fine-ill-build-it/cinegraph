// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Deterministic 6-edge "Pull the Thread" film graph traversal with diversity caps and optional 2-hop bridge discovery.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::{Context, Result};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::db::Database;
use crate::db::credits::MovieDetail;
use crate::db::movies::LibraryInfo;
use crate::engine::scoring::{MovieScores, ScoringConfig, compute_composite_score};

const BATCH_CHUNK_SIZE: usize = 400;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ThreadWeights {
    pub director: f64,
    pub cinematographer: f64,
    pub composer: f64,
    pub writer_cast: f64,
    pub dna: f64,
    pub critic_coendorsement: f64,
}

impl Default for ThreadWeights {
    fn default() -> Self {
        Self {
            director: 1.0,
            cinematographer: 0.95,
            composer: 0.85,
            writer_cast: 0.65,
            dna: 0.75,
            critic_coendorsement: 0.90,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ThreadQuery {
    pub weights: ThreadWeights,
    pub hide_owned: bool,
    pub only_unwatched: bool,
    /// When true, activates 2-hop "Bridge / Stretch" filter-bubble breaker mode:
    /// requires a strong craft link while rewarding genre, decade, or country novelty.
    pub bridge_mode: bool,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ThreadEdgeBadge {
    /// One of: director, cinematographer, composer, writer_cast, dna, critic_coendorsement, bridge_craft, bridge_stretch
    pub edge_type: String,
    pub label: String,
    pub weight: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThreadRecommendation {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub runtime_min: Option<i32>,
    pub genres: Vec<String>,
    pub poster_path: Option<String>,
    pub imdb_rating: Option<f64>,
    pub imdb_votes: Option<i64>,
    pub tmdb_rating: Option<f64>,
    pub metacritic: Option<i32>,
    pub rt_critic: Option<i32>,
    pub composite_score: Option<f64>,
    pub source_count: u8,
    pub thread_score: f64,
    pub edges: Vec<ThreadEdgeBadge>,
    pub library: LibraryInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<crate::db::transfers::TransferSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThreadResponse {
    pub seed: MovieDetail,
    pub weights: ThreadWeights,
    pub bridge_mode: bool,
    pub recommendations: Vec<ThreadRecommendation>,
}

#[derive(Default)]
struct CandidateAcc {
    score: f64,
    edge_types: HashSet<&'static str>,
    badges: Vec<ThreadEdgeBadge>,
}

impl CandidateAcc {
    fn add_edge(&mut self, edge_type: &'static str, label: String, weight: f64) {
        if !weight.is_finite() || weight <= 0.0 {
            return;
        }
        self.score += weight;
        self.edge_types.insert(edge_type);
        self.badges.push(ThreadEdgeBadge {
            edge_type: edge_type.to_string(),
            label,
            weight: (weight * 100.0).round() / 100.0,
        });
    }
}

fn clean_w(v: f64) -> f64 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

/// Deterministic 6-edge "Pull the Thread" graph traversal starting from `seed_imdb_id`.
pub fn pull_the_thread(
    db: &Database,
    seed_imdb_id: &str,
    query: &ThreadQuery,
    scoring: &ScoringConfig,
    jellyfin_public_url: Option<&str>,
) -> Result<Option<ThreadResponse>> {
    let Some(seed) = db.get_movie_detail(seed_imdb_id, scoring, jellyfin_public_url)? else {
        return Ok(None);
    };

    let conn = db.conn()?;
    let w_director = clean_w(query.weights.director);
    let w_dp = clean_w(query.weights.cinematographer);
    let w_composer = clean_w(query.weights.composer);
    let w_writer_cast = clean_w(query.weights.writer_cast);
    let w_dna = clean_w(query.weights.dna);
    let w_critic = clean_w(query.weights.critic_coendorsement);

    let mut candidates: BTreeMap<String, CandidateAcc> = BTreeMap::new();

    // Edges 1, 2, 3, 4: Credit-based edges (director, cinematographer, composer, writer, top-3 cast)
    {
        let mut stmt = conn
            .prepare(
                "SELECT mc2.imdb_id, mc1.role, p.name, mc1.billing_order, mc2.billing_order
                 FROM movie_credits mc1
                 JOIN movie_credits mc2
                   ON mc2.tmdb_person_id = mc1.tmdb_person_id
                  AND mc2.role = mc1.role
                  AND mc2.imdb_id != mc1.imdb_id
                 JOIN people p ON p.tmdb_person_id = mc1.tmdb_person_id
                 WHERE mc1.imdb_id = ?1
                   AND mc1.role IN ('director', 'cinematographer', 'composer', 'writer', 'cast')
                 ORDER BY mc2.imdb_id ASC, mc1.role ASC, mc1.billing_order ASC, p.name ASC",
            )
            .context("failed to query shared credit edges")?;

        let rows = stmt.query_map(params![seed_imdb_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i32>(3)?,
                r.get::<_, i32>(4)?,
            ))
        })?;

        let mut shared_by_movie_role: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
        for row in rows {
            let (other_id, role, person_name, seed_order, other_order) = row?;
            if role == "cast" && (seed_order >= 3 || other_order >= 3) {
                continue;
            }
            let list = shared_by_movie_role.entry((other_id, role)).or_default();
            if !list.contains(&person_name) {
                list.push(person_name);
            }
        }

        // In Bridge/Stretch mode, also traverse 2-hop craft bridges deterministically,
        // capping to at most 1 bridge_craft edge per target movie so multi-path bridges never stack unboundedly.
        if query.bridge_mode {
            let mut two_hop_stmt = conn.prepare(
                "SELECT DISTINCT mc3.imdb_id, p1.name, p2.name, mc3.role
                 FROM movie_credits mc1
                 JOIN movie_credits mc2
                   ON mc2.tmdb_person_id = mc1.tmdb_person_id
                  AND mc2.role = mc1.role
                  AND mc2.imdb_id != mc1.imdb_id
                 JOIN movie_credits mc2_other
                   ON mc2_other.imdb_id = mc2.imdb_id
                  AND mc2_other.tmdb_person_id != mc1.tmdb_person_id
                  AND mc2_other.role IN ('director', 'cinematographer', 'composer', 'writer')
                 JOIN movie_credits mc3
                   ON mc3.tmdb_person_id = mc2_other.tmdb_person_id
                  AND mc3.role = mc2_other.role
                  AND mc3.imdb_id != mc2.imdb_id
                  AND mc3.imdb_id != mc1.imdb_id
                 JOIN people p1 ON p1.tmdb_person_id = mc1.tmdb_person_id
                 JOIN people p2 ON p2.tmdb_person_id = mc2_other.tmdb_person_id
                 WHERE mc1.imdb_id = ?1
                   AND mc1.role IN ('director', 'cinematographer', 'composer', 'writer')
                 ORDER BY mc3.imdb_id ASC, p1.name ASC, p2.name ASC, mc3.role ASC
                 LIMIT 200",
            )?;
            let hop_rows = two_hop_stmt.query_map(params![seed_imdb_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?;
            let mut seen_bridge_targets: HashSet<String> = HashSet::new();
            for row in hop_rows {
                let (target_id, p1, p2, role) = row?;
                if !seen_bridge_targets.insert(target_id.clone()) {
                    continue;
                }
                let acc = candidates.entry(target_id).or_default();
                let role_label = match role.as_str() {
                    "cinematographer" => "DP",
                    "composer" => "Composer",
                    "writer" => "Writer",
                    _ => "Director",
                };
                acc.add_edge(
                    "bridge_craft",
                    format!("2-Hop Craft Bridge: {p1} -> {p2} ({role_label})"),
                    0.75,
                );
            }
        }

        for ((other_id, role), names) in shared_by_movie_role {
            let acc = candidates.entry(other_id).or_default();
            let count = names.len() as f64;
            let joined = names.iter().take(2).cloned().collect::<Vec<_>>().join(", ");

            match role.as_str() {
                "director" if w_director > 0.0 => {
                    let strength = (0.85 + 0.15 * count.min(2.0)).min(1.0) * w_director;
                    acc.add_edge("director", format!("Same Director: {joined}"), strength);
                }
                "cinematographer" if w_dp > 0.0 => {
                    let strength = (0.85 + 0.15 * count.min(2.0)).min(1.0) * w_dp;
                    acc.add_edge("cinematographer", format!("Same DP: {joined}"), strength);
                }
                "composer" if w_composer > 0.0 => {
                    let strength = (0.85 + 0.15 * count.min(2.0)).min(1.0) * w_composer;
                    acc.add_edge("composer", format!("Same Composer: {joined}"), strength);
                }
                "writer" if w_writer_cast > 0.0 => {
                    let strength = (0.55 * count).min(1.0) * w_writer_cast;
                    acc.add_edge("writer_cast", format!("Same Writer: {joined}"), strength);
                }
                "cast" if w_writer_cast > 0.0 => {
                    let strength = (0.38 * count).min(0.9) * w_writer_cast;
                    acc.add_edge(
                        "writer_cast",
                        format!("Shared Top Cast: {joined}"),
                        strength,
                    );
                }
                _ => {}
            }
        }
    }

    // Edge 5: DNA (Bidirectional TMDB Thematic Twins + IDF-weighted Jellyfin custom tags + TMDB keywords + genre + era)
    if w_dna > 0.0 {
        let seed_keywords: HashMap<i64, String> = seed
            .keywords
            .iter()
            .map(|k| (k.keyword_id, k.keyword_name.clone()))
            .collect();
        let seed_kw_lower: HashSet<String> = seed_keywords
            .values()
            .map(|k| k.trim().to_ascii_lowercase())
            .collect();
        // Exclude Jellyfin tags that merely mirror TMDB keywords or ultra-generic metadata tags
        // (Jellyfin's TMDB plugin copies TMDB keywords into item Tags), so true user-curated
        // tags like #vibes get explicit Shared Tag credit without double-counting TMDB keywords.
        let seed_tags: HashSet<String> = seed
            .library
            .jellyfin_tags
            .iter()
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| !t.is_empty() && !seed_kw_lower.contains(t) && !is_generic_tmdb_keyword(t))
            .collect();
        let seed_genres: HashSet<String> =
            seed.genres.iter().map(|g| g.to_ascii_lowercase()).collect();

        let mut dna_pool: BTreeSet<String> = BTreeSet::new();

        // 5A. Piggybacked TMDB recommendations (bidirectional Thematic Twin signal, zero extra API calls)
        let mut outgoing_twins: HashMap<String, i32> = HashMap::new();
        {
            let mut stmt = conn.prepare(
                "SELECT m.imdb_id, l.rank
                 FROM movie_tmdb_links l
                 JOIN movies m ON m.tmdb_id = l.target_tmdb_id
                 WHERE l.imdb_id = ?1 AND m.imdb_id != ?1
                 ORDER BY l.rank ASC, m.imdb_id ASC
                 LIMIT 25",
            )?;
            let rows = stmt.query_map(params![seed_imdb_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i32>(1)?))
            })?;
            for row in rows {
                let (other_id, rank) = row?;
                outgoing_twins.entry(other_id.clone()).or_insert(rank);
                dna_pool.insert(other_id);
            }
        }

        let mut incoming_twins: HashMap<String, i32> = HashMap::new();
        if let Some(seed_tmdb_id) = seed.tmdb_id {
            let mut stmt = conn.prepare(
                "SELECT l.imdb_id, l.rank
                 FROM movie_tmdb_links l
                 WHERE l.target_tmdb_id = ?1 AND l.imdb_id != ?2
                 ORDER BY l.rank ASC, l.imdb_id ASC
                 LIMIT 25",
            )?;
            let rows = stmt.query_map(params![seed_tmdb_id, seed_imdb_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i32>(1)?))
            })?;
            for row in rows {
                let (other_id, rank) = row?;
                incoming_twins.entry(other_id.clone()).or_insert(rank);
                dna_pool.insert(other_id);
            }
        }

        let mut all_twin_ids: BTreeSet<String> = BTreeSet::new();
        all_twin_ids.extend(outgoing_twins.keys().cloned());
        all_twin_ids.extend(incoming_twins.keys().cloned());
        for twin_id in all_twin_ids {
            let out_r = outgoing_twins.get(&twin_id).copied();
            let in_r = incoming_twins.get(&twin_id).copied();
            let best_rank = match (out_r, in_r) {
                (Some(a), Some(b)) => a.min(b),
                (Some(a), None) => a,
                (None, Some(b)) => b,
                (None, None) => continue,
            };
            let mutual = out_r.is_some() && in_r.is_some();
            let base = (0.85 - 0.025 * f64::from((best_rank - 1).max(0))).clamp(0.45, 0.85);
            let sim = if mutual { (base + 0.15).min(1.0) } else { base };
            let label = if mutual {
                "Mutual Thematic Twin".to_string()
            } else {
                "Thematic Twin".to_string()
            };
            let acc = candidates.entry(twin_id).or_default();
            acc.add_edge("dna", label, sim * w_dna);
        }

        if !seed_keywords.is_empty() {
            let mut stmt = conn.prepare(
                "SELECT mk2.imdb_id
                 FROM movie_keywords mk1
                 JOIN movie_keywords mk2
                   ON mk2.keyword_id = mk1.keyword_id
                  AND mk2.imdb_id != mk1.imdb_id
                 WHERE mk1.imdb_id = ?1
                 GROUP BY mk2.imdb_id
                 ORDER BY COUNT(*) DESC, mk2.imdb_id ASC
                 LIMIT 300",
            )?;
            let rows = stmt.query_map(params![seed_imdb_id], |r| r.get::<_, String>(0))?;
            for id in rows {
                dna_pool.insert(id?);
            }
        }

        // Compute library document frequency for Jellyfin tags so curated custom tags (like #vibes)
        // receive strong IDF weight while broad auto-imported keywords are damped.
        let mut tag_df: HashMap<String, usize> = HashMap::new();
        if !seed_tags.is_empty() {
            let mut stmt = conn.prepare(
                "SELECT imdb_id, jellyfin_tags_json
                 FROM library_state
                 WHERE jellyfin_tags_json != '[]'
                 ORDER BY imdb_id ASC",
            )?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (other_id, tags_json) = row?;
                let other_tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
                let mut seen_in_doc: HashSet<String> = HashSet::new();
                let mut matches_seed = false;
                for t in &other_tags {
                    let low = t.to_ascii_lowercase();
                    if seen_in_doc.insert(low.clone()) && seed_tags.contains(&low) {
                        *tag_df.entry(low).or_insert(0) += 1;
                        matches_seed = true;
                    }
                }
                if matches_seed && other_id != seed_imdb_id {
                    dna_pool.insert(other_id);
                }
            }
        }

        for existing_id in candidates.keys() {
            dna_pool.insert(existing_id.clone());
        }

        if dna_pool.len() < 12
            && let Some(primary_genre) = seed.genres.first()
        {
            let mut stmt = conn.prepare(
                "SELECT m.imdb_id
                 FROM movies m
                 WHERE m.imdb_id != ?1
                   AND EXISTS (SELECT 1 FROM json_each(m.genres_json) WHERE lower(value) = lower(?2))
                 ORDER BY m.composite_score DESC NULLS LAST, COALESCE(m.imdb_votes, 0) DESC, m.imdb_id ASC
                 LIMIT 80",
            )?;
            let rows = stmt.query_map(params![seed_imdb_id, primary_genre], |r| {
                r.get::<_, String>(0)
            })?;
            for id in rows {
                dna_pool.insert(id?);
            }
        }

        let pool_ids: Vec<String> = dna_pool.into_iter().collect();
        let meta_map = batch_load_dna_meta(&conn, &pool_ids)?;
        let kw_map = if !seed_keywords.is_empty() {
            batch_load_keywords(&conn, &pool_ids)?
        } else {
            HashMap::new()
        };

        for other_id in pool_ids {
            let Some((other_year, other_genres_vec, other_tags_vec)) = meta_map.get(&other_id)
            else {
                continue;
            };

            let other_genres: HashSet<String> = other_genres_vec
                .iter()
                .map(|g| g.to_ascii_lowercase())
                .collect();
            let other_tags: HashSet<String> = other_tags_vec
                .iter()
                .map(|t| t.to_ascii_lowercase())
                .collect();

            // 5B. Explicit Shared Jellyfin Tag badge (distinct from generic TMDB plot keywords)
            let shared_tag_inter = seed_tags.intersection(&other_tags).count();
            let mut shared_tags = dedup_matching_display(other_tags_vec, &seed_tags);
            if shared_tag_inter > 0 {
                // Sort shared tags rarest-first (highest IDF) so curated tags like #vibes lead
                shared_tags.sort_by(|a, b| {
                    let df_a = tag_df.get(&a.to_ascii_lowercase()).copied().unwrap_or(100);
                    let df_b = tag_df.get(&b.to_ascii_lowercase()).copied().unwrap_or(100);
                    df_a.cmp(&df_b).then_with(|| a.cmp(b))
                });
                let idf_sum: f64 = shared_tags
                    .iter()
                    .take(3)
                    .map(|t| {
                        let df = tag_df.get(&t.to_ascii_lowercase()).copied().unwrap_or(10) as f64;
                        1.0 / (std::f64::consts::E + df).ln()
                    })
                    .sum();
                let tag_strength = (0.28 + 0.55 * idf_sum).clamp(0.24, 0.72) * w_dna;
                let tag_label = format!(
                    "Shared Tag: #{}",
                    shared_tags
                        .iter()
                        .take(2)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", #")
                );
                let acc = candidates.entry(other_id.clone()).or_default();
                acc.add_edge("dna", tag_label, tag_strength);
            }

            // 5C. TMDB keywords + genre Jaccard + era proximity
            let mut other_kw_ids: HashSet<i64> = HashSet::new();
            let mut shared_kw_names: Vec<String> = Vec::new();
            if !seed_keywords.is_empty()
                && let Some(kws) = kw_map.get(&other_id)
            {
                for (kid, kname) in kws {
                    if other_kw_ids.insert(*kid) && seed_keywords.contains_key(kid) {
                        shared_kw_names.push(kname.clone());
                    }
                }
            }

            let mut dna_num = 0.0;
            let mut dna_den = 0.0;

            // Filter ultra-generic meta-keywords from leading the badge while still allowing real themes
            let thematic_kws: Vec<String> = shared_kw_names
                .iter()
                .filter(|k| !is_generic_tmdb_keyword(k))
                .cloned()
                .collect();
            let effective_kw_count = if !thematic_kws.is_empty() {
                thematic_kws.len()
            } else {
                shared_kw_names.len()
            };

            if !seed_keywords.is_empty() && !other_kw_ids.is_empty() {
                let union = seed_keywords.len() + other_kw_ids.len() - shared_kw_names.len();
                if union > 0 {
                    // Downweight if all shared keywords are generic meta-tags
                    let kw_factor = if thematic_kws.is_empty() { 0.4 } else { 1.0 };
                    dna_num += 0.55 * kw_factor * (effective_kw_count as f64 / union as f64);
                    dna_den += 0.55;
                }
            }

            let shared_genre_inter = seed_genres.intersection(&other_genres).count();
            let shared_genres = dedup_matching_display(other_genres_vec, &seed_genres);
            if !seed_genres.is_empty() && !other_genres.is_empty() {
                let union = seed_genres.len() + other_genres.len() - shared_genre_inter;
                if union > 0 {
                    dna_num += 0.25 * (shared_genre_inter as f64 / union as f64);
                    dna_den += 0.25;
                }
            }

            if let (Some(sy), Some(oy)) = (seed.year, *other_year) {
                let diff = f64::from(sy.abs_diff(oy));
                let prox = (-diff / 12.0).exp();
                dna_num += 0.20 * prox;
                dna_den += 0.20;
            }

            let has_kw_or_genre_dna = !thematic_kws.is_empty()
                || shared_kw_names.len() >= 2
                || (shared_tag_inter == 0 && shared_genre_inter >= 2);
            if has_kw_or_genre_dna && dna_den > 0.0 {
                let dna_sim = (dna_num / dna_den) * 0.85;
                if dna_sim >= 0.14 {
                    let mut display_kws = if !thematic_kws.is_empty() {
                        thematic_kws
                    } else {
                        shared_kw_names
                    };
                    display_kws.sort();
                    let label = if !display_kws.is_empty() {
                        format!(
                            "DNA: {}",
                            display_kws
                                .iter()
                                .take(3)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    } else {
                        format!(
                            "Genre DNA: {}",
                            shared_genres
                                .iter()
                                .take(3)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(" / ")
                        )
                    };

                    let acc = candidates.entry(other_id).or_default();
                    acc.add_edge("dna", label, dna_sim * w_dna);
                }
            }
        }
    }

    // Edge 6: Critic co-endorsement with shrinkage (`count / (count + 3)`) + prolific-critic IDF damping
    // so a single critic (`count = 1`) carries <= 0.20 base weight and can never monopolize a thread.
    if w_critic > 0.0 {
        let seed_endorsers: i64 = conn.query_row(
            "SELECT COUNT(*) FROM critic_reviews WHERE imdb_id = ?1 AND score_0_100 >= 85.0",
            params![seed_imdb_id],
            |r| r.get(0),
        )?;

        if seed_endorsers > 0 {
            let mut stmt = conn.prepare(
                "SELECT cr2.imdb_id, cr2.critic_id, c.name,
                        (SELECT COUNT(*) FROM critic_reviews cr_all
                         WHERE cr_all.critic_id = cr2.critic_id AND cr_all.score_0_100 >= 85.0) AS prolific_85
                 FROM critic_reviews cr1
                 JOIN critic_reviews cr2
                   ON cr2.critic_id = cr1.critic_id
                  AND cr2.imdb_id != cr1.imdb_id
                  AND cr2.score_0_100 >= 85.0
                 JOIN critics c ON c.critic_id = cr2.critic_id
                 WHERE cr1.imdb_id = ?1
                   AND cr1.score_0_100 >= 85.0
                 ORDER BY cr2.imdb_id ASC, c.name ASC",
            )?;

            let rows = stmt.query_map(params![seed_imdb_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })?;

            let mut by_movie: BTreeMap<String, Vec<(String, i64)>> = BTreeMap::new();
            for row in rows {
                let (other_id, _cid, name, prolific_85) = row?;
                by_movie
                    .entry(other_id)
                    .or_default()
                    .push((name, prolific_85));
            }

            let mut scored_critics: Vec<(String, usize, f64, Vec<String>)> = by_movie
                .into_iter()
                .map(|(other_id, endorsers)| {
                    let count = endorsers.len();
                    let count_f = count as f64;
                    let shrinkage = count_f / (count_f + 3.0);
                    let idf_mean = endorsers
                        .iter()
                        .map(|(_, p85)| {
                            let prolific = (*p85).max(1) as f64;
                            1.0 / (1.0 + (prolific / 12.0).ln_1p())
                        })
                        .sum::<f64>()
                        / count_f;
                    let ratio = (count_f / seed_endorsers as f64).clamp(0.0, 1.0);
                    let base = if count == 1 {
                        // Single-critic hard cap so one critic's diary never overrides real craft/DNA links
                        (shrinkage * idf_mean).min(0.20)
                    } else {
                        (shrinkage * (0.55 + 0.45 * idf_mean) * (0.85 + 0.15 * ratio))
                            .clamp(0.24, 0.92)
                    };
                    let names: Vec<String> = endorsers.into_iter().map(|(n, _)| n).collect();
                    (other_id, count, base, names)
                })
                .collect();

            scored_critics.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| b.2.total_cmp(&a.2))
                    .then_with(|| a.0.cmp(&b.0))
            });
            scored_critics.truncate(80);

            for (other_id, shared_count, base, names) in scored_critics {
                let strength = base * w_critic;
                let preview = names.into_iter().take(2).collect::<Vec<_>>().join(", ");
                let label = if preview.is_empty() {
                    format!(
                        "Co-endorsed by {shared_count} {}",
                        if shared_count == 1 {
                            "critic"
                        } else {
                            "critics"
                        }
                    )
                } else if shared_count == 1 {
                    format!("Shared critic: {preview}")
                } else {
                    format!("Co-endorsed ({shared_count}): {preview}")
                };

                let acc = candidates.entry(other_id).or_default();
                acc.add_edge("critic_coendorsement", label, strength);
            }
        }
    }

    // Filter to craft-linked candidates in bridge_mode before batch-hydrating
    if query.bridge_mode {
        candidates.retain(|_, acc| {
            acc.edge_types.contains("director")
                || acc.edge_types.contains("cinematographer")
                || acc.edge_types.contains("composer")
                || acc.edge_types.contains("writer_cast")
                || acc.edge_types.contains("bridge_craft")
        });
    }

    // Precompute user's library genre/decade/country profile for 2-hop Bridge/Stretch novelty scoring
    let mut lib_genres: HashSet<String> = HashSet::new();
    let mut lib_decades: HashSet<i32> = HashSet::new();
    let mut lib_countries: HashSet<String> = HashSet::new();
    if query.bridge_mode {
        let mut prof_stmt = conn.prepare(
            "SELECT m.year, m.genres_json, m.countries_json
             FROM movies m
             JOIN library_state l ON l.imdb_id = m.imdb_id
             WHERE l.watched = 1 OR l.has_file = 1",
        )?;
        let rows = prof_stmt.query_map([], |r| {
            Ok((
                r.get::<_, Option<i32>>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (yr, g_json, c_json) = row?;
            if let Some(y) = yr {
                lib_decades.insert((y / 10) * 10);
            }
            for g in serde_json::from_str::<Vec<String>>(&g_json).unwrap_or_default() {
                lib_genres.insert(g.to_ascii_lowercase());
            }
            for c in serde_json::from_str::<Vec<String>>(&c_json).unwrap_or_default() {
                lib_countries.insert(c.to_ascii_uppercase());
            }
        }
    }
    let seed_decade = seed.year.map(|y| (y / 10) * 10);
    let seed_genres_lower: HashSet<String> =
        seed.genres.iter().map(|g| g.to_ascii_lowercase()).collect();
    let seed_countries_upper: HashSet<String> = seed
        .countries
        .iter()
        .map(|c| c.to_ascii_uppercase())
        .collect();

    // Batch-hydrate all candidate movies in chunks (eliminating N+1 SQLite round-trips)
    let cand_ids: Vec<String> = candidates.keys().cloned().collect();
    let mut hydrated_map = batch_hydrate_movies(&conn, &cand_ids, scoring, jellyfin_public_url)?;

    let mut recs: Vec<ThreadRecommendation> = Vec::with_capacity(candidates.len());

    for (imdb_id, mut acc) in candidates {
        let Some(m) = hydrated_map.remove(&imdb_id) else {
            continue;
        };

        if query.hide_owned && m.library.has_file {
            continue;
        }
        if query.only_unwatched && m.library.watched {
            continue;
        }

        if query.bridge_mode {
            let mut novelty_score = 0.0;
            let mut novelty_reasons = Vec::new();

            if let Some(y) = m.year {
                let dec = (y / 10) * 10;
                if seed_decade != Some(dec) {
                    novelty_score += if !lib_decades.contains(&dec) {
                        0.45
                    } else {
                        0.25
                    };
                    novelty_reasons.push(format!("{dec}s era"));
                }
            }

            let novel_genres: Vec<String> = m
                .genres
                .iter()
                .filter(|g| !seed_genres_lower.contains(&g.to_ascii_lowercase()))
                .cloned()
                .collect();
            if let Some(first_novel) = novel_genres.first() {
                let lib_new = novel_genres
                    .iter()
                    .any(|g| !lib_genres.contains(&g.to_ascii_lowercase()));
                novelty_score += if lib_new { 0.45 } else { 0.25 };
                novelty_reasons.push(first_novel.clone());
            }

            let novel_country = m
                .countries
                .iter()
                .find(|c| {
                    let up = c.to_ascii_uppercase();
                    !seed_countries_upper.contains(&up) && !lib_countries.contains(&up)
                })
                .cloned();
            if let Some(country) = novel_country {
                novelty_score += 0.40;
                novelty_reasons.push(format!("{country} cinema"));
            } else if m.original_lang.is_some() && m.original_lang != seed.original_lang {
                novelty_score += 0.30;
                if let Some(lang) = &m.original_lang {
                    novelty_reasons.push(format!("lang:{lang}"));
                }
            }

            if novelty_score > 0.0 {
                acc.add_edge(
                    "bridge_stretch",
                    format!("Bridge Stretch: {}", novelty_reasons.join(" | ")),
                    novelty_score,
                );
            } else {
                acc.score *= 0.4;
            }
        }

        let synergy = if acc.edge_types.len() > 1 {
            0.12 * (acc.edge_types.len() - 1) as f64
        } else {
            0.0
        };
        let quality_tie = m.composite_score.unwrap_or(65.0) / 100.0 * 0.08;
        let final_score = ((acc.score + synergy + quality_tie) * 100.0).round() / 100.0;

        acc.badges.sort_by(|a, b| {
            b.weight
                .total_cmp(&a.weight)
                .then_with(|| a.label.cmp(&b.label))
        });

        recs.push(ThreadRecommendation {
            imdb_id: m.imdb_id,
            tmdb_id: m.tmdb_id,
            title: m.title,
            year: m.year,
            runtime_min: m.runtime_min,
            genres: m.genres,
            poster_path: m.poster_path,
            imdb_rating: m.imdb_rating,
            imdb_votes: m.imdb_votes,
            tmdb_rating: m.tmdb_rating,
            metacritic: m.metacritic,
            rt_critic: m.rt_critic,
            composite_score: m.composite_score,
            source_count: m.source_count,
            thread_score: final_score,
            edges: acc.badges,
            library: m.library,
            transfer: None,
        });
    }

    recs.sort_by(|a, b| {
        b.thread_score
            .total_cmp(&a.thread_score)
            .then_with(|| {
                b.composite_score
                    .unwrap_or(0.0)
                    .total_cmp(&a.composite_score.unwrap_or(0.0))
            })
            .then_with(|| a.imdb_id.cmp(&b.imdb_id))
    });

    let limit = if query.limit == 0 {
        12
    } else {
        query.limit.clamp(1, 30)
    };
    let mut recs = select_diverse_recommendations(recs, limit, w_critic, w_dna);
    drop(conn);
    if !recs.is_empty() {
        let ids: Vec<String> = recs.iter().map(|r| r.imdb_id.clone()).collect();
        let mut tmap = db.load_transfer_summaries(&ids)?;
        for r in &mut recs {
            r.transfer = tmap.remove(&r.imdb_id);
        }
    }

    Ok(Some(ThreadResponse {
        seed,
        weights: ThreadWeights {
            director: w_director,
            cinematographer: w_dp,
            composer: w_composer,
            writer_cast: w_writer_cast,
            dna: w_dna,
            critic_coendorsement: w_critic,
        },
        bridge_mode: query.bridge_mode,
        recommendations: recs,
    }))
}

fn is_generic_tmdb_keyword(kw: &str) -> bool {
    matches!(
        kw.trim().to_ascii_lowercase().as_str(),
        "woman director"
            | "based on novel or book"
            | "based on true story"
            | "aftercreditsstinger"
            | "duringcreditsstinger"
            | "sequel"
            | "remake"
            | "independent film"
            | "biography"
            | "flashback"
    )
}

/// 2-pass diversity selector ensuring no single pure-edge category (especially `critic_coendorsement`)
/// monopolizes all thread slots, while multi-edge intersections remain uncapped.
fn select_diverse_recommendations(
    sorted_recs: Vec<ThreadRecommendation>,
    limit: usize,
    w_critic: f64,
    w_dna: f64,
) -> Vec<ThreadRecommendation> {
    if sorted_recs.len() <= limit {
        return sorted_recs;
    }

    let scale = (limit as f64 / 12.0).max(1.0);
    let pure_critic_cap = if w_critic > 1.2 {
        (4.0 * scale).round() as usize
    } else {
        (3.0 * scale).round() as usize
    };
    let pure_dna_cap = if w_dna > 1.1 {
        (5.0 * scale).round() as usize
    } else {
        (4.0 * scale).round() as usize
    };
    let pure_role_cap = (4.0 * scale).round() as usize;

    let mut selected: Vec<ThreadRecommendation> = Vec::with_capacity(limit);
    let mut deferred: Vec<ThreadRecommendation> = Vec::new();
    let mut pure_counts: HashMap<String, usize> = HashMap::new();

    for rec in sorted_recs {
        if selected.len() >= limit {
            break;
        }
        let distinct_types: HashSet<&str> =
            rec.edges.iter().map(|e| e.edge_type.as_str()).collect();
        if distinct_types.len() >= 2 {
            // Multi-edge intersections (e.g. Director + DNA, DP + Critic) are always uncapped
            selected.push(rec);
            continue;
        }
        let sole = distinct_types.into_iter().next().unwrap_or("other");
        let cap = match sole {
            "critic_coendorsement" => pure_critic_cap,
            "dna" => pure_dna_cap,
            _ => pure_role_cap,
        };
        let used = pure_counts.entry(sole.to_string()).or_insert(0);
        if *used < cap {
            *used += 1;
            selected.push(rec);
        } else {
            deferred.push(rec);
        }
    }

    // Pass 2: backfill any remaining slots cleanly in score order
    for rec in deferred {
        if selected.len() >= limit {
            break;
        }
        selected.push(rec);
    }

    selected
}

fn dedup_matching_display(values: &[String], target_lower: &HashSet<String>) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for v in values {
        let lower = v.to_ascii_lowercase();
        if target_lower.contains(&lower) && seen.insert(lower) {
            out.push(v.clone());
        }
    }
    out.sort();
    out
}

type DnaMetaMap = HashMap<String, (Option<i32>, Vec<String>, Vec<String>)>;

fn batch_load_dna_meta(conn: &rusqlite::Connection, ids: &[String]) -> Result<DnaMetaMap> {
    let mut out = HashMap::with_capacity(ids.len());
    for chunk in ids.chunks(BATCH_CHUNK_SIZE) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT m.imdb_id, m.year, m.genres_json, COALESCE(l.jellyfin_tags_json, '[]')
             FROM movies m
             LEFT JOIN library_state l ON l.imdb_id = m.imdb_id
             WHERE m.imdb_id IN ({placeholders})"
        );
        let sql_params: Vec<SqlValue> = chunk.iter().cloned().map(SqlValue::Text).collect();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(sql_params.iter()), |r| {
            let genres_json: String = r.get(2)?;
            let tags_json: String = r.get(3)?;
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<i32>>(1)?,
                serde_json::from_str::<Vec<String>>(&genres_json).unwrap_or_default(),
                serde_json::from_str::<Vec<String>>(&tags_json).unwrap_or_default(),
            ))
        })?;
        for row in rows {
            let (id, yr, genres, tags) = row?;
            out.insert(id, (yr, genres, tags));
        }
    }
    Ok(out)
}

fn batch_load_keywords(
    conn: &rusqlite::Connection,
    ids: &[String],
) -> Result<HashMap<String, Vec<(i64, String)>>> {
    let mut out: HashMap<String, Vec<(i64, String)>> = HashMap::new();
    for chunk in ids.chunks(BATCH_CHUNK_SIZE) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT imdb_id, keyword_id, keyword_name
             FROM movie_keywords
             WHERE imdb_id IN ({placeholders})
             ORDER BY imdb_id ASC, keyword_id ASC"
        );
        let sql_params: Vec<SqlValue> = chunk.iter().cloned().map(SqlValue::Text).collect();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(sql_params.iter()), |r| {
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

struct MovieHydrated {
    imdb_id: String,
    tmdb_id: Option<i64>,
    title: String,
    year: Option<i32>,
    runtime_min: Option<i32>,
    genres: Vec<String>,
    countries: Vec<String>,
    original_lang: Option<String>,
    poster_path: Option<String>,
    imdb_rating: Option<f64>,
    imdb_votes: Option<i64>,
    tmdb_rating: Option<f64>,
    metacritic: Option<i32>,
    rt_critic: Option<i32>,
    composite_score: Option<f64>,
    source_count: u8,
    library: LibraryInfo,
}

fn batch_hydrate_movies(
    conn: &rusqlite::Connection,
    ids: &[String],
    scoring: &ScoringConfig,
    jellyfin_public_url: Option<&str>,
) -> Result<HashMap<String, MovieHydrated>> {
    let mut out = HashMap::with_capacity(ids.len());
    let default_weights = scoring.default_weights();

    for chunk in ids.chunks(BATCH_CHUNK_SIZE) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT
                m.imdb_id, m.tmdb_id, m.title, m.year, m.runtime_min, m.genres_json,
                m.poster_path, m.imdb_rating, m.imdb_votes, m.tmdb_rating, m.tmdb_votes,
                m.rt_critic, m.rt_audience, m.metacritic, m.countries_json, m.original_lang,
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
            let genres_json: String = r.get(5)?;
            let countries_json: String = r.get(14)?;
            let imdb_rating: Option<f64> = r.get(7)?;
            let imdb_votes: Option<i64> = r.get(8)?;
            let tmdb_rating: Option<f64> = r.get(9)?;
            let tmdb_votes: Option<i64> = r.get(10)?;
            let rt_critic: Option<i32> = r.get(11)?;
            let rt_audience: Option<i32> = r.get(12)?;
            let metacritic: Option<i32> = r.get(13)?;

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
                &default_weights,
                scoring.imdb_prior_votes,
                scoring.tmdb_prior_votes,
                scoring.global_mean,
            );

            Ok(MovieHydrated {
                imdb_id: r.get(0)?,
                tmdb_id: r.get(1)?,
                title: r.get(2)?,
                year: r.get(3)?,
                runtime_min: r.get(4)?,
                genres: serde_json::from_str(&genres_json).unwrap_or_default(),
                countries: serde_json::from_str(&countries_json).unwrap_or_default(),
                original_lang: r.get(15)?,
                poster_path: r.get(6)?,
                imdb_rating,
                imdb_votes,
                tmdb_rating,
                metacritic,
                rt_critic,
                composite_score: breakdown
                    .as_ref()
                    .map(|b| (b.composite * 10.0).round() / 10.0),
                source_count: breakdown.as_ref().map_or(0, |b| b.source_count),
                library: LibraryInfo::from_row_at(r, 16, jellyfin_public_url)?,
            })
        })?;
        for row in rows {
            let item = row?;
            out.insert(item.imdb_id.clone(), item);
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::{ArrLibraryItem, JellyfinMovieState};
    use crate::db::credits::{CreditInput, KeywordInput, PersonInput, TmdbEnrichmentInput};
    use crate::db::movies::ImdbMovieInput;

    #[test]
    fn pull_the_thread_scores_deduplicates_respects_bridge_and_handles_duplicate_tags_without_underflow()
     {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();

        db.bulk_upsert_imdb_movies(
            &[
                ImdbMovieInput {
                    imdb_id: "tt1856101".into(),
                    title: "Blade Runner 2049".into(),
                    original_title: None,
                    year: Some(2017),
                    runtime_min: Some(164),
                    genres: vec!["Drama".into(), "Sci-Fi".into()],
                    imdb_rating: 8.0,
                    imdb_votes: 680_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt3397884".into(),
                    title: "Sicario".into(),
                    original_title: None,
                    year: Some(2015),
                    runtime_min: Some(121),
                    genres: vec!["Crime".into(), "Drama".into()],
                    imdb_rating: 7.7,
                    imdb_votes: 500_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt1160419".into(),
                    title: "Dune".into(),
                    original_title: None,
                    year: Some(2021),
                    runtime_min: Some(155),
                    genres: vec!["Adventure".into(), "Sci-Fi".into()],
                    imdb_rating: 8.0,
                    imdb_votes: 900_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0083658".into(),
                    title: "Blade Runner".into(),
                    original_title: None,
                    year: Some(1982),
                    runtime_min: Some(117),
                    genres: vec![
                        "Drama".into(),
                        "drama".into(),
                        "DRAMA".into(),
                        "Sci-Fi".into(),
                    ],
                    imdb_rating: 8.1,
                    imdb_votes: 830_000,
                },
            ],
            &scoring,
        )
        .unwrap();

        let villeneuve = PersonInput {
            tmdb_person_id: 137427,
            imdb_nconst: None,
            name: "Denis Villeneuve".into(),
            profile_path: None,
        };
        let deakins = PersonInput {
            tmdb_person_id: 153,
            imdb_nconst: None,
            name: "Roger Deakins".into(),
            profile_path: None,
        };
        let zimmer = PersonInput {
            tmdb_person_id: 947,
            imdb_nconst: None,
            name: "Hans Zimmer".into(),
            profile_path: None,
        };

        db.save_tmdb_enrichment(
            &TmdbEnrichmentInput {
                imdb_id: "tt1856101".into(),
                tmdb_id: 335984,
                title: Some("Blade Runner 2049".into()),
                original_title: None,
                year: Some(2017),
                runtime_min: Some(164),
                genres: vec!["Drama".into(), "Sci-Fi".into()],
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
                credits: vec![
                    CreditInput {
                        person: villeneuve.clone(),
                        role: "director".into(),
                        billing_order: 0,
                    },
                    CreditInput {
                        person: deakins.clone(),
                        role: "cinematographer".into(),
                        billing_order: 1,
                    },
                    CreditInput {
                        person: zimmer.clone(),
                        role: "composer".into(),
                        billing_order: 2,
                    },
                ],
                keywords: vec![
                    KeywordInput {
                        keyword_id: 100,
                        keyword_name: "cyberpunk".into(),
                    },
                    KeywordInput {
                        keyword_id: 101,
                        keyword_name: "dystopia".into(),
                    },
                ],
                recommended_tmdb_ids: vec![78],
            },
            &scoring,
        )
        .unwrap();

        db.save_tmdb_enrichment(
            &TmdbEnrichmentInput {
                imdb_id: "tt3397884".into(),
                tmdb_id: 273481,
                title: Some("Sicario".into()),
                original_title: None,
                year: Some(2015),
                runtime_min: Some(121),
                genres: vec!["Crime".into(), "Drama".into()],
                countries: vec!["US".into()],
                original_lang: Some("en".into()),
                poster_path: None,
                backdrop_path: None,
                overview: None,
                tagline: None,
                tmdb_collection_id: None,
                tmdb_collection_name: None,
                tmdb_collection_poster: None,
                tmdb_rating: Some(7.4),
                tmdb_votes: Some(8500),
                credits: vec![
                    CreditInput {
                        person: villeneuve.clone(),
                        role: "director".into(),
                        billing_order: 0,
                    },
                    CreditInput {
                        person: deakins,
                        role: "cinematographer".into(),
                        billing_order: 1,
                    },
                ],
                keywords: vec![],
                recommended_tmdb_ids: vec![],
            },
            &scoring,
        )
        .unwrap();

        db.save_tmdb_enrichment(
            &TmdbEnrichmentInput {
                imdb_id: "tt1160419".into(),
                tmdb_id: 438631,
                title: Some("Dune".into()),
                original_title: None,
                year: Some(2021),
                runtime_min: Some(155),
                genres: vec!["Adventure".into(), "Sci-Fi".into()],
                countries: vec!["US".into()],
                original_lang: Some("en".into()),
                poster_path: None,
                backdrop_path: None,
                overview: None,
                tagline: None,
                tmdb_collection_id: None,
                tmdb_collection_name: None,
                tmdb_collection_poster: None,
                tmdb_rating: Some(7.8),
                tmdb_votes: Some(12_000),
                credits: vec![
                    CreditInput {
                        person: villeneuve,
                        role: "director".into(),
                        billing_order: 0,
                    },
                    CreditInput {
                        person: zimmer,
                        role: "composer".into(),
                        billing_order: 1,
                    },
                ],
                keywords: vec![KeywordInput {
                    keyword_id: 101,
                    keyword_name: "dystopia".into(),
                }],
                recommended_tmdb_ids: vec![],
            },
            &scoring,
        )
        .unwrap();

        db.save_tmdb_enrichment(
            &TmdbEnrichmentInput {
                imdb_id: "tt0083658".into(),
                tmdb_id: 78,
                title: Some("Blade Runner".into()),
                original_title: None,
                year: Some(1982),
                runtime_min: Some(117),
                genres: vec!["Drama".into(), "Sci-Fi".into()],
                countries: vec!["US".into()],
                original_lang: Some("en".into()),
                poster_path: None,
                backdrop_path: None,
                overview: None,
                tagline: None,
                tmdb_collection_id: None,
                tmdb_collection_name: None,
                tmdb_collection_poster: None,
                tmdb_rating: Some(7.9),
                tmdb_votes: Some(14_000),
                credits: vec![],
                keywords: vec![KeywordInput {
                    keyword_id: 100,
                    keyword_name: "cyberpunk".into(),
                }],
                recommended_tmdb_ids: vec![335984],
            },
            &scoring,
        )
        .unwrap();

        db.sync_arr_library(
            "radarr",
            &[ArrLibraryItem {
                imdb_id: Some("tt3397884".into()),
                tmdb_id: Some(273481),
                arr_id: "10".into(),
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
            }],
        )
        .unwrap();

        // Duplicate case-variant tags on Blade Runner ("Vibes", "vibes", "VIBES") must NEVER underflow
        db.sync_jellyfin_library(&[
            JellyfinMovieState {
                imdb_id: Some("tt1856101".into()),
                tmdb_id: Some(335984),
                jellyfin_id: "jf-br2049".into(),
                watched: true,
                play_count: 2,
                favorite: true,
                tags: vec!["Vibes".into()],
            },
            JellyfinMovieState {
                imdb_id: Some("tt0083658".into()),
                tmdb_id: Some(78),
                jellyfin_id: "jf-br".into(),
                watched: false,
                play_count: 0,
                favorite: false,
                tags: vec!["Vibes".into(), "vibes".into(), "VIBES".into()],
            },
            JellyfinMovieState {
                imdb_id: Some("tt3397884".into()),
                tmdb_id: Some(273481),
                jellyfin_id: "jf-sicario".into(),
                watched: true,
                play_count: 1,
                favorite: false,
                tags: vec![],
            },
        ])
        .unwrap();

        {
            let conn = db.conn().unwrap();
            conn.execute(
                "INSERT INTO critics (critic_id, name, publication, scored_count) VALUES ('c1', 'Mark Kermode', 'BBC', 150)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO critic_reviews (critic_id, imdb_id, score_0_100) VALUES ('c1', 'tt1856101', 92.0), ('c1', 'tt0083658', 95.0)",
                [],
            )
            .unwrap();
        }

        let res = pull_the_thread(
            &db,
            "tt1856101",
            &ThreadQuery::default(),
            &scoring,
            Some("http://jf.local"),
        )
        .unwrap()
        .expect("seed must exist");

        assert_eq!(res.recommendations.len(), 3);
        let br = res
            .recommendations
            .iter()
            .find(|r| r.imdb_id == "tt0083658")
            .unwrap();
        assert!(
            br.edges
                .iter()
                .any(|e| e.edge_type == "dna" && e.label.contains("Shared Tag: #Vibes"))
        );
        assert!(
            br.edges
                .iter()
                .any(|e| e.edge_type == "dna" && e.label.contains("Mutual Thematic Twin"))
        );
        assert!(
            br.edges
                .iter()
                .any(|e| e.edge_type == "critic_coendorsement" && e.label.contains("Mark Kermode"))
        );
        // Single critic co-endorsement must stay damped (<= 0.20 * w_critic)
        let single_critic_edge = br
            .edges
            .iter()
            .find(|e| e.edge_type == "critic_coendorsement")
            .unwrap();
        assert!(
            single_critic_edge.weight <= 0.20,
            "single critic edge weight {} exceeded 0.20 cap",
            single_critic_edge.weight
        );

        // Bridge/Stretch excludes non-craft Blade Runner
        let bridge = pull_the_thread(
            &db,
            "tt1856101",
            &ThreadQuery {
                bridge_mode: true,
                ..Default::default()
            },
            &scoring,
            None,
        )
        .unwrap()
        .unwrap();
        assert!(
            bridge
                .recommendations
                .iter()
                .all(|r| r.imdb_id != "tt0083658")
        );
        assert!(
            bridge
                .recommendations
                .iter()
                .any(|r| r.edges.iter().any(|e| e.edge_type == "bridge_stretch"))
        );
    }

    #[test]
    fn single_critic_cannot_monopolize_thread_slots_and_diversity_caps_apply() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();

        let mut movies = vec![ImdbMovieInput {
            imdb_id: "tt0335266".into(),
            title: "Lost in Translation".into(),
            original_title: None,
            year: Some(2003),
            runtime_min: Some(102),
            genres: vec!["Drama".into(), "Romance".into()],
            imdb_rating: 7.7,
            imdb_votes: 500_000,
        }];
        // 10 pure single-critic diary films + 3 thematic twins + 3 director films
        for i in 1..=16 {
            movies.push(ImdbMovieInput {
                imdb_id: format!("tt10000{i:02}"),
                title: format!("Film {i}"),
                original_title: None,
                year: Some(2000 + i),
                runtime_min: Some(105),
                genres: vec!["Drama".into()],
                imdb_rating: 8.0,
                imdb_votes: 100_000,
            });
        }
        db.bulk_upsert_imdb_movies(&movies, &scoring).unwrap();

        let sofia = PersonInput {
            tmdb_person_id: 1769,
            imdb_nconst: None,
            name: "Sofia Coppola".into(),
            profile_path: None,
        };
        db.save_tmdb_enrichment(
            &TmdbEnrichmentInput {
                imdb_id: "tt0335266".into(),
                tmdb_id: 153,
                title: Some("Lost in Translation".into()),
                original_title: None,
                year: Some(2003),
                runtime_min: Some(102),
                genres: vec!["Drama".into(), "Romance".into()],
                countries: vec!["US".into()],
                original_lang: Some("en".into()),
                poster_path: None,
                backdrop_path: None,
                overview: None,
                tagline: None,
                tmdb_collection_id: None,
                tmdb_collection_name: None,
                tmdb_collection_poster: None,
                tmdb_rating: Some(7.4),
                tmdb_votes: Some(7000),
                credits: vec![CreditInput {
                    person: sofia.clone(),
                    role: "director".into(),
                    billing_order: 0,
                }],
                keywords: vec![],
                recommended_tmdb_ids: vec![5011, 5012, 5013],
            },
            &scoring,
        )
        .unwrap();

        // 3 thematic twins (11..=13)
        for i in 11..=13 {
            db.save_tmdb_enrichment(
                &TmdbEnrichmentInput {
                    imdb_id: format!("tt10000{i:02}"),
                    tmdb_id: 5000 + i as i64,
                    title: Some(format!("Twin {i}")),
                    original_title: None,
                    year: Some(2005),
                    runtime_min: Some(100),
                    genres: vec!["Drama".into(), "Romance".into()],
                    countries: vec!["US".into()],
                    original_lang: Some("en".into()),
                    poster_path: None,
                    backdrop_path: None,
                    overview: None,
                    tagline: None,
                    tmdb_collection_id: None,
                    tmdb_collection_name: None,
                    tmdb_collection_poster: None,
                    tmdb_rating: Some(7.8),
                    tmdb_votes: Some(6000),
                    credits: vec![],
                    keywords: vec![],
                    recommended_tmdb_ids: vec![],
                },
                &scoring,
            )
            .unwrap();
        }
        // 3 same-director films (14..=16)
        for i in 14..=16 {
            db.save_tmdb_enrichment(
                &TmdbEnrichmentInput {
                    imdb_id: format!("tt10000{i:02}"),
                    tmdb_id: 5000 + i as i64,
                    title: Some(format!("Coppola {i}")),
                    original_title: None,
                    year: Some(2006),
                    runtime_min: Some(100),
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
                    tmdb_rating: Some(7.5),
                    tmdb_votes: Some(5000),
                    credits: vec![CreditInput {
                        person: sofia.clone(),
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

        // Single prolific critic gives >= 85 to seed + films 1..=10
        {
            let conn = db.conn().unwrap();
            conn.execute(
                "INSERT INTO critics (critic_id, name, publication, scored_count) VALUES ('solo', 'Solo Critic', 'Diary', 50)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO critic_reviews (critic_id, imdb_id, score_0_100) VALUES ('solo', 'tt0335266', 95.0)",
                [],
            )
            .unwrap();
            for i in 1..=10 {
                conn.execute(
                    "INSERT INTO critic_reviews (critic_id, imdb_id, score_0_100) VALUES ('solo', ?1, 95.0)",
                    params![format!("tt10000{i:02}")],
                )
                .unwrap();
            }
        }

        let res = pull_the_thread(&db, "tt0335266", &ThreadQuery::default(), &scoring, None)
            .unwrap()
            .unwrap();
        assert_eq!(res.recommendations.len(), 12);

        // Top 6 must be the 3 Same Director + 3 Thematic Twins, NOT the single-critic diary!
        let top6_ids: HashSet<&str> = res
            .recommendations
            .iter()
            .take(6)
            .map(|r| r.imdb_id.as_str())
            .collect();
        for i in 11..=16 {
            assert!(
                top6_ids.contains(format!("tt10000{i:02}").as_str()),
                "expected Director/Twin tt10000{i:02} in top 6, got {top6_ids:?}"
            );
        }
        // Pure critic_coendorsement cards should be capped in Pass 1 (here 6 remain so backfill fills cleanly,
        // while Director + Thematic Twins all rank strictly above single-critic edges).
        let solo_edge = res
            .recommendations
            .iter()
            .find(|r| r.imdb_id == "tt1000001")
            .unwrap()
            .edges
            .iter()
            .find(|e| e.edge_type == "critic_coendorsement")
            .unwrap();
        assert!(solo_edge.weight <= 0.20);
    }

    #[test]
    fn pull_the_thread_handles_extreme_i32_years_without_overflow() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("year_overflow.db")).unwrap();
        let scoring = ScoringConfig::default();
        db.bulk_upsert_imdb_movies(
            &[
                ImdbMovieInput {
                    imdb_id: "tt2000001".into(),
                    title: "Seed Film".into(),
                    original_title: None,
                    year: Some(2000),
                    runtime_min: Some(100),
                    genres: vec!["Drama".into(), "Sci-Fi".into()],
                    imdb_rating: 8.0,
                    imdb_votes: 50_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt2000002".into(),
                    title: "Extreme Year Film".into(),
                    original_title: None,
                    year: Some(i32::MIN),
                    runtime_min: Some(100),
                    genres: vec!["Drama".into(), "Sci-Fi".into()],
                    imdb_rating: 8.0,
                    imdb_votes: 50_000,
                },
            ],
            &scoring,
        )
        .unwrap();

        let res = pull_the_thread(&db, "tt2000001", &ThreadQuery::default(), &scoring, None)
            .unwrap()
            .unwrap();
        assert_eq!(res.seed.imdb_id, "tt2000001");
    }
}
