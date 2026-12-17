// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Faceted library browsing API with natural A-Z letter jump counts, strict downloaded-quality sorting, and transfer flag filters.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::api::{ApiError, AppState, validate_opt_finite};
use crate::connectors::build_arr_web_url;
use crate::db::Database;
use crate::db::movies::LibraryInfo;
use crate::db::transfers::{TransferGuideEntry, TransferSummary, decode_transfer_entry};
use crate::engine::transfers::{
    AuditFlagKind, TransferProfileMappings, evaluate_transfer_flags, is_4k_resolution,
    is_original_audio_missing,
};

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct LibraryBrowseParams {
    pub q: Option<String>,
    pub letter: Option<String>,
    /// all | on_disk | missing | downloading | unmonitored | below_4k
    pub status: Option<String>,
    /// all | unwatched | watched | favorites
    pub watch: Option<String>,
    /// 2160p | 1080p | sd_720p
    pub resolution: Option<String>,
    /// remux | bluray | webdl | webrip | hdtv_sd
    pub quality_source: Option<String>,
    pub hdr_only: bool,
    pub atmos_only: bool,
    pub missing_subtitles: bool,
    pub profile_id: Option<String>,
    pub min_size_gb: Option<f64>,
    /// any | botched_4k | no_official_4k | edition_mismatch | upgrade_worthy | space_saver | audio_or_hdr_note
    pub audit_flag: Option<String>,
    pub genre: Option<String>,
    pub exclude_genre: bool,
    pub tag: Option<String>,
    pub year_min: Option<i32>,
    pub year_max: Option<i32>,
    pub min_score: Option<f64>,
    pub max_score: Option<f64>,
    /// title | quality | composite | imdb | year | size | runtime | added
    pub sort: Option<String>,
    /// asc | desc
    pub dir: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DirectorRef {
    pub tmdb_person_id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProfileFacet {
    pub id: String,
    pub name: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryBrowseFacets {
    pub profiles: Vec<ProfileFacet>,
    pub genres: Vec<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryBrowseItem {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub sort_title: String,
    pub year: Option<i32>,
    pub runtime_min: Option<i32>,
    pub original_lang: Option<String>,
    pub genres: Vec<String>,
    pub poster_path: Option<String>,
    pub overview: Option<String>,
    pub imdb_rating: Option<f64>,
    pub imdb_votes: Option<i64>,
    pub metacritic: Option<i32>,
    pub rt_critic: Option<i32>,
    pub composite_score: Option<f64>,
    pub director: Option<DirectorRef>,
    pub library: LibraryInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<TransferSummary>,
    pub audit_flags: Vec<AuditFlagKind>,
    pub recommended_profile_id: Option<String>,
    pub recommended_profile_name: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct LibraryBrowseResponse {
    pub total: usize,
    pub library_total: usize,
    pub filtered_total_bytes: i64,
    pub limit: usize,
    pub offset: usize,
    pub letter_counts: BTreeMap<String, usize>,
    pub facets: LibraryBrowseFacets,
    pub items: Vec<LibraryBrowseItem>,
}

/// Strips leading English articles ("The ", "A ", "An ") case-insensitively for natural A-Z sorting.
pub fn natural_sort_title(title: &str) -> String {
    let trimmed = title.trim();
    let lower = trimmed.to_ascii_lowercase();
    let stripped = if lower.starts_with("the ") && trimmed.len() > 4 {
        trimmed[4..].trim_start()
    } else if lower.starts_with("an ") && trimmed.len() > 3 {
        trimmed[3..].trim_start()
    } else if lower.starts_with("a ") && trimmed.len() > 2 {
        trimmed[2..].trim_start()
    } else {
        trimmed
    };
    if stripped.is_empty() {
        trimmed.to_string()
    } else {
        stripped.to_string()
    }
}

/// Buckets a natural sort title into `"#"` or `"A"`..`"Z"`.
pub fn title_letter_bucket(sort_title: &str) -> String {
    match sort_title.chars().next() {
        Some(ch) if ch.is_ascii_alphabetic() => ch.to_ascii_uppercase().to_string(),
        _ => "#".to_string(),
    }
}

fn matches_quality_source(source: &str, library: &LibraryInfo) -> bool {
    if !library.has_file {
        return false;
    }
    let q = library
        .quality_name
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let rank = library.quality_rank;
    match source {
        "remux" => q.contains("remux") || rank == 100 || rank == 65,
        "bluray" => {
            !q.contains("remux")
                && (q.contains("bluray")
                    || q.contains("blu-ray")
                    || q.contains("brrip")
                    || q.contains("bdrip")
                    || matches!(rank, 90 | 60 | 30))
        }
        "webdl" => q.contains("webdl") || q.contains("web-dl") || matches!(rank, 80 | 50 | 25),
        "webrip" => {
            !q.contains("webdl")
                && !q.contains("web-dl")
                && (q.contains("webrip") || q.contains("web-rip") || matches!(rank, 75 | 45 | 20))
        }
        "hdtv_sd" => {
            q.contains("hdtv")
                || q.contains("dvd")
                || q.contains("sdtv")
                || q.contains("480")
                || q.contains("576")
                || matches!(rank, 70 | 40 | 10)
        }
        _ => true,
    }
}

fn matches_resolution(res_filter: &str, library: &LibraryInfo) -> bool {
    if !library.has_file {
        return false;
    }
    let is_4k = is_4k_resolution(library.resolution.as_deref());
    let is_1080 = !is_4k
        && library
            .resolution
            .as_deref()
            .is_some_and(|r| r.to_ascii_lowercase().contains("1080"));
    match res_filter {
        "2160p" => is_4k,
        "1080p" => is_1080,
        "sd_720p" => !is_4k && !is_1080,
        _ => true,
    }
}

fn matches_audit_flag(flag_filter: &str, flags: &[AuditFlagKind]) -> bool {
    match flag_filter {
        "any" => flags
            .iter()
            .any(|f| !matches!(f, AuditFlagKind::AudioOrHdrNote)),
        "botched_4k" => flags.contains(&AuditFlagKind::Botched4k),
        "no_official_4k" => flags.contains(&AuditFlagKind::NoOfficial4k),
        "edition_mismatch" => flags.contains(&AuditFlagKind::EditionMismatch),
        "upgrade_worthy" => flags.contains(&AuditFlagKind::UpgradeWorthy),
        "below_hd" => flags.contains(&AuditFlagKind::BelowHd),
        "original_audio_missing" => flags.contains(&AuditFlagKind::OriginalAudioMissing),
        "space_saver" => flags.contains(&AuditFlagKind::SpaceSaver),
        "wrong_profile" => flags.contains(&AuditFlagKind::WrongProfile),
        "audio_or_hdr_note" => flags.contains(&AuditFlagKind::AudioOrHdrNote),
        _ => true,
    }
}

struct CachedBrowseRecord {
    item: LibraryBrowseItem,
    title_lower: String,
    sort_title_lower: String,
    original_title_lower: Option<String>,
    director_lower: Option<String>,
    quality_name_lower: Option<String>,
    file_edition_lower: Option<String>,
    tags_lower: Vec<String>,
    genres_lower: Vec<String>,
    letter_idx: u8,
}

#[inline]
fn letter_to_idx(s: &str) -> u8 {
    match s.as_bytes().first().copied() {
        Some(b'A'..=b'Z') => (s.as_bytes()[0] - b'A') + 1,
        Some(b'a'..=b'z') => (s.as_bytes()[0] - b'a') + 1,
        _ => 0,
    }
}

#[inline]
fn idx_to_letter_key(idx: usize) -> String {
    if idx == 0 {
        "#".to_string()
    } else {
        (((idx - 1) as u8 + b'A') as char).to_string()
    }
}

struct LibraryBrowseSnapshot {
    records: Vec<CachedBrowseRecord>,
    facets: LibraryBrowseFacets,
}

fn browse_snapshot_fingerprint(
    mappings: &TransferProfileMappings,
    profile_names: &HashMap<String, String>,
    jellyfin_public_url: Option<&str>,
    radarr_url: Option<&str>,
    scryer_url: Option<&str>,
) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    mappings.botched_4k_profile_id.hash(&mut h);
    mappings.no_official_4k_profile_id.hash(&mut h);
    mappings.space_saver_1080p_profile_id.hash(&mut h);
    mappings.reference_4k_profile_id.hash(&mut h);
    mappings.worth_it_4k_profile_id.hash(&mut h);
    mappings.upscale_hdr_profile_id.hash(&mut h);
    mappings.hd_1080p_profile_id.hash(&mut h);
    let mut sorted_profiles: Vec<(&String, &String)> = profile_names.iter().collect();
    sorted_profiles.sort_by(|a, b| a.0.cmp(b.0));
    sorted_profiles.hash(&mut h);
    jellyfin_public_url.hash(&mut h);
    radarr_url.hash(&mut h);
    scryer_url.hash(&mut h);
    h.finish()
}

fn load_or_build_library_snapshot(
    db: &Database,
    mappings: &TransferProfileMappings,
    profile_names: &HashMap<String, String>,
    jellyfin_public_url: Option<&str>,
    radarr_url: Option<&str>,
    scryer_url: Option<&str>,
) -> anyhow::Result<Arc<LibraryBrowseSnapshot>> {
    let fp = browse_snapshot_fingerprint(
        mappings,
        profile_names,
        jellyfin_public_url,
        radarr_url,
        scryer_url,
    );
    if let Some(cached) = db.cache().get_library_snapshot::<LibraryBrowseSnapshot>(fp) {
        return Ok(cached);
    }
    let cache_key = db.cache().library_key(fp);
    let conn = db.conn()?;

    // Batch-load primary director per library movie in a single indexed pass
    let mut directors: FxHashMap<String, DirectorRef> = FxHashMap::default();
    {
        let mut dir_stmt = conn.prepare(
            "SELECT mc.imdb_id, p.tmdb_person_id, p.name
             FROM movie_credits mc
             JOIN library_state l ON l.imdb_id = mc.imdb_id
             JOIN people p ON p.tmdb_person_id = mc.tmdb_person_id
             WHERE mc.role = 'director'
               AND (l.in_arr = 1 OR l.has_file = 1 OR l.jellyfin_id IS NOT NULL)
             ORDER BY COALESCE(mc.billing_order, 9999) ASC",
        )?;
        let rows = dir_stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                DirectorRef {
                    tmdb_person_id: r.get(1)?,
                    name: r.get(2)?,
                },
            ))
        })?;
        for row in rows {
            let (imdb_id, director) = row?;
            directors.entry(imdb_id).or_insert(director);
        }
    }

    // Batch-load all transfer guides for library movies
    let mut guides: FxHashMap<String, TransferGuideEntry> = FxHashMap::default();
    {
        let mut tg_stmt = conn.prepare(
            "SELECT
                tg.imdb_id, COALESCE(m.title, tg.title), COALESCE(m.year, tg.year),
                tg.video_tier, tg.hdr_verdict, tg.audio_verdict,
                tg.recommended_edition, tg.avoid_editions_json, tg.edition_note,
                tg.aspect_ratio_verdict, tg.aspect_note, tg.three_d_verdict,
                tg.transfer_note, tg.sources_json
             FROM transfer_guides tg
             JOIN library_state l ON l.imdb_id = tg.imdb_id
             LEFT JOIN movies m ON m.imdb_id = tg.imdb_id
             WHERE l.in_arr = 1 OR l.has_file = 1 OR l.jellyfin_id IS NOT NULL",
        )?;
        let rows = tg_stmt.query_map([], decode_transfer_entry)?;
        for row in rows {
            let entry = row?;
            guides.insert(entry.imdb_id.clone(), entry);
        }
    }

    // Load all library movies joined with catalog metadata
    let mut stmt = conn.prepare(
        "SELECT
            l.imdb_id,
            COALESCE(m.tmdb_id, l.tmdb_id),
            COALESCE(m.title, l.imdb_id),
            m.original_title,
            m.year,
            m.runtime_min,
            COALESCE(m.genres_json, '[]'),
            m.poster_path,
            m.overview,
            m.imdb_rating,
            m.imdb_votes,
            m.metacritic,
            m.rt_critic,
            m.composite_score,
            m.original_lang,
            COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
            COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
            l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
            COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
            l.media_source, l.media_url,
            l.quality_profile_id, l.quality_profile_name,
            l.file_edition, l.file_runtime_min AS file_runtime_min, l.relative_path, l.size_on_disk_bytes,
            l.quality_name AS quality_name, COALESCE(l.quality_rank, 0) AS quality_rank,
            l.hdr_format AS hdr_format, l.audio_format AS audio_format,
            l.audio_languages_json AS audio_languages_json,
            l.subtitle_languages_json AS subtitle_languages_json,
            l.date_added AS date_added,
            COALESCE(l.is_available, 1) AS is_available,
            l.release_status AS release_status,
            l.home_release_date AS home_release_date
         FROM library_state l
         LEFT JOIN movies m ON m.imdb_id = l.imdb_id
         WHERE l.in_arr = 1 OR l.has_file = 1 OR l.jellyfin_id IS NOT NULL",
    )?;

    let mut all_records: Vec<CachedBrowseRecord> = Vec::new();
    let mut profile_counts: FxHashMap<String, (String, usize)> = FxHashMap::default();
    let mut genre_set: BTreeSet<String> = BTreeSet::new();
    let mut tag_set: BTreeSet<String> = BTreeSet::new();

    let rows = stmt.query_map([], |r| {
        let imdb_id: String = r.get(0)?;
        let tmdb_id: Option<i64> = r.get(1)?;
        let title: String = r.get(2)?;
        let original_title: Option<String> = r.get(3)?;
        let year: Option<i32> = r.get(4)?;
        let runtime_min: Option<i32> = r.get(5)?;
        let genres_raw: Option<String> = r.get(6)?;
        let poster_path: Option<String> = r.get(7)?;
        let overview: Option<String> = r.get(8)?;
        let imdb_rating: Option<f64> = r.get(9)?;
        let imdb_votes: Option<i64> = r.get(10)?;
        let metacritic: Option<i32> = r.get(11)?;
        let rt_critic: Option<i32> = r.get(12)?;
        let composite_score: Option<f64> = r.get(13)?;
        let original_lang: Option<String> = r.get(14)?;
        let mut library = LibraryInfo::from_row_at(r, 15, jellyfin_public_url)?;
        library.arr_url = build_arr_web_url(
            library.arr_source.as_deref(),
            library.arr_id.as_deref(),
            tmdb_id,
            &imdb_id,
            radarr_url,
            scryer_url,
        );
        Ok((
            imdb_id,
            tmdb_id,
            title,
            original_title,
            year,
            runtime_min,
            genres_raw,
            poster_path,
            overview,
            imdb_rating,
            imdb_votes,
            metacritic,
            rt_critic,
            composite_score,
            original_lang,
            library,
        ))
    })?;

    for row in rows {
        let (
            imdb_id,
            tmdb_id,
            title,
            original_title,
            year,
            runtime_min,
            genres_raw,
            poster_path,
            overview,
            imdb_rating,
            imdb_votes,
            metacritic,
            rt_critic,
            composite_score,
            original_lang,
            library,
        ) = row?;

        let genres: Vec<String> = genres_raw
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        for g in &genres {
            genre_set.insert(g.clone());
        }
        for t in &library.jellyfin_tags {
            let trimmed = t.trim().trim_start_matches('#');
            if !trimmed.is_empty() {
                tag_set.insert(trimmed.to_string());
            }
        }
        if let Some(pid) = library
            .quality_profile_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let pname = library
                .quality_profile_name
                .clone()
                .or_else(|| profile_names.get(pid).cloned())
                .unwrap_or_else(|| format!("Profile #{pid}"));
            let entry = profile_counts
                .entry(pid.to_string())
                .or_insert_with(|| (pname, 0));
            entry.1 += 1;
        }

        let sort_title = natural_sort_title(&title);
        let letter = title_letter_bucket(&sort_title);
        let director = directors.get(&imdb_id).cloned();

        let (transfer, mut audit_flags, recommended_profile_id, recommended_profile_name) =
            if let Some(guide) = guides.get(&imdb_id) {
                let flags = evaluate_transfer_flags(guide, &library, mappings, runtime_min);
                let rec_pid = mappings
                    .profile_for_tier(guide.video_tier)
                    .map(String::from);
                let rec_pname = rec_pid
                    .as_deref()
                    .and_then(|id| profile_names.get(id).cloned());
                (
                    Some(TransferSummary::from(guide)),
                    flags,
                    rec_pid,
                    rec_pname,
                )
            } else {
                (None, Vec::new(), None, None)
            };

        if is_original_audio_missing(original_lang.as_deref(), &library)
            && !audit_flags.contains(&AuditFlagKind::OriginalAudioMissing)
        {
            audit_flags.push(AuditFlagKind::OriginalAudioMissing);
        }
        if crate::engine::transfers::is_below_full_hd(&library)
            && !audit_flags.contains(&AuditFlagKind::BelowHd)
        {
            audit_flags.push(AuditFlagKind::BelowHd);
        }

        let title_lower = title.to_ascii_lowercase();
        let sort_title_lower = sort_title.to_ascii_lowercase();
        let original_title_lower = original_title.map(|ot| ot.to_ascii_lowercase());
        let director_lower = director.as_ref().map(|d| d.name.to_ascii_lowercase());
        let quality_name_lower = library.quality_name.as_deref().map(str::to_ascii_lowercase);
        let file_edition_lower = library.file_edition.as_deref().map(str::to_ascii_lowercase);
        let tags_lower: Vec<String> = library
            .jellyfin_tags
            .iter()
            .map(|t| t.trim().trim_start_matches('#').to_ascii_lowercase())
            .collect();
        let genres_lower: Vec<String> = genres.iter().map(|g| g.to_ascii_lowercase()).collect();

        all_records.push(CachedBrowseRecord {
            item: LibraryBrowseItem {
                imdb_id,
                tmdb_id,
                title,
                sort_title,
                year,
                runtime_min,
                original_lang,
                genres,
                poster_path,
                overview,
                imdb_rating,
                imdb_votes,
                metacritic,
                rt_critic,
                composite_score,
                director,
                library,
                transfer,
                audit_flags,
                recommended_profile_id,
                recommended_profile_name,
            },
            title_lower,
            sort_title_lower,
            original_title_lower,
            director_lower,
            quality_name_lower,
            file_edition_lower,
            tags_lower,
            genres_lower,
            letter_idx: letter_to_idx(&letter),
        });
    }

    for (pid, pname) in profile_names {
        profile_counts
            .entry(pid.clone())
            .or_insert_with(|| (pname.clone(), 0));
    }
    let mut profiles: Vec<ProfileFacet> = profile_counts
        .into_iter()
        .map(|(id, (name, count))| ProfileFacet { id, name, count })
        .collect();
    profiles.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));

    let snapshot = LibraryBrowseSnapshot {
        records: all_records,
        facets: LibraryBrowseFacets {
            profiles,
            genres: genre_set.into_iter().collect(),
            tags: tag_set.into_iter().collect(),
        },
    };
    Ok(db.cache().set_library_snapshot(cache_key, snapshot))
}

pub fn query_library_browse(
    db: &Database,
    params: &LibraryBrowseParams,
    mappings: &TransferProfileMappings,
    profile_names: &HashMap<String, String>,
    jellyfin_public_url: Option<&str>,
    radarr_url: Option<&str>,
    scryer_url: Option<&str>,
) -> anyhow::Result<LibraryBrowseResponse> {
    let snapshot = load_or_build_library_snapshot(
        db,
        mappings,
        profile_names,
        jellyfin_public_url,
        radarr_url,
        scryer_url,
    )?;
    let library_total = snapshot.records.len();
    let facets = snapshot.facets.clone();

    // Normalized filter inputs
    let q_lower = params
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let status = params
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all")
        .map(str::to_ascii_lowercase);
    let watch = params
        .watch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all")
        .map(str::to_ascii_lowercase);
    let resolution = params
        .resolution
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all")
        .map(str::to_ascii_lowercase);
    let quality_source = params
        .quality_source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all")
        .map(str::to_ascii_lowercase);
    let profile_id = params
        .profile_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all");
    let min_size_bytes = params
        .min_size_gb
        .filter(|gb| *gb > 0.0)
        .map(|gb| (gb * 1024.0 * 1024.0 * 1024.0) as i64);
    let audit_flag = params
        .audit_flag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all")
        .map(str::to_ascii_lowercase);
    let genre_lower = params
        .genre
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all")
        .map(str::to_ascii_lowercase);
    let tag_lower = params
        .tag
        .as_deref()
        .map(|s| s.trim().trim_start_matches('#'))
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let letter_filter = params
        .letter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all")
        .map(|s| {
            let up = s.to_ascii_uppercase();
            if up.len() == 1
                && (up == "#" || up.chars().next().is_some_and(|c| c.is_ascii_uppercase()))
            {
                up
            } else {
                String::new()
            }
        })
        .filter(|s| !s.is_empty());

    // Filter everything EXCEPT letter first using zero-allocation pre-lowercased fields.
    // Uses rayon automatically for large libraries (>= 2,500 titles).
    let matches_pred = |rec: &&CachedBrowseRecord| -> bool {
        let it = &rec.item;
        let lib = &it.library;

        if let Some(q) = q_lower.as_deref() {
            let matched = rec.title_lower.contains(q)
                || rec
                    .original_title_lower
                    .as_deref()
                    .is_some_and(|ot| ot.contains(q))
                || it.imdb_id.contains(q)
                || rec.director_lower.as_deref().is_some_and(|d| d.contains(q))
                || rec
                    .quality_name_lower
                    .as_deref()
                    .is_some_and(|qn| qn.contains(q))
                || rec
                    .file_edition_lower
                    .as_deref()
                    .is_some_and(|ed| ed.contains(q))
                || rec.tags_lower.iter().any(|t| t.contains(q));
            if !matched {
                return false;
            }
        }

        if let Some(st) = status.as_deref() {
            let ok = match st {
                "on_disk" => lib.has_file,
                "missing" => {
                    lib.in_arr
                        && lib.monitored
                        && !lib.has_file
                        && !lib.is_downloading
                        && lib.is_available
                }
                "upcoming" => {
                    lib.in_arr && !lib.has_file && !lib.is_downloading && !lib.is_available
                }
                "downloading" => lib.is_downloading,
                "unmonitored" => lib.in_arr && !lib.monitored,
                "below_4k" => lib.has_file && !is_4k_resolution(lib.resolution.as_deref()),
                _ => true,
            };
            if !ok {
                return false;
            }
        }

        if let Some(w) = watch.as_deref() {
            let ok = match w {
                "watched" => lib.watched,
                "unwatched" => !lib.watched,
                "favorites" => lib.jellyfin_favorite,
                _ => true,
            };
            if !ok {
                return false;
            }
        }

        if let Some(res) = resolution.as_deref()
            && !matches_resolution(res, lib)
        {
            return false;
        }

        if let Some(src) = quality_source.as_deref()
            && !matches_quality_source(src, lib)
        {
            return false;
        }

        if params.hdr_only {
            let is_hdr = matches!(
                lib.hdr_format.as_deref(),
                Some("DV" | "HDR10+" | "HDR10" | "HLG")
            );
            if !is_hdr {
                return false;
            }
        }

        if params.atmos_only {
            let is_obj_audio = matches!(lib.audio_format.as_deref(), Some("Atmos" | "DTS:X"));
            if !is_obj_audio {
                return false;
            }
        }

        if params.missing_subtitles && (!lib.has_file || !lib.subtitle_languages.is_empty()) {
            return false;
        }

        if let Some(pid) = profile_id
            && lib.quality_profile_id.as_deref() != Some(pid)
        {
            return false;
        }

        if let Some(min_b) = min_size_bytes
            && lib.size_on_disk_bytes.unwrap_or(0) < min_b
        {
            return false;
        }

        if let Some(af) = audit_flag.as_deref()
            && !matches_audit_flag(af, &it.audit_flags)
        {
            return false;
        }

        if let Some(g) = genre_lower.as_deref() {
            let has_genre = rec.genres_lower.iter().any(|mg| mg == g);
            if params.exclude_genre {
                if has_genre {
                    return false;
                }
            } else if !has_genre {
                return false;
            }
        }

        if let Some(t) = tag_lower.as_deref() {
            let has_tag = rec.tags_lower.iter().any(|lt| lt == t);
            if !has_tag {
                return false;
            }
        }

        if let Some(ymin) = params.year_min
            && it.year.is_none_or(|y| y < ymin)
        {
            return false;
        }
        if let Some(ymax) = params.year_max
            && it.year.is_none_or(|y| y > ymax)
        {
            return false;
        }
        if let Some(smin) = params.min_score
            && it.composite_score.is_none_or(|s| s < smin)
        {
            return false;
        }
        if let Some(smax) = params.max_score
            && it.composite_score.is_none_or(|s| s > smax)
        {
            return false;
        }

        true
    };

    let mut pre_letter: Vec<&CachedBrowseRecord> = if snapshot.records.len() >= 2_500 {
        snapshot.records.par_iter().filter(matches_pred).collect()
    } else {
        snapshot.records.iter().filter(matches_pred).collect()
    };

    let mut letter_buckets = [0usize; 27];
    for rec in &pre_letter {
        letter_buckets[usize::from(rec.letter_idx)] += 1;
    }
    let mut letter_counts = BTreeMap::new();
    for (idx, count) in letter_buckets.into_iter().enumerate() {
        letter_counts.insert(idx_to_letter_key(idx), count);
    }

    if let Some(lf) = letter_filter.as_deref() {
        let want_idx = letter_to_idx(lf);
        pre_letter.retain(|rec| rec.letter_idx == want_idx);
    }

    let filtered_total_bytes: i64 = pre_letter
        .iter()
        .filter_map(|r| r.item.library.size_on_disk_bytes)
        .filter(|&b| b > 0)
        .fold(0i64, i64::saturating_add);

    let sort_key = params
        .sort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("title")
        .to_ascii_lowercase();
    let default_dir = match sort_key.as_str() {
        "title" => "asc",
        _ => "desc",
    };
    let dir_asc = params
        .dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_dir)
        .eq_ignore_ascii_case("asc");

    let cmp_records = |a: &&CachedBrowseRecord, b: &&CachedBrowseRecord| -> Ordering {
        let ai = &a.item;
        let bi = &b.item;
        let primary = match sort_key.as_str() {
            "quality" => {
                // Missing / unranked files ALWAYS sort LAST regardless of asc/desc!
                let a_has = ai.library.has_file && ai.library.quality_rank > 0;
                let b_has = bi.library.has_file && bi.library.quality_rank > 0;
                match (a_has, b_has) {
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    (false, false) => Ordering::Equal,
                    (true, true) => {
                        let cmp = ai.library.quality_rank.cmp(&bi.library.quality_rank);
                        if dir_asc { cmp } else { cmp.reverse() }
                    }
                }
                .then_with(|| {
                    bi.library
                        .size_on_disk_bytes
                        .unwrap_or(0)
                        .cmp(&ai.library.size_on_disk_bytes.unwrap_or(0))
                })
            }
            "composite" => cmp_opt_f64_nulls_last(ai.composite_score, bi.composite_score, dir_asc),
            "imdb" => cmp_opt_f64_nulls_last(ai.imdb_rating, bi.imdb_rating, dir_asc),
            "year" => cmp_opt_ord_nulls_last(ai.year, bi.year, dir_asc),
            "size" => {
                let asz = ai.library.size_on_disk_bytes.filter(|&v| v > 0);
                let bsz = bi.library.size_on_disk_bytes.filter(|&v| v > 0);
                cmp_opt_ord_nulls_last(asz, bsz, dir_asc)
            }
            "runtime" => cmp_opt_ord_nulls_last(ai.runtime_min, bi.runtime_min, dir_asc),
            "added" => cmp_opt_str_nulls_last(
                ai.library.date_added.as_deref(),
                bi.library.date_added.as_deref(),
                dir_asc,
            ),
            _ => {
                let cmp = a.sort_title_lower.cmp(&b.sort_title_lower);
                if dir_asc { cmp } else { cmp.reverse() }
            }
        };

        primary
            .then_with(|| a.sort_title_lower.cmp(&b.sort_title_lower))
            .then_with(|| ai.imdb_id.cmp(&bi.imdb_id))
    };

    let total = pre_letter.len();
    let limit = params.limit.unwrap_or(60).clamp(1, 200);
    let offset = params.offset.unwrap_or(0);
    let items: Vec<LibraryBrowseItem> = if offset >= total {
        Vec::new()
    } else {
        let end = offset.saturating_add(limit).min(total);
        if end < total && total > 256 {
            pre_letter.select_nth_unstable_by(end, cmp_records);
            pre_letter[..end].sort_unstable_by(cmp_records);
        } else if total >= 2_500 {
            pre_letter.par_sort_unstable_by(cmp_records);
        } else {
            pre_letter.sort_unstable_by(cmp_records);
        }
        pre_letter[offset..end]
            .iter()
            .map(|r| r.item.clone())
            .collect()
    };

    Ok(LibraryBrowseResponse {
        total,
        library_total,
        filtered_total_bytes,
        limit,
        offset,
        letter_counts,
        facets,
        items,
    })
}

fn cmp_opt_f64_nulls_last(a: Option<f64>, b: Option<f64>, asc: bool) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => {
            let cmp = x.partial_cmp(&y).unwrap_or(Ordering::Equal);
            if asc { cmp } else { cmp.reverse() }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn cmp_opt_ord_nulls_last<T: Ord>(a: Option<T>, b: Option<T>, asc: bool) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => {
            let cmp = x.cmp(&y);
            if asc { cmp } else { cmp.reverse() }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn cmp_opt_str_nulls_last(a: Option<&str>, b: Option<&str>, asc: bool) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => {
            let cmp = x.cmp(y);
            if asc { cmp } else { cmp.reverse() }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

pub async fn browse_library(
    State(state): State<AppState>,
    Query(params): Query<LibraryBrowseParams>,
) -> Result<Json<LibraryBrowseResponse>, ApiError> {
    validate_opt_finite("min_size_gb", params.min_size_gb)?;
    validate_opt_finite("min_score", params.min_score)?;
    validate_opt_finite("max_score", params.max_score)?;

    let cfg = state.config();
    let mappings = cfg.transfers.profile_mappings.clone();
    let jf_public = cfg.jellyfin.effective_public_url();
    let radarr_url = cfg.radarr.is_configured().then(|| cfg.radarr.url.clone());
    let scryer_url = cfg.scryer.is_configured().then(|| cfg.scryer.url.clone());

    // Resolve Radarr quality profile names via 5-minute TTL cache (zero HTTP per filter click!)
    let profile_names = state.radarr_profile_names().await;

    let db = state.db.clone();
    let resp = tokio::task::spawn_blocking(move || {
        query_library_browse(
            &db,
            &params,
            &mappings,
            &profile_names,
            jf_public.as_deref(),
            radarr_url.as_deref(),
            scryer_url.as_deref(),
        )
    })
    .await
    .map_err(|e| ApiError::internal(anyhow::anyhow!("library browse task failed: {e}")))??;

    Ok(Json(resp))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::{ArrLibraryItem, compute_quality_rank};
    use crate::db::movies::ImdbMovieInput;
    use crate::engine::scoring::ScoringConfig;

    #[test]
    fn natural_sort_strips_leading_articles_case_insensitively() {
        assert_eq!(natural_sort_title("The Godfather"), "Godfather");
        assert_eq!(
            title_letter_bucket(&natural_sort_title("The Godfather")),
            "G"
        );
        assert_eq!(natural_sort_title("A Clockwork Orange"), "Clockwork Orange");
        assert_eq!(
            title_letter_bucket(&natural_sort_title("A Clockwork Orange")),
            "C"
        );
        assert_eq!(
            natural_sort_title("An Anatomy of a Fall"),
            "Anatomy of a Fall"
        );
        assert_eq!(
            title_letter_bucket(&natural_sort_title("2001: A Space Odyssey")),
            "#"
        );
        assert_eq!(
            natural_sort_title("There Will Be Blood"),
            "There Will Be Blood"
        );
    }

    #[test]
    fn library_browse_strict_quality_sort_keeps_missing_last_and_computes_az_counts() {
        let db = Database::open_in_memory().unwrap();
        let cfg = ScoringConfig::default();
        db.bulk_upsert_imdb_movies(
            &[
                ImdbMovieInput {
                    imdb_id: "tt0068646".into(),
                    title: "The Godfather".into(),
                    original_title: None,
                    year: Some(1972),
                    runtime_min: Some(175),
                    genres: vec!["Crime".into(), "Drama".into()],
                    imdb_rating: 9.2,
                    imdb_votes: 2_000_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0062622".into(),
                    title: "2001: A Space Odyssey".into(),
                    original_title: None,
                    year: Some(1968),
                    runtime_min: Some(149),
                    genres: vec!["Sci-Fi".into()],
                    imdb_rating: 8.3,
                    imdb_votes: 700_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0133093".into(),
                    title: "The Matrix".into(),
                    original_title: None,
                    year: Some(1999),
                    runtime_min: Some(136),
                    genres: vec!["Action".into(), "Sci-Fi".into()],
                    imdb_rating: 8.7,
                    imdb_votes: 2_000_000,
                },
            ],
            &cfg,
        )
        .unwrap();

        let gib = 1024 * 1024 * 1024_i64;
        db.sync_arr_library(
            "radarr",
            &[
                ArrLibraryItem {
                    imdb_id: Some("tt0068646".into()),
                    arr_id: "1".into(),
                    monitored: true,
                    has_file: true,
                    resolution: Some("2160p".into()),
                    quality_name: Some("Remux-2160p".into()),
                    quality_rank: compute_quality_rank(Some("Remux-2160p"), Some("2160p")),
                    hdr_format: Some("DV".into()),
                    audio_format: Some("Atmos".into()),
                    size_on_disk_bytes: Some(72 * gib),
                    ..Default::default()
                },
                ArrLibraryItem {
                    imdb_id: Some("tt0062622".into()),
                    arr_id: "2".into(),
                    monitored: true,
                    has_file: true,
                    resolution: Some("480p".into()),
                    quality_name: Some("DVD".into()),
                    quality_rank: compute_quality_rank(Some("DVD"), Some("480p")),
                    size_on_disk_bytes: Some(4 * gib),
                    ..Default::default()
                },
                ArrLibraryItem {
                    imdb_id: Some("tt0133093".into()),
                    arr_id: "3".into(),
                    monitored: true,
                    has_file: false,
                    is_downloading: false,
                    ..Default::default()
                },
            ],
        )
        .unwrap();

        // 1. Lowest quality first -> DVD comes FIRST, Remux-2160p SECOND, missing file LAST!
        let low_first = query_library_browse(
            &db,
            &LibraryBrowseParams {
                sort: Some("quality".into()),
                dir: Some("asc".into()),
                ..Default::default()
            },
            &TransferProfileMappings::default(),
            &HashMap::new(),
            None,
            Some("https://radarr.local"),
            None,
        )
        .unwrap();
        let ids_asc: Vec<&str> = low_first.items.iter().map(|i| i.imdb_id.as_str()).collect();
        assert_eq!(ids_asc, vec!["tt0062622", "tt0068646", "tt0133093"]);
        assert_eq!(
            low_first.items[0].library.arr_url.as_deref(),
            Some("https://radarr.local/movie/tt0062622")
        );

        // 2. Best quality first -> Remux-2160p FIRST, DVD SECOND, missing file STILL LAST!
        let best_first = query_library_browse(
            &db,
            &LibraryBrowseParams {
                sort: Some("quality".into()),
                dir: Some("desc".into()),
                ..Default::default()
            },
            &TransferProfileMappings::default(),
            &HashMap::new(),
            None,
            None,
            None,
        )
        .unwrap();
        let ids_desc: Vec<&str> = best_first
            .items
            .iter()
            .map(|i| i.imdb_id.as_str())
            .collect();
        assert_eq!(ids_desc, vec!["tt0068646", "tt0062622", "tt0133093"]);

        // 3. Letter jump 'G' finds "The Godfather", while letter_counts still reports '#', 'G', 'M'
        let letter_g = query_library_browse(
            &db,
            &LibraryBrowseParams {
                letter: Some("G".into()),
                ..Default::default()
            },
            &TransferProfileMappings::default(),
            &HashMap::new(),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(letter_g.total, 1);
        assert_eq!(letter_g.items[0].title, "The Godfather");
        assert_eq!(letter_g.letter_counts.get("#"), Some(&1));
        assert_eq!(letter_g.letter_counts.get("G"), Some(&1));
        assert_eq!(letter_g.letter_counts.get("M"), Some(&1));

        // 4. Exclude Genre filters out Sci-Fi cleanly
        let no_scifi = query_library_browse(
            &db,
            &LibraryBrowseParams {
                genre: Some("Sci-Fi".into()),
                exclude_genre: true,
                ..Default::default()
            },
            &TransferProfileMappings::default(),
            &HashMap::new(),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(no_scifi.total, 1);
        assert_eq!(no_scifi.items[0].title, "The Godfather");
    }
}
