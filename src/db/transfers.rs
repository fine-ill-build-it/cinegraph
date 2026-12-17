// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use jiff::Timestamp;
use rusqlite::types::Value as SqlValue;
use rusqlite::{OptionalExtension, params, params_from_iter};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::db::Database;
use crate::db::library::parse_valid_imdb_id;
use crate::db::movies::LibraryInfo;

const BUNDLED_TRANSFERS_JSON: &str = include_str!("../../data/transfers.json");
const BATCH_CHUNK_SIZE: usize = 500;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VideoTier {
    #[serde(rename = "4k_reference")]
    FourKReference,
    #[serde(rename = "4k_worth_it")]
    FourKWorthIt,
    #[serde(rename = "upscale_2k_di_great_hdr")]
    Upscale2kDiGreatHdr,
    #[serde(rename = "4k_botched_stay_1080p")]
    FourKBotchedStay1080p,
    #[serde(rename = "no_official_4k_stay_1080p")]
    NoOfficial4kStay1080p,
    #[serde(rename = "1080p_space_saver")]
    Hd1080pSpaceSaver,
    #[serde(rename = "1080p_best_available")]
    Hd1080pBestAvailable,
}

impl VideoTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::FourKReference => "4k_reference",
            Self::FourKWorthIt => "4k_worth_it",
            Self::Upscale2kDiGreatHdr => "upscale_2k_di_great_hdr",
            Self::FourKBotchedStay1080p => "4k_botched_stay_1080p",
            Self::NoOfficial4kStay1080p => "no_official_4k_stay_1080p",
            Self::Hd1080pSpaceSaver => "1080p_space_saver",
            Self::Hd1080pBestAvailable => "1080p_best_available",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "4k_reference" => Some(Self::FourKReference),
            "4k_worth_it" => Some(Self::FourKWorthIt),
            "upscale_2k_di_great_hdr" => Some(Self::Upscale2kDiGreatHdr),
            "4k_botched_stay_1080p" => Some(Self::FourKBotchedStay1080p),
            "no_official_4k_stay_1080p" => Some(Self::NoOfficial4kStay1080p),
            "1080p_space_saver" => Some(Self::Hd1080pSpaceSaver),
            "1080p_best_available" => Some(Self::Hd1080pBestAvailable),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HdrVerdict {
    DvReference,
    Hdr10Reference,
    DimOrFakeHdr,
    SdrPreferred,
    ColorRevisionWarning,
    #[default]
    None,
}

impl HdrVerdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::DvReference => "dv_reference",
            Self::Hdr10Reference => "hdr10_reference",
            Self::DimOrFakeHdr => "dim_or_fake_hdr",
            Self::SdrPreferred => "sdr_preferred",
            Self::ColorRevisionWarning => "color_revision_warning",
            Self::None => "none",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "dv_reference" => Self::DvReference,
            "hdr10_reference" => Self::Hdr10Reference,
            "dim_or_fake_hdr" => Self::DimOrFakeHdr,
            "sdr_preferred" => Self::SdrPreferred,
            "color_revision_warning" => Self::ColorRevisionWarning,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioVerdict {
    AtmosReference,
    DtsxReference,
    #[serde(rename = "lossless_51_reference")]
    Lossless51Reference,
    OriginalMixPreferred,
    FilteredBassWarning,
    #[default]
    None,
}

impl AudioVerdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AtmosReference => "atmos_reference",
            Self::DtsxReference => "dtsx_reference",
            Self::Lossless51Reference => "lossless_51_reference",
            Self::OriginalMixPreferred => "original_mix_preferred",
            Self::FilteredBassWarning => "filtered_bass_warning",
            Self::None => "none",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "atmos_reference" => Self::AtmosReference,
            "dtsx_reference" => Self::DtsxReference,
            "lossless_51_reference" => Self::Lossless51Reference,
            "original_mix_preferred" => Self::OriginalMixPreferred,
            "filtered_bass_warning" => Self::FilteredBassWarning,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AspectRatioVerdict {
    ImaxSwitching,
    OpenMatteAvailable,
    #[default]
    Standard,
}

impl AspectRatioVerdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ImaxSwitching => "imax_switching",
            Self::OpenMatteAvailable => "open_matte_available",
            Self::Standard => "standard",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "imax_switching" => Self::ImaxSwitching,
            "open_matte_available" => Self::OpenMatteAvailable,
            _ => Self::Standard,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThreeDVerdict {
    #[serde(rename = "native_3d_reference")]
    Native3dReference,
    GoodConversion,
    #[serde(rename = "fake_3d_skip")]
    Fake3dSkip,
    #[default]
    None,
}

impl ThreeDVerdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Native3dReference => "native_3d_reference",
            Self::GoodConversion => "good_conversion",
            Self::Fake3dSkip => "fake_3d_skip",
            Self::None => "none",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "native_3d_reference" => Self::Native3dReference,
            "good_conversion" => Self::GoodConversion,
            "fake_3d_skip" => Self::Fake3dSkip,
            _ => Self::None,
        }
    }
}

/// Community-editable transfer & edition guide record (`data/transfers.json` / `transfer_guides`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferGuideEntry {
    pub imdb_id: String,
    pub title: String,
    #[serde(default)]
    pub year: Option<i32>,
    pub video_tier: VideoTier,
    #[serde(default)]
    pub hdr_verdict: HdrVerdict,
    #[serde(default)]
    pub audio_verdict: AudioVerdict,
    #[serde(default)]
    pub recommended_edition: Option<String>,
    #[serde(default)]
    pub avoid_editions: Vec<String>,
    #[serde(default)]
    pub edition_note: Option<String>,
    #[serde(default)]
    pub aspect_ratio_verdict: AspectRatioVerdict,
    #[serde(default)]
    pub aspect_note: Option<String>,
    #[serde(default)]
    pub three_d_verdict: ThreeDVerdict,
    pub transfer_note: String,
    #[serde(default)]
    pub sources: Vec<String>,
}

/// Compact transfer badge summary embedded directly on Discover, Thread, Tonight, Canon, and Following items.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferSummary {
    pub video_tier: VideoTier,
    pub hdr_verdict: HdrVerdict,
    pub audio_verdict: AudioVerdict,
    pub recommended_edition: Option<String>,
    pub avoid_editions: Vec<String>,
    pub aspect_ratio_verdict: AspectRatioVerdict,
    pub three_d_verdict: ThreeDVerdict,
}

impl From<&TransferGuideEntry> for TransferSummary {
    fn from(g: &TransferGuideEntry) -> Self {
        Self {
            video_tier: g.video_tier,
            hdr_verdict: g.hdr_verdict,
            audio_verdict: g.audio_verdict,
            recommended_edition: g.recommended_edition.clone(),
            avoid_editions: g.avoid_editions.clone(),
            aspect_ratio_verdict: g.aspect_ratio_verdict,
            three_d_verdict: g.three_d_verdict,
        }
    }
}

/// Browse item combining a `transfer_guides` entry with local catalog metadata & library state.
#[derive(Debug, Clone, Serialize)]
pub struct TransferBrowseItem {
    #[serde(flatten)]
    pub guide: TransferGuideEntry,
    pub tmdb_id: Option<i64>,
    pub poster_path: Option<String>,
    pub composite_score: Option<f64>,
    pub imdb_rating: Option<f64>,
    pub source_origin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_profile_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_profile_name: Option<String>,
    pub library: LibraryInfo,
}

#[derive(Debug, Default, Clone)]
pub struct TransferBrowseFilter {
    pub video_tier: Option<String>,
    pub hdr_verdict: Option<String>,
    pub audio_verdict: Option<String>,
    pub aspect_ratio_verdict: Option<String>,
    pub three_d_verdict: Option<String>,
    pub has_edition_trap: bool,
    pub in_library: bool,
    pub search: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TransferSyncSummary {
    pub bundled_loaded: usize,
    pub local_override_loaded: usize,
    pub remote_loaded: usize,
    pub total_in_db: usize,
}

pub fn parse_transfer_json(raw: &str) -> Result<Vec<TransferGuideEntry>> {
    let parsed: Vec<TransferGuideEntry> =
        serde_json::from_str(raw).context("failed to parse transfers JSON array")?;
    let mut out = Vec::with_capacity(parsed.len());
    for mut item in parsed {
        let Some(valid_id) = parse_valid_imdb_id(&item.imdb_id) else {
            warn!(imdb_id = %item.imdb_id, "skipping transfer entry with invalid imdb_id");
            continue;
        };
        item.imdb_id = valid_id;
        item.title = item.title.trim().to_string();
        item.transfer_note = item.transfer_note.trim().to_string();
        if item.title.is_empty() || item.transfer_note.is_empty() {
            continue;
        }
        out.push(item);
    }
    Ok(out)
}

impl Database {
    /// Upserts a batch of `TransferGuideEntry` rows into `transfer_guides`.
    pub fn upsert_transfer_guides(
        &self,
        entries: &[TransferGuideEntry],
        source_origin: &str,
    ) -> Result<usize> {
        let mut conn = self.conn()?;
        let now = Timestamp::now().to_string();
        let tx = conn
            .transaction()
            .context("failed to begin transfer_guides upsert tx")?;
        let mut count = 0usize;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO transfer_guides (
                    imdb_id, title, year, video_tier, hdr_verdict, audio_verdict,
                    recommended_edition, avoid_editions_json, edition_note,
                    aspect_ratio_verdict, aspect_note, three_d_verdict,
                    transfer_note, sources_json, source_origin, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                 ON CONFLICT(imdb_id) DO UPDATE SET
                    title = excluded.title,
                    year = COALESCE(excluded.year, transfer_guides.year),
                    video_tier = excluded.video_tier,
                    hdr_verdict = excluded.hdr_verdict,
                    audio_verdict = excluded.audio_verdict,
                    recommended_edition = excluded.recommended_edition,
                    avoid_editions_json = excluded.avoid_editions_json,
                    edition_note = excluded.edition_note,
                    aspect_ratio_verdict = excluded.aspect_ratio_verdict,
                    aspect_note = excluded.aspect_note,
                    three_d_verdict = excluded.three_d_verdict,
                    transfer_note = excluded.transfer_note,
                    sources_json = excluded.sources_json,
                    source_origin = excluded.source_origin,
                    updated_at = excluded.updated_at",
            )?;

            for e in entries {
                let avoid_json =
                    serde_json::to_string(&e.avoid_editions).unwrap_or_else(|_| "[]".to_string());
                let sources_json =
                    serde_json::to_string(&e.sources).unwrap_or_else(|_| "[]".to_string());
                stmt.execute(params![
                    e.imdb_id,
                    e.title,
                    e.year,
                    e.video_tier.as_str(),
                    e.hdr_verdict.as_str(),
                    e.audio_verdict.as_str(),
                    e.recommended_edition,
                    avoid_json,
                    e.edition_note,
                    e.aspect_ratio_verdict.as_str(),
                    e.aspect_note,
                    e.three_d_verdict.as_str(),
                    e.transfer_note,
                    sources_json,
                    source_origin,
                    now,
                ])?;
                count += 1;
            }
        }
        tx.commit().context("failed to commit transfer_guides tx")?;
        drop(conn);
        self.bump_catalog();
        Ok(count)
    }

    /// Loads bundled `data/transfers.json` and merges optional local override (`transfers.local.json`).
    pub fn sync_bundled_transfers(
        &self,
        local_override_path: Option<&Path>,
    ) -> Result<TransferSyncSummary> {
        let bundled = parse_transfer_json(BUNDLED_TRANSFERS_JSON)
            .context("bundled data/transfers.json is invalid")?;
        let bundled_loaded = self.upsert_transfer_guides(&bundled, "bundled")?;

        let mut local_override_loaded = 0usize;
        if let Some(path) = local_override_path
            && path.is_file()
        {
            match fs::read_to_string(path) {
                Ok(raw) => match parse_transfer_json(&raw) {
                    Ok(entries) => {
                        local_override_loaded = self.upsert_transfer_guides(&entries, "local")?;
                    }
                    Err(err) => {
                        warn!(path = %path.display(), error = %err, "ignoring malformed local transfers override");
                    }
                },
                Err(err) => {
                    warn!(path = %path.display(), error = %err, "failed to read local transfers override");
                }
            }
        }

        let total_in_db = self.count_transfer_guides()?;
        Ok(TransferSyncSummary {
            bundled_loaded,
            local_override_loaded,
            remote_loaded: 0,
            total_in_db,
        })
    }

    pub fn count_transfer_guides(&self) -> Result<usize> {
        let conn = self.conn()?;
        let cnt: i64 = conn.query_row("SELECT COUNT(*) FROM transfer_guides", [], |r| r.get(0))?;
        Ok(usize::try_from(cnt.max(0)).unwrap_or(0))
    }

    pub fn get_transfer_guide(&self, imdb_id: &str) -> Result<Option<TransferGuideEntry>> {
        let Some(valid) = parse_valid_imdb_id(imdb_id) else {
            return Ok(None);
        };
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT imdb_id, title, year, video_tier, hdr_verdict, audio_verdict,
                    recommended_edition, avoid_editions_json, edition_note,
                    aspect_ratio_verdict, aspect_note, three_d_verdict,
                    transfer_note, sources_json
             FROM transfer_guides
             WHERE imdb_id = ?1",
        )?;
        stmt.query_row(params![valid], decode_transfer_entry)
            .optional()
            .context("failed to query transfer_guides by imdb_id")
    }

    /// Batch-loads compact `TransferSummary` badges for a list of IMDb IDs in a single chunked SQL query.
    pub fn load_transfer_summaries(
        &self,
        ids: &[String],
    ) -> Result<HashMap<String, TransferSummary>> {
        let mut out = HashMap::new();
        if ids.is_empty() {
            return Ok(out);
        }
        let conn = self.conn()?;
        for chunk in ids.chunks(BATCH_CHUNK_SIZE) {
            let ph = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "SELECT imdb_id, video_tier, hdr_verdict, audio_verdict,
                        recommended_edition, avoid_editions_json,
                        aspect_ratio_verdict, three_d_verdict
                 FROM transfer_guides
                 WHERE imdb_id IN ({ph})"
            );
            let p: Vec<SqlValue> = chunk.iter().cloned().map(SqlValue::Text).collect();
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(p.iter()), |r| {
                let id: String = r.get(0)?;
                let vt_s: String = r.get(1)?;
                let hdr_s: String = r.get(2)?;
                let aud_s: String = r.get(3)?;
                let rec_ed: Option<String> = r.get(4)?;
                let avoid_s: String = r.get(5)?;
                let ar_s: String = r.get(6)?;
                let td_s: String = r.get(7)?;
                let vt = VideoTier::parse(&vt_s).unwrap_or(VideoTier::Hd1080pBestAvailable);
                Ok((
                    id,
                    TransferSummary {
                        video_tier: vt,
                        hdr_verdict: HdrVerdict::parse(&hdr_s),
                        audio_verdict: AudioVerdict::parse(&aud_s),
                        recommended_edition: rec_ed,
                        avoid_editions: serde_json::from_str(&avoid_s).unwrap_or_default(),
                        aspect_ratio_verdict: AspectRatioVerdict::parse(&ar_s),
                        three_d_verdict: ThreeDVerdict::parse(&td_s),
                    },
                ))
            })?;
            for row in rows {
                let (id, summary) = row?;
                out.insert(id, summary);
            }
        }
        Ok(out)
    }

    pub fn browse_transfer_guides(
        &self,
        filter: &TransferBrowseFilter,
        jellyfin_public_url: Option<&str>,
    ) -> Result<Vec<TransferBrowseItem>> {
        let conn = self.conn()?;
        let mut clauses: Vec<String> = Vec::new();
        let mut params_vec: Vec<SqlValue> = Vec::new();

        if let Some(vt) = filter
            .video_tier
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if VideoTier::parse(vt).is_none() {
                bail!("invalid video_tier filter: {vt}");
            }
            clauses.push("tg.video_tier = ?".to_string());
            params_vec.push(SqlValue::Text(vt.to_string()));
        }
        if let Some(hdr) = filter
            .hdr_verdict
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            clauses.push("tg.hdr_verdict = ?".to_string());
            params_vec.push(SqlValue::Text(hdr.to_string()));
        }
        if let Some(aud) = filter
            .audio_verdict
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            clauses.push("tg.audio_verdict = ?".to_string());
            params_vec.push(SqlValue::Text(aud.to_string()));
        }
        if let Some(ar) = filter
            .aspect_ratio_verdict
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            clauses.push("tg.aspect_ratio_verdict = ?".to_string());
            params_vec.push(SqlValue::Text(ar.to_string()));
        }
        if let Some(td) = filter
            .three_d_verdict
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            clauses.push("tg.three_d_verdict = ?".to_string());
            params_vec.push(SqlValue::Text(td.to_string()));
        }
        if filter.has_edition_trap {
            clauses.push(
                "(tg.avoid_editions_json != '[]' OR (tg.recommended_edition IS NOT NULL AND lower(tg.recommended_edition) != 'theatrical'))"
                    .to_string(),
            );
        }
        if filter.in_library {
            clauses.push("(COALESCE(l.in_arr, 0) = 1 OR l.jellyfin_id IS NOT NULL)".to_string());
        }
        if let Some(q) = filter
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let pat = format!("%{}%", q.to_ascii_lowercase());
            clauses.push(
                "(lower(tg.title) LIKE ? OR lower(tg.transfer_note) LIKE ? OR lower(COALESCE(tg.recommended_edition, '')) LIKE ? OR lower(COALESCE(tg.edition_note, '')) LIKE ?)"
                    .to_string(),
            );
            for _ in 0..4 {
                params_vec.push(SqlValue::Text(pat.clone()));
            }
        }

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };

        let sql = format!(
            "SELECT
                tg.imdb_id, COALESCE(m.title, tg.title), COALESCE(m.year, tg.year),
                tg.video_tier, tg.hdr_verdict, tg.audio_verdict,
                tg.recommended_edition, tg.avoid_editions_json, tg.edition_note,
                tg.aspect_ratio_verdict, tg.aspect_note, tg.three_d_verdict,
                tg.transfer_note, tg.sources_json,
                m.tmdb_id, m.poster_path, m.composite_score, m.imdb_rating, tg.source_origin,
                COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
                COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
                l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
                COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
                l.media_source AS media_source, l.media_url AS media_url,
                l.quality_profile_id AS quality_profile_id,
                l.quality_profile_name AS quality_profile_name,
                l.file_edition AS file_edition,
                l.relative_path AS relative_path
             FROM transfer_guides tg
             LEFT JOIN movies m ON m.imdb_id = tg.imdb_id
             LEFT JOIN library_state l ON l.imdb_id = tg.imdb_id
             {where_sql}
             ORDER BY
                CASE tg.video_tier
                    WHEN '4k_botched_stay_1080p' THEN 0
                    WHEN '4k_reference' THEN 1
                    WHEN 'upscale_2k_di_great_hdr' THEN 2
                    WHEN '4k_worth_it' THEN 3
                    ELSE 4
                END ASC,
                COALESCE(m.composite_score, 70.0) DESC,
                tg.title ASC"
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params_vec.iter()), |r| {
            let guide = decode_transfer_entry(r)?;
            let tmdb_id: Option<i64> = r.get(14)?;
            let poster_path: Option<String> = r.get(15)?;
            let composite_score: Option<f64> = r.get(16)?;
            let imdb_rating: Option<f64> = r.get(17)?;
            let source_origin: String = r.get(18)?;
            let library = LibraryInfo::from_row_at(r, 19, jellyfin_public_url)?;
            Ok(TransferBrowseItem {
                guide,
                tmdb_id,
                poster_path,
                composite_score,
                imdb_rating,
                source_origin,
                recommended_profile_id: None,
                recommended_profile_name: None,
                library,
            })
        })?;

        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }
}

pub(crate) fn decode_transfer_entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<TransferGuideEntry> {
    let vt_s: String = r.get(3)?;
    let hdr_s: String = r.get(4)?;
    let aud_s: String = r.get(5)?;
    let avoid_s: String = r.get(7)?;
    let ar_s: String = r.get(9)?;
    let td_s: String = r.get(11)?;
    let sources_s: String = r.get(13)?;

    Ok(TransferGuideEntry {
        imdb_id: r.get(0)?,
        title: r.get(1)?,
        year: r.get(2)?,
        video_tier: VideoTier::parse(&vt_s).unwrap_or(VideoTier::Hd1080pBestAvailable),
        hdr_verdict: HdrVerdict::parse(&hdr_s),
        audio_verdict: AudioVerdict::parse(&aud_s),
        recommended_edition: r.get(6)?,
        avoid_editions: serde_json::from_str(&avoid_s).unwrap_or_default(),
        edition_note: r.get(8)?,
        aspect_ratio_verdict: AspectRatioVerdict::parse(&ar_s),
        aspect_note: r.get(10)?,
        three_d_verdict: ThreeDVerdict::parse(&td_s),
        transfer_note: r.get(12)?,
        sources: serde_json::from_str(&sources_s).unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn bundled_transfers_json_is_valid_unique_and_non_empty() {
        let entries = parse_transfer_json(BUNDLED_TRANSFERS_JSON).unwrap();
        assert!(
            entries.len() >= 100,
            "expected at least 100 verified transfer entries, got {}",
            entries.len()
        );
        let mut seen = HashSet::new();
        for e in &entries {
            assert!(
                parse_valid_imdb_id(&e.imdb_id).is_some(),
                "invalid imdb_id {}",
                e.imdb_id
            );
            assert!(
                seen.insert(e.imdb_id.clone()),
                "duplicate imdb_id {} in data/transfers.json",
                e.imdb_id
            );
            assert!(!e.title.is_empty());
            assert!(!e.transfer_note.is_empty());
        }
        // Must cover all requested hallmark categories
        assert!(
            entries
                .iter()
                .any(|e| e.video_tier == VideoTier::FourKBotchedStay1080p)
        );
        assert!(
            entries
                .iter()
                .any(|e| e.video_tier == VideoTier::FourKReference)
        );
        assert!(
            entries
                .iter()
                .any(|e| e.aspect_ratio_verdict == AspectRatioVerdict::ImaxSwitching)
        );
        assert!(
            entries
                .iter()
                .any(|e| e.three_d_verdict == ThreeDVerdict::Native3dReference)
        );
        assert!(
            entries
                .iter()
                .any(|e| e.three_d_verdict == ThreeDVerdict::Fake3dSkip)
        );
        assert!(entries.iter().any(|e| !e.avoid_editions.is_empty()));
    }
}
