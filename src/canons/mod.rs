//! Bundled and drop-in festival, award, and film-movement Canon packs with owned/watched completion tracking.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::LazyLock;

use anyhow::Result;
use rusqlite::params_from_iter;
use serde::{Deserialize, Serialize};
use tracing::{error, warn};

use crate::db::Database;
use crate::db::library::normalize_imdb_id;
use crate::db::movies::LibraryInfo;

const BUNDLED_FESTIVALS: &str = include_str!("../../canons/festivals.json");
const BUNDLED_AWARDS: &str = include_str!("../../canons/awards.json");
const BUNDLED_MOVEMENTS: &str = include_str!("../../canons/canons_and_movements.json");

const SQL_BATCH_SIZE: usize = 400;

static BUNDLED_PACKS: LazyLock<Vec<CanonPackDefinition>> = LazyLock::new(|| {
    let mut packs_by_id: HashMap<String, CanonPackDefinition> = HashMap::new();
    let mut order: Vec<String> = Vec::new();

    for (label, raw) in [
        ("festivals.json", BUNDLED_FESTIVALS),
        ("awards.json", BUNDLED_AWARDS),
        ("canons_and_movements.json", BUNDLED_MOVEMENTS),
    ] {
        match serde_json::from_str::<Vec<CanonPackDefinition>>(raw) {
            Ok(list) => {
                for p in list {
                    register_pack(&mut packs_by_id, &mut order, p);
                }
            }
            Err(err) => {
                error!("failed to parse bundled canon pack {label}: {err}");
            }
        }
    }

    order
        .into_iter()
        .filter_map(|id| packs_by_id.remove(&id))
        .collect()
});

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CanonPackDefinition {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub entries: Vec<CanonEntryDef>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CanonEntryDef {
    pub imdb_id: String,
    pub title: String,
    pub year: Option<i32>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CanonPackSummary {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub total_entries: usize,
    pub owned_count: usize,
    pub watched_count: usize,
    pub owned_pct: f64,
    pub watched_pct: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CanonEntryStatus {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub note: Option<String>,
    pub composite_score: Option<f64>,
    pub imdb_rating: Option<f64>,
    pub poster_path: Option<String>,
    pub in_catalog: bool,
    pub library: LibraryInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<crate::db::transfers::TransferSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CanonPackDetail {
    pub summary: CanonPackSummary,
    pub entries: Vec<CanonEntryStatus>,
}

fn register_pack(
    packs_by_id: &mut HashMap<String, CanonPackDefinition>,
    order: &mut Vec<String>,
    mut pack: CanonPackDefinition,
) {
    let mut seen_ids: HashSet<String> = HashSet::with_capacity(pack.entries.len());
    pack.entries.retain_mut(|entry| {
        let norm = normalize_imdb_id(&entry.imdb_id);
        if norm.is_empty() || !seen_ids.insert(norm.clone()) {
            return false;
        }
        entry.imdb_id = norm;
        true
    });

    if !packs_by_id.contains_key(&pack.id) {
        order.push(pack.id.clone());
    }
    packs_by_id.insert(pack.id.clone(), pack);
}

fn pct(part: usize, total: usize) -> f64 {
    if total > 0 {
        ((part as f64 / total as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    }
}

/// Loads all bundled Craft & Festival Canon Packs plus any optional drop-in `.json` packs
/// from `canons_dir` (user packs with the same `id` override bundled packs).
pub fn load_canon_packs(canons_dir: Option<&Path>) -> Vec<CanonPackDefinition> {
    let mut packs_by_id: HashMap<String, CanonPackDefinition> =
        HashMap::with_capacity(BUNDLED_PACKS.len());
    let mut order: Vec<String> = Vec::with_capacity(BUNDLED_PACKS.len());

    for pack in BUNDLED_PACKS.iter() {
        order.push(pack.id.clone());
        packs_by_id.insert(pack.id.clone(), pack.clone());
    }

    if let Some(dir) = canons_dir {
        if !dir.exists() {
            return order
                .into_iter()
                .filter_map(|id| packs_by_id.remove(&id))
                .collect();
        }
        if !dir.is_dir() {
            warn!(
                "configured canons_dir {} is not a directory; ignoring drop-in packs",
                dir.display()
            );
            return order
                .into_iter()
                .filter_map(|id| packs_by_id.remove(&id))
                .collect();
        }

        match fs::read_dir(dir) {
            Ok(entries) => {
                let mut paths: Vec<_> = entries
                    .filter_map(|e| match e {
                        Ok(d) => Some(d.path()),
                        Err(err) => {
                            warn!("error reading entry in canons_dir {}: {err}", dir.display());
                            None
                        }
                    })
                    .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
                    .collect();
                paths.sort();

                for path in paths {
                    match fs::read_to_string(&path) {
                        Ok(raw) => {
                            if let Ok(list) = serde_json::from_str::<Vec<CanonPackDefinition>>(&raw)
                            {
                                for p in list {
                                    register_pack(&mut packs_by_id, &mut order, p);
                                }
                            } else if let Ok(single) =
                                serde_json::from_str::<CanonPackDefinition>(&raw)
                            {
                                register_pack(&mut packs_by_id, &mut order, single);
                            } else {
                                warn!(
                                    "skipping malformed drop-in canon pack {}",
                                    path.display()
                                );
                            }
                        }
                        Err(err) => {
                            warn!(
                                "failed to read drop-in canon pack {}: {err}",
                                path.display()
                            );
                        }
                    }
                }
            }
            Err(err) => {
                warn!("failed to read canons_dir {}: {err}", dir.display());
            }
        }
    }

    order
        .into_iter()
        .filter_map(|id| packs_by_id.remove(&id))
        .collect()
}

fn canons_dir_fingerprint(canons_dir: Option<&Path>) -> u64 {
    let Some(dir) = canons_dir else {
        return 0;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut meta_rows: Vec<(String, u64, u128)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if let Ok(md) = entry.metadata() {
            let mtime = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            meta_rows.push((name, md.len(), mtime));
        }
    }
    if meta_rows.is_empty() {
        return 0;
    }
    meta_rows.sort();
    let mut hasher = DefaultHasher::new();
    meta_rows.hash(&mut hasher);
    hasher.finish()
}

pub fn summarize_canons(
    db: &Database,
    canons_dir: Option<&Path>,
) -> Result<Vec<CanonPackSummary>> {
    let dir_fp = canons_dir_fingerprint(canons_dir);
    if let Some(cached) = db.cache().get_canon_summaries(dir_fp) {
        return Ok((*cached).clone());
    }
    let lib_version = db.cache().library_version();
    let packs = load_canon_packs(canons_dir);
    let unique_ids: Vec<String> = {
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        for pack in &packs {
            for e in &pack.entries {
                if seen.insert(e.imdb_id.clone()) {
                    ids.push(e.imdb_id.clone());
                }
            }
        }
        ids
    };

    let conn = db.conn()?;
    // imdb_id -> (owned, watched)
    let mut state_map: HashMap<String, (bool, bool)> = HashMap::with_capacity(unique_ids.len());

    for chunk in unique_ids.chunks(SQL_BATCH_SIZE) {
        if chunk.is_empty() {
            continue;
        }
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT imdb_id, COALESCE(has_file, 0), COALESCE(watched, 0), jellyfin_id
             FROM library_state
             WHERE imdb_id IN ({placeholders})"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(chunk.iter()), |r| {
            let imdb_id: String = r.get(0)?;
            let has_file = r.get::<_, i64>(1)? != 0;
            let is_watched = r.get::<_, i64>(2)? != 0;
            let jf_id: Option<String> = r.get(3)?;
            Ok((imdb_id, has_file || jf_id.is_some(), is_watched))
        })?;
        for row in rows {
            let (imdb_id, owned, watched) = row?;
            state_map.insert(imdb_id, (owned, watched));
        }
    }

    let mut summaries = Vec::with_capacity(packs.len());
    for pack in packs {
        let total = pack.entries.len();
        let mut owned = 0usize;
        let mut watched = 0usize;

        for e in &pack.entries {
            if let Some(&(is_owned, is_watched)) = state_map.get(&e.imdb_id) {
                if is_owned {
                    owned += 1;
                }
                if is_watched {
                    watched += 1;
                }
            }
        }

        summaries.push(CanonPackSummary {
            id: pack.id,
            name: pack.name,
            category: pack.category,
            description: pack.description,
            total_entries: total,
            owned_count: owned,
            watched_count: watched,
            owned_pct: pct(owned, total),
            watched_pct: pct(watched, total),
        });
    }

    db.cache()
        .set_canon_summaries(lib_version, dir_fp, summaries.clone());
    Ok(summaries)
}

type MovieMetaRow = (
    Option<i64>,
    String,
    Option<i32>,
    Option<f64>,
    Option<f64>,
    Option<String>,
);

pub fn get_canon_detail(
    db: &Database,
    canons_dir: Option<&Path>,
    pack_id: &str,
    jellyfin_public_url: Option<&str>,
) -> Result<Option<CanonPackDetail>> {
    let packs = load_canon_packs(canons_dir);
    let Some(pack) = packs.into_iter().find(|p| p.id == pack_id) else {
        return Ok(None);
    };

    let entry_ids: Vec<String> = pack.entries.iter().map(|e| e.imdb_id.clone()).collect();
    let conn = db.conn()?;

    let mut movie_map: HashMap<String, MovieMetaRow> = HashMap::with_capacity(entry_ids.len());
    let mut lib_map: HashMap<String, LibraryInfo> = HashMap::with_capacity(entry_ids.len());

    for chunk in entry_ids.chunks(SQL_BATCH_SIZE) {
        if chunk.is_empty() {
            continue;
        }
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");

        let movie_sql = format!(
            "SELECT m.imdb_id, m.tmdb_id, m.title, m.year, m.composite_score, m.imdb_rating, m.poster_path
             FROM movies m
             WHERE m.imdb_id IN ({placeholders})"
        );
        let mut movie_stmt = conn.prepare(&movie_sql)?;
        let movie_rows = movie_stmt.query_map(params_from_iter(chunk.iter()), |r| {
            Ok((
                r.get::<_, String>(0)?,
                (
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<i32>>(3)?,
                    r.get::<_, Option<f64>>(4)?,
                    r.get::<_, Option<f64>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ),
            ))
        })?;
        for row in movie_rows {
            let (imdb_id, meta) = row?;
            movie_map.insert(imdb_id, meta);
        }

        let lib_sql = format!(
            "SELECT imdb_id, COALESCE(in_arr, 0), arr_source, arr_id, COALESCE(monitored, 0),
                    COALESCE(has_file, 0), COALESCE(is_downloading, 0), resolution,
                    jellyfin_id, COALESCE(watched, 0), COALESCE(play_count, 0),
                    COALESCE(jellyfin_favorite, 0), COALESCE(jellyfin_tags_json, '[]'),
                    media_source, media_url
             FROM library_state
             WHERE imdb_id IN ({placeholders})"
        );
        let mut lib_stmt = conn.prepare(&lib_sql)?;
        let lib_rows = lib_stmt.query_map(params_from_iter(chunk.iter()), |r| {
            let imdb_id: String = r.get(0)?;
            let lib = LibraryInfo::from_row_at(r, 1, jellyfin_public_url)?;
            Ok((imdb_id, lib))
        })?;
        for row in lib_rows {
            let (imdb_id, lib) = row?;
            lib_map.insert(imdb_id, lib);
        }
    }

    let total = pack.entries.len();
    let mut owned = 0usize;
    let mut watched = 0usize;
    let mut hydrated = Vec::with_capacity(total);

    for e in pack.entries {
        let imdb_id = e.imdb_id;
        let movie_meta = movie_map.remove(&imdb_id);
        let library = lib_map.remove(&imdb_id).unwrap_or_default();

        if library.has_file || library.jellyfin_id.is_some() {
            owned += 1;
        }
        if library.watched {
            watched += 1;
        }

        let (tmdb_id, title, year, composite_score, imdb_rating, poster_path, in_catalog) =
            match movie_meta {
                Some((tid, t, y, cs, ir, pp)) => (
                    tid,
                    t,
                    y.or(e.year),
                    cs.map(|v| (v * 10.0).round() / 10.0),
                    ir,
                    pp,
                    true,
                ),
                None => (None, e.title, e.year, None, None, None, false),
            };

        hydrated.push(CanonEntryStatus {
            imdb_id,
            tmdb_id,
            title,
            year,
            note: e.note,
            composite_score,
            imdb_rating,
            poster_path,
            in_catalog,
            library,
            transfer: None,
        });
    }

    drop(conn);
    if !hydrated.is_empty() {
        let ids: Vec<String> = hydrated.iter().map(|h| h.imdb_id.clone()).collect();
        let mut tmap = db.load_transfer_summaries(&ids)?;
        for h in &mut hydrated {
            h.transfer = tmap.remove(&h.imdb_id);
        }
    }

    Ok(Some(CanonPackDetail {
        summary: CanonPackSummary {
            id: pack.id,
            name: pack.name,
            category: pack.category,
            description: pack.description,
            total_entries: total,
            owned_count: owned,
            watched_count: watched,
            owned_pct: pct(owned, total),
            watched_pct: pct(watched, total),
        },
        entries: hydrated,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::JellyfinMovieState;
    use crate::db::library::parse_valid_imdb_id;

    #[test]
    fn bundled_canon_packs_load_and_compute_owned_and_watched_completion() {
        let db = Database::open_in_memory().unwrap();
        let packs = load_canon_packs(None);
        assert!(
            packs.len() >= 15,
            "expected bundled festival/award/movement packs"
        );

        // Mark Blade Runner 2049 as watched in Jellyfin
        db.sync_jellyfin_library(&[JellyfinMovieState {
            imdb_id: Some("tt1856101".into()),
            tmdb_id: Some(335984),
            jellyfin_id: "jf-br2049".into(),
            watched: true,
            play_count: 1,
            favorite: true,
            tags: vec![],
        }])
        .unwrap();

        let summaries = summarize_canons(&db, None).unwrap();
        let cin_summary = summaries
            .iter()
            .find(|s| s.id == "oscars-cinematography")
            .expect("oscars-cinematography summary must exist");
        assert_eq!(cin_summary.owned_count, 1);
        assert_eq!(cin_summary.watched_count, 1);

        let detail = get_canon_detail(&db, None, "oscars-cinematography", Some("http://jf.local"))
            .unwrap()
            .expect("oscars-cinematography pack must exist");
        assert_eq!(detail.summary.owned_count, 1);
        assert_eq!(detail.summary.watched_count, 1);
        assert!(detail.summary.owned_pct > 0.0);
    }

    #[test]
    fn bundled_canon_packs_integrity_and_cross_pack_consistency() {
        let mut pack_ids = HashSet::new();
        let mut title_year_to_imdb: HashMap<(String, i32), String> = HashMap::new();

        for (label, raw) in [
            ("festivals.json", BUNDLED_FESTIVALS),
            ("awards.json", BUNDLED_AWARDS),
            ("canons_and_movements.json", BUNDLED_MOVEMENTS),
        ] {
            let list: Vec<CanonPackDefinition> = serde_json::from_str(raw)
                .unwrap_or_else(|e| panic!("failed to parse {label}: {e}"));
            for pack in list {
                assert!(
                    !pack.id.trim().is_empty(),
                    "empty pack id in {label}"
                );
                assert!(
                    pack_ids.insert(pack.id.clone()),
                    "duplicate pack id {} across bundled packs",
                    pack.id
                );
                assert!(
                    !pack.entries.is_empty(),
                    "pack {} has no entries",
                    pack.id
                );

                let mut seen_in_pack = HashSet::new();
                for entry in pack.entries {
                    let valid = parse_valid_imdb_id(&entry.imdb_id).unwrap_or_else(|| {
                        panic!(
                            "invalid imdb_id '{}' for '{}' in pack {}",
                            entry.imdb_id, entry.title, pack.id
                        )
                    });
                    assert!(
                        seen_in_pack.insert(valid.clone()),
                        "duplicate imdb_id {} in pack {}",
                        valid,
                        pack.id
                    );
                    if let Some(year) = entry.year {
                        let key = (entry.title.trim().to_ascii_lowercase(), year);
                        if let Some(existing) = title_year_to_imdb.get(&key) {
                            assert_eq!(
                                existing, &valid,
                                "conflicting imdb_id for '{}' ({}): {} vs {}",
                                entry.title, year, existing, valid
                            );
                        } else {
                            title_year_to_imdb.insert(key, valid);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn dropin_canons_dir_supports_override_single_pack_and_ignores_malformed() {
        let unique = format!(
            "cinegraph-canons-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).unwrap();

        // 1. Override an existing bundled pack with a custom entry (including a duplicate ID that should dedup)
        fs::write(
            dir.join("01_override.json"),
            r#"{
                "id": "berlin-golden-bear",
                "name": "Custom Berlin Override",
                "category": "Custom",
                "description": "User override pack",
                "entries": [
                    { "imdb_id": "tt13238346", "title": "Past Lives", "year": 2023 },
                    { "imdb_id": "TT13238346", "title": "Past Lives Duplicate", "year": 2023 }
                ]
            }"#,
        )
        .unwrap();

        // 2. Malformed JSON should warn and not break loading
        fs::write(dir.join("02_broken.json"), "{ not valid json").unwrap();

        let packs = load_canon_packs(Some(&dir));
        let berlin = packs
            .iter()
            .find(|p| p.id == "berlin-golden-bear")
            .expect("berlin pack must exist");
        assert_eq!(berlin.name, "Custom Berlin Override");
        assert_eq!(berlin.entries.len(), 1);
        assert_eq!(berlin.entries[0].imdb_id, "tt13238346");

        let _ = fs::remove_dir_all(&dir);
    }
}
