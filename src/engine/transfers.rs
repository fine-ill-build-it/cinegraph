// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Deterministic Transfer & Edition Library Auditor, edition token parser, Disk Hogs estimator, and Sync Drift detector.

use std::collections::HashMap;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::connectors::{build_arr_web_url, normalize_language_list};
use crate::db::Database;
use crate::db::library::LibraryEventRow;
use crate::db::movies::LibraryInfo;
use crate::db::transfers::{
    AspectRatioVerdict, AudioVerdict, HdrVerdict, ThreeDVerdict, TransferGuideEntry,
    TransferSummary, VideoTier, decode_transfer_entry,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TransferProfileMappings {
    /// Quality profile ID to use for `4k_botched_stay_1080p` films (e.g., HD-1080p)
    pub botched_4k_profile_id: Option<String>,
    /// Quality profile ID to use for `no_official_4k_stay_1080p` films (Fake-4K Shield -> 1080p REMUX)
    pub no_official_4k_profile_id: Option<String>,
    /// Quality profile ID to use for `1080p_space_saver` films (Storage Optimizer -> 1080p)
    pub space_saver_1080p_profile_id: Option<String>,
    /// Quality profile ID to use for `4k_reference` films (e.g., Ultra-HD / Remux-2160p)
    pub reference_4k_profile_id: Option<String>,
    /// Quality profile ID to use for `4k_worth_it` films
    pub worth_it_4k_profile_id: Option<String>,
    /// Quality profile ID to use for `upscale_2k_di_great_hdr` films
    pub upscale_hdr_profile_id: Option<String>,
    /// Quality profile ID to use for `1080p_best_available` films
    pub hd_1080p_profile_id: Option<String>,
}

impl TransferProfileMappings {
    fn non_empty(opt: Option<&str>) -> Option<&str> {
        opt.map(str::trim).filter(|s| !s.is_empty())
    }

    /// Returns the preferred 1080p downgrade profile (used by Fake-4K Shield, Space-Saver, and Disk Hogs).
    pub fn preferred_1080p_profile_id(&self) -> Option<&str> {
        Self::non_empty(self.space_saver_1080p_profile_id.as_deref())
            .or_else(|| Self::non_empty(self.hd_1080p_profile_id.as_deref()))
            .or_else(|| Self::non_empty(self.no_official_4k_profile_id.as_deref()))
            .or_else(|| Self::non_empty(self.botched_4k_profile_id.as_deref()))
    }

    /// Returns the mapped Quality Profile ID for a given `VideoTier`, if configured by the user.
    /// Cross-falls back within the same resolution family (1080p shields and 4K tiers) so mapping
    /// even a single 1080p or 4K tier protects new grabs across closely related tiers automatically.
    pub fn profile_for_tier(&self, tier: VideoTier) -> Option<&str> {
        match tier {
            VideoTier::FourKBotchedStay1080p => {
                Self::non_empty(self.botched_4k_profile_id.as_deref())
                    .or_else(|| Self::non_empty(self.hd_1080p_profile_id.as_deref()))
                    .or_else(|| Self::non_empty(self.no_official_4k_profile_id.as_deref()))
            }
            VideoTier::NoOfficial4kStay1080p => {
                Self::non_empty(self.no_official_4k_profile_id.as_deref())
                    .or_else(|| Self::non_empty(self.hd_1080p_profile_id.as_deref()))
                    .or_else(|| Self::non_empty(self.botched_4k_profile_id.as_deref()))
            }
            VideoTier::Hd1080pBestAvailable => Self::non_empty(self.hd_1080p_profile_id.as_deref()),
            VideoTier::Hd1080pSpaceSaver => {
                Self::non_empty(self.space_saver_1080p_profile_id.as_deref())
                    .or_else(|| Self::non_empty(self.hd_1080p_profile_id.as_deref()))
            }
            VideoTier::FourKReference => Self::non_empty(self.reference_4k_profile_id.as_deref())
                .or_else(|| Self::non_empty(self.worth_it_4k_profile_id.as_deref())),
            VideoTier::FourKWorthIt => Self::non_empty(self.worth_it_4k_profile_id.as_deref())
                .or_else(|| Self::non_empty(self.reference_4k_profile_id.as_deref())),
            VideoTier::Upscale2kDiGreatHdr => {
                Self::non_empty(self.upscale_hdr_profile_id.as_deref())
                    .or_else(|| Self::non_empty(self.worth_it_4k_profile_id.as_deref()))
                    .or_else(|| Self::non_empty(self.reference_4k_profile_id.as_deref()))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditionKind {
    DirectorsCut,
    Extended,
    FinalCut,
    SpecialEdition,
    UltimateCut,
    AssemblyCut,
    UntitledCut,
    WholeBloodyAffair,
    Uncut,
    Redux,
    Theatrical,
    LoveConquersAll,
    Remake20,
    RRated,
    Anniversary20th,
    Censored,
    AlternateEnding,
}

impl EditionKind {
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::DirectorsCut => "Director's Cut",
            Self::Extended => "Extended",
            Self::FinalCut => "Final Cut",
            Self::SpecialEdition => "Special Edition",
            Self::UltimateCut => "Ultimate Cut",
            Self::AssemblyCut => "Assembly Cut",
            Self::UntitledCut => "Untitled Cut",
            Self::WholeBloodyAffair => "Whole Bloody Affair",
            Self::Uncut => "Uncut / Unrated",
            Self::Redux => "Redux",
            Self::Theatrical => "Theatrical",
            Self::LoveConquersAll => "Love Conquers All",
            Self::Remake20 => "2.0 Edition",
            Self::RRated => "R-Rated Cut",
            Self::Anniversary20th => "20th Anniversary",
            Self::Censored => "Censored",
            Self::AlternateEnding => "Alternate Ending",
        }
    }
}

fn normalize_text_tokens(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push(' ');
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if ch == '\'' || ch == '\u{2019}' {
            // Drop apostrophes so "director's" -> "directors"
        } else {
            out.push(' ');
        }
    }
    out.push(' ');
    // Collapse multiple spaces cleanly
    let mut collapsed = String::with_capacity(out.len());
    let mut prev_space = false;
    for ch in out.chars() {
        if ch == ' ' {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else {
            collapsed.push(ch);
            prev_space = false;
        }
    }
    collapsed
}

/// Maps a canonical guide edition string (e.g. `"Director's Cut"`, `"Theatrical"`, `"Extended"`)
/// into its normalized `EditionKind`.
pub fn normalize_edition_label(label: &str) -> Option<EditionKind> {
    let norm = normalize_text_tokens(label);
    if norm.contains(" whole bloody affair ") {
        return Some(EditionKind::WholeBloodyAffair);
    }
    if norm.contains(" love conquers all ") {
        return Some(EditionKind::LoveConquersAll);
    }
    if norm.contains(" assembly cut ") {
        return Some(EditionKind::AssemblyCut);
    }
    if norm.contains(" final cut ") {
        return Some(EditionKind::FinalCut);
    }
    if norm.contains(" ultimate cut ") || norm.contains(" ultimate edition ") {
        return Some(EditionKind::UltimateCut);
    }
    if norm.contains(" untitled ") || norm.contains(" bootleg ") {
        return Some(EditionKind::UntitledCut);
    }
    if norm.contains(" directors cut ")
        || norm.contains(" director cut ")
        || norm.contains(" directors edition ")
        || norm.contains(" directors definitive ")
        || norm == " dc "
    {
        return Some(EditionKind::DirectorsCut);
    }
    if norm.contains(" redux ") {
        return Some(EditionKind::Redux);
    }
    if norm.contains(" extended ") || norm.contains(" roadshow ") {
        return Some(EditionKind::Extended);
    }
    if norm.contains(" special edition ") || norm.contains(" diamond luxe ") {
        return Some(EditionKind::SpecialEdition);
    }
    if norm.contains(" uncut ") || norm.contains(" unrated ") {
        return Some(EditionKind::Uncut);
    }
    if norm.contains(" theatrical ") {
        return Some(EditionKind::Theatrical);
    }
    if norm.contains(" 2 0 ") {
        return Some(EditionKind::Remake20);
    }
    if norm.contains(" r rated ") {
        return Some(EditionKind::RRated);
    }
    if norm.contains(" 20th anniversary ") {
        return Some(EditionKind::Anniversary20th);
    }
    if norm.contains(" censored ") {
        return Some(EditionKind::Censored);
    }
    if norm.contains(" alternate ending ") {
        return Some(EditionKind::AlternateEnding);
    }
    None
}

/// Deterministically parses cut/edition tokens from Radarr/Scryer `file_edition` metadata and filename.
pub fn parse_edition_tokens(
    file_edition: Option<&str>,
    relative_path: Option<&str>,
) -> Vec<EditionKind> {
    let mut found: Vec<EditionKind> = Vec::new();
    let mut push_unique = |k: EditionKind| {
        if !found.contains(&k) {
            found.push(k);
        }
    };

    let scan = |text: &str, is_explicit_edition_field: bool, push: &mut dyn FnMut(EditionKind)| {
        let norm = normalize_text_tokens(text);
        let raw_lower = text.to_ascii_lowercase();

        if norm.contains(" whole bloody affair ") {
            push(EditionKind::WholeBloodyAffair);
        }
        if norm.contains(" love conquers all ") {
            push(EditionKind::LoveConquersAll);
        }
        if norm.contains(" assembly cut ") || norm.contains(" assembly ") {
            push(EditionKind::AssemblyCut);
        }
        if norm.contains(" final cut ") {
            push(EditionKind::FinalCut);
        }
        if norm.contains(" ultimate cut ") || norm.contains(" ultimate edition ") {
            push(EditionKind::UltimateCut);
        }
        if norm.contains(" untitled cut ")
            || norm.contains(" bootleg cut ")
            || (is_explicit_edition_field && norm.contains(" untitled "))
        {
            push(EditionKind::UntitledCut);
        }
        if norm.contains(" directors cut ")
            || norm.contains(" director cut ")
            || norm.contains(" dir cut ")
            || norm.contains(" directors edition ")
            || norm.contains(" directors definitive ")
            || raw_lower.contains("edition-dc")
            || raw_lower.contains("{dc}")
            || (is_explicit_edition_field && norm.contains(" dc "))
        {
            push(EditionKind::DirectorsCut);
        }
        if norm.contains(" redux ") {
            push(EditionKind::Redux);
        }
        if norm.contains(" extended ")
            || norm.contains(" ext cut ")
            || norm.contains(" ext edition ")
            || norm.contains(" ext ")
            || norm.contains(" ee ")
            || raw_lower.contains("edition-ee")
            || raw_lower.contains("{ee}")
            || norm.contains(" roadshow ")
        {
            push(EditionKind::Extended);
        }
        if norm.contains(" special edition ")
            || norm.contains(" diamond luxe ")
            || raw_lower.contains("edition-se")
            || (is_explicit_edition_field && norm.contains(" se "))
        {
            push(EditionKind::SpecialEdition);
        }
        if norm.contains(" uncut ") || norm.contains(" unrated ") {
            push(EditionKind::Uncut);
        }
        if norm.contains(" theatrical ") {
            push(EditionKind::Theatrical);
        }
        if norm.contains(" 20th anniversary ") {
            push(EditionKind::Anniversary20th);
        }
        if norm.contains(" r rated ") {
            push(EditionKind::RRated);
        }
    };

    if let Some(ed) = file_edition.map(str::trim).filter(|s| !s.is_empty()) {
        scan(ed, true, &mut push_unique);
    }
    if let Some(path) = relative_path.map(str::trim).filter(|s| !s.is_empty()) {
        scan(path, false, &mut push_unique);
    }

    found
}

/// Checks whether a movie's resolution string indicates 4K / 2160p.
pub fn is_4k_resolution(resolution: Option<&str>) -> bool {
    let Some(res) = resolution else {
        return false;
    };
    let lower = res.to_ascii_lowercase();
    lower.contains("2160") || lower.contains("4k") || lower.contains("uhd")
}

/// Checks whether a quality profile name or ID indicates a 4K / UHD target.
pub fn is_4k_profile(
    profile_id: Option<&str>,
    profile_name: Option<&str>,
    mappings: &TransferProfileMappings,
) -> bool {
    if let Some(pid) = profile_id.map(str::trim).filter(|s| !s.is_empty()) {
        if mappings.botched_4k_profile_id.as_deref().map(str::trim) == Some(pid)
            || mappings.no_official_4k_profile_id.as_deref().map(str::trim) == Some(pid)
            || mappings
                .space_saver_1080p_profile_id
                .as_deref()
                .map(str::trim)
                == Some(pid)
            || mappings.hd_1080p_profile_id.as_deref().map(str::trim) == Some(pid)
        {
            return false;
        }
        if mappings.reference_4k_profile_id.as_deref().map(str::trim) == Some(pid)
            || mappings.worth_it_4k_profile_id.as_deref().map(str::trim) == Some(pid)
            || mappings.upscale_hdr_profile_id.as_deref().map(str::trim) == Some(pid)
        {
            return true;
        }
    }
    if let Some(name) = profile_name {
        let lower = name.to_ascii_lowercase();
        if lower.contains("2160") || lower.contains("4k") || lower.contains("uhd") {
            return true;
        }
    }
    false
}

/// Returns `true` for cuts that are substantially longer than a theatrical release
/// (used to verify untagged files via `file_runtime_min` vs catalog `runtime_min`).
fn is_longer_cut(kind: EditionKind) -> bool {
    matches!(
        kind,
        EditionKind::Extended
            | EditionKind::DirectorsCut
            | EditionKind::SpecialEdition
            | EditionKind::UltimateCut
            | EditionKind::AssemblyCut
            | EditionKind::UntitledCut
            | EditionKind::WholeBloodyAffair
            | EditionKind::Uncut
            | EditionKind::Redux
    )
}

/// Extracts ALL distinct `EditionKind` tokens present in a compound edition label
/// (e.g. `"Extended Director's Cut"` -> `[Extended, DirectorsCut]`, `"Uncut / Director's Cut"` -> `[Uncut, DirectorsCut]`).
pub fn parse_recommended_edition_kinds(label: &str) -> Vec<EditionKind> {
    let mut kinds = parse_edition_tokens(Some(label), None);
    if kinds.is_empty()
        && let Some(single) = normalize_edition_label(label)
    {
        kinds.push(single);
    }
    kinds
}

/// Runtime-aware edition mismatch check: compares Radarr `file_runtime_min` against IMDb/TMDB
/// theatrical `catalog_runtime_min` when a file lacks explicit edition tags.
pub fn detect_edition_mismatch_with_runtime(
    guide: &TransferGuideEntry,
    file_edition: Option<&str>,
    relative_path: Option<&str>,
    file_runtime_min: Option<i32>,
    catalog_runtime_min: Option<i32>,
) -> Option<String> {
    let detected = parse_edition_tokens(file_edition, relative_path);
    detect_edition_mismatch_for_detected(guide, &detected, file_runtime_min, catalog_runtime_min)
}

/// Internal helper taking pre-parsed `detected` edition kinds to avoid parsing twice per row.
pub(crate) fn detect_edition_mismatch_for_detected(
    guide: &TransferGuideEntry,
    detected: &[EditionKind],
    file_runtime_min: Option<i32>,
    catalog_runtime_min: Option<i32>,
) -> Option<String> {
    let rec_kinds: Vec<EditionKind> = guide
        .recommended_edition
        .as_deref()
        .map(parse_recommended_edition_kinds)
        .unwrap_or_default();
    let rec_kind = rec_kinds.first().copied();
    let avoid_kinds: Vec<(String, EditionKind)> = guide
        .avoid_editions
        .iter()
        .filter_map(|raw| normalize_edition_label(raw).map(|k| (raw.clone(), k)))
        .collect();

    // 1. Explicit match against an avoided cut
    for (raw_avoid, avoid_k) in &avoid_kinds {
        if detected.contains(avoid_k) {
            let rec_str = guide
                .recommended_edition
                .as_deref()
                .unwrap_or("recommended edition");
            return Some(format!(
                "File appears to be {raw_avoid}; guide recommends {rec_str}"
            ));
        }
    }

    let runtime_delta_min = match (file_runtime_min, catalog_runtime_min) {
        (Some(f), Some(c)) if f > 0 && c > 0 => Some(f - c),
        _ => None,
    };

    // 2. Mandatory non-Theatrical edition (where Theatrical is explicitly in avoid_editions)
    let theatrical_avoided = avoid_kinds
        .iter()
        .any(|(_, k)| *k == EditionKind::Theatrical);
    let matches_any_rec = rec_kinds.iter().any(|rk| detected.contains(rk));
    if theatrical_avoided
        && let Some(rec_k) = rec_kind
        && rec_k != EditionKind::Theatrical
        && !matches_any_rec
    {
        // If file is untagged yet its actual runtime is >= 12 min longer than the catalog theatrical
        // runtime (e.g. LOTR Extended 263m vs 201m theatrical), do NOT falsely flag a mismatch!
        if rec_kinds.iter().any(|rk| is_longer_cut(*rk))
            && runtime_delta_min.is_some_and(|d| d >= 12)
        {
            return None;
        }
        let rec_str = guide
            .recommended_edition
            .as_deref()
            .unwrap_or(rec_k.display_name());
        if let (Some(f), Some(c)) = (file_runtime_min, catalog_runtime_min)
            && f > 0
            && c > 0
        {
            return Some(format!(
                "No '{rec_str}' tag detected and file runtime ({f}m) matches Theatrical ({c}m) — guide recommends {rec_str}"
            ));
        }
        return Some(format!(
            "No '{rec_str}' edition tag detected on file (avoid Theatrical cut)"
        ));
    }

    // 3. Recommended Theatrical cut where a longer cut is avoided (e.g. Donnie Darko, Cinema Paradiso):
    //    catch untagged longer cuts by actual file runtime (+12m over catalog theatrical runtime).
    if rec_kind == Some(EditionKind::Theatrical)
        && detected.is_empty()
        && let Some((raw_avoid, _)) = avoid_kinds.iter().find(|(_, k)| is_longer_cut(*k))
        && let Some(delta) = runtime_delta_min
        && delta >= 12
    {
        let f = file_runtime_min.unwrap_or(0);
        let c = catalog_runtime_min.unwrap_or(0);
        return Some(format!(
            "File runtime ({f}m) is +{delta}m longer than Theatrical ({c}m) — likely avoided {raw_avoid}"
        ));
    }

    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditFlagKind {
    #[serde(rename = "botched_4k")]
    Botched4k,
    #[serde(rename = "no_official_4k")]
    NoOfficial4k,
    SpaceSaver,
    WrongProfile,
    EditionMismatch,
    UpgradeWorthy,
    BelowHd,
    OriginalAudioMissing,
    AudioOrHdrNote,
}

/// Returns `true` when an owned file on disk is below Full HD (`< 1080p`, e.g., `720p`, `576p`,
/// `480p`, `DVD`, `SD`, `CAM`, `TS`, or `quality_rank` in `1..40`).
pub fn is_below_full_hd(library: &LibraryInfo) -> bool {
    if !library.has_file {
        return false;
    }
    let res = library
        .resolution
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let qual = library
        .quality_name
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    if res.contains("2160")
        || res.contains("4k")
        || res.contains("uhd")
        || res.contains("1080")
        || qual.contains("2160")
        || qual.contains("4k")
        || qual.contains("uhd")
        || qual.contains("1080")
    {
        return false;
    }
    if library.quality_rank > 0 && library.quality_rank < 40 {
        return true;
    }
    let combined = format!("{res} {qual}");
    combined.contains("720")
        || combined.contains("576")
        || combined.contains("480")
        || combined.contains("dvd")
        || combined.contains("sdtv")
        || combined.contains("sd ")
        || res == "sd"
        || qual == "sd"
        || combined.contains("cam")
        || combined.contains("telesync")
        || combined.contains("telecine")
        || combined.contains("vhs")
        || combined.contains("divx")
        || combined.contains("xvid")
}

/// Returns `true` when an owned non-English film has detected audio tracks from Radarr/Scryer
/// `mediaInfo`, yet its original language (`movies.original_lang`) is absent (e.g. English-only dub).
pub fn is_original_audio_missing(original_lang: Option<&str>, library: &LibraryInfo) -> bool {
    if !library.has_file || library.audio_languages.is_empty() {
        return false;
    }
    let Some(raw_orig) = original_lang.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let normalized = normalize_language_list(Some(raw_orig));
    let Some(orig_code) = normalized.first() else {
        return false;
    };
    if orig_code == "en" {
        return false;
    }
    !library
        .audio_languages
        .iter()
        .any(|lang| lang.eq_ignore_ascii_case(orig_code))
}

/// Evaluates all actionable transfer/edition audit flags for a single library movie.
pub fn evaluate_transfer_flags(
    guide: &TransferGuideEntry,
    library: &LibraryInfo,
    mappings: &TransferProfileMappings,
    catalog_runtime_min: Option<i32>,
) -> Vec<AuditFlagKind> {
    let mut flags = Vec::new();
    let has_4k_file = is_4k_resolution(library.resolution.as_deref());
    let has_4k_prof = is_4k_profile(
        library.quality_profile_id.as_deref(),
        library.quality_profile_name.as_deref(),
        mappings,
    );
    let rec_profile_id = mappings.profile_for_tier(guide.video_tier);
    let profile_mismatch = rec_profile_id.is_some()
        && library.in_arr
        && library.quality_profile_id.as_deref() != rec_profile_id;

    match guide.video_tier {
        VideoTier::FourKBotchedStay1080p if has_4k_file || has_4k_prof || profile_mismatch => {
            if library.has_file && !has_4k_file {
                flags.push(AuditFlagKind::WrongProfile);
            } else {
                flags.push(AuditFlagKind::Botched4k);
            }
        }
        VideoTier::NoOfficial4kStay1080p if has_4k_file || has_4k_prof || profile_mismatch => {
            if library.has_file && !has_4k_file {
                flags.push(AuditFlagKind::WrongProfile);
            } else {
                flags.push(AuditFlagKind::NoOfficial4k);
            }
        }
        VideoTier::Hd1080pSpaceSaver if has_4k_file || has_4k_prof || profile_mismatch => {
            if library.has_file && !has_4k_file {
                flags.push(AuditFlagKind::WrongProfile);
            } else {
                flags.push(AuditFlagKind::SpaceSaver);
            }
        }
        _ => {}
    }

    if library.has_file
        && detect_edition_mismatch_with_runtime(
            guide,
            library.file_edition.as_deref(),
            library.relative_path.as_deref(),
            library.file_runtime_min,
            catalog_runtime_min,
        )
        .is_some()
    {
        flags.push(AuditFlagKind::EditionMismatch);
    }

    let is_reference_4k_worthy = !matches!(
        guide.video_tier,
        VideoTier::FourKBotchedStay1080p
            | VideoTier::NoOfficial4kStay1080p
            | VideoTier::Hd1080pSpaceSaver
            | VideoTier::Hd1080pBestAvailable
    ) && (guide.video_tier == VideoTier::FourKReference
        || guide.hdr_verdict == HdrVerdict::DvReference
        || guide.audio_verdict == AudioVerdict::AtmosReference
        || guide.aspect_ratio_verdict == AspectRatioVerdict::ImaxSwitching);

    let sdr_on_dv_or_hdr = library.has_file
        && matches!(
            guide.hdr_verdict,
            HdrVerdict::DvReference | HdrVerdict::Hdr10Reference
        )
        && library.hdr_format.as_deref() == Some("SDR");
    let missing_atmos_on_ref = library.has_file
        && guide.audio_verdict == AudioVerdict::AtmosReference
        && matches!(
            library.audio_format.as_deref(),
            Some("AAC" | "AC3" | "EAC3" | "DTS")
        );

    if library.has_file && (!has_4k_file || sdr_on_dv_or_hdr) && is_reference_4k_worthy {
        flags.push(AuditFlagKind::UpgradeWorthy);
    } else if missing_atmos_on_ref && is_reference_4k_worthy {
        flags.push(AuditFlagKind::AudioOrHdrNote);
    }

    let has_tech_note = matches!(
        guide.audio_verdict,
        AudioVerdict::OriginalMixPreferred | AudioVerdict::FilteredBassWarning
    ) || matches!(
        guide.hdr_verdict,
        HdrVerdict::DimOrFakeHdr | HdrVerdict::ColorRevisionWarning
    ) || guide.aspect_ratio_verdict == AspectRatioVerdict::ImaxSwitching
        || guide.three_d_verdict == ThreeDVerdict::Native3dReference;

    if has_tech_note && !flags.contains(&AuditFlagKind::AudioOrHdrNote) {
        flags.push(AuditFlagKind::AudioOrHdrNote);
    }

    if is_below_full_hd(library) && !flags.contains(&AuditFlagKind::BelowHd) {
        flags.push(AuditFlagKind::BelowHd);
    }

    flags
}

/// Estimates bytes reclaimable by replacing an owned 4K/2160p file with a clean 1080p Blu-ray.
/// Uses a conservative target of `min(35% of current size, 16 GiB)` so 60 GB 4K remuxes estimate
/// ~44 GB saved and 20 GB 4K WEB-DLs estimate ~13 GB saved. Returns `0` when size is unknown or non-4K.
pub fn estimate_1080p_savings_bytes(size_on_disk_bytes: Option<i64>, is_4k_file: bool) -> i64 {
    const MAX_1080P_TARGET_BYTES: i64 = 16 * 1024 * 1024 * 1024;
    if !is_4k_file {
        return 0;
    }
    let Some(size) = size_on_disk_bytes.filter(|&b| b > 0) else {
        return 0;
    };
    let target = ((size as f64) * 0.35).round() as i64;
    let capped_target = target.min(MAX_1080P_TARGET_BYTES);
    (size - capped_target).max(0)
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditItem {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    pub composite_score: Option<f64>,
    pub flags: Vec<AuditFlagKind>,
    pub reasons: Vec<String>,
    pub detected_editions: Vec<String>,
    pub size_on_disk_bytes: Option<i64>,
    pub estimated_savings_bytes: i64,
    pub recommended_profile_id: Option<String>,
    pub recommended_profile_name: Option<String>,
    pub can_switch_profile: bool,
    pub guide: TransferGuideEntry,
    pub library: LibraryInfo,
}

#[derive(Debug, Clone, Serialize)]
pub struct QualityProfileOption {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upgrade_allowed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allows_2160p: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allows_1080p: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allows_remux: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_auto_downgrade_from_4k: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_auto_downgrade_from_remux: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiskHogItem {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    pub composite_score: Option<f64>,
    pub size_on_disk_bytes: i64,
    pub estimated_savings_bytes: i64,
    pub is_4k_file: bool,
    pub downgrade_reason: Option<String>,
    /// One of: `"keep_4k_encode"` (4K keeper Remux -> standard 4K), `"downgrade_1080p"`, or `"keep_4k"`.
    pub recommended_action: String,
    pub recommended_profile_id: Option<String>,
    pub recommended_profile_name: Option<String>,
    pub recommended_1080p_profile_id: Option<String>,
    pub recommended_1080p_profile_name: Option<String>,
    pub can_downgrade_profile: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<TransferSummary>,
    pub library: LibraryInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncDriftKind {
    ArrMissingInJellyfin,
    JellyfinUntrackedInArr,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncDriftItem {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    pub drift_kind: SyncDriftKind,
    pub library: LibraryInfo,
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryTransferAudit {
    pub total_owned_movies: usize,
    pub total_disk_bytes: i64,
    pub truly_missing_count: usize,
    pub unreleased_monitored_count: usize,
    pub library_movies_audited: usize,
    pub botched_4k_count: usize,
    pub no_official_4k_count: usize,
    pub space_saver_count: usize,
    pub wrong_profile_count: usize,
    pub edition_mismatch_count: usize,
    pub upgrade_worthy_count: usize,
    pub below_hd_count: usize,
    pub original_audio_missing_count: usize,
    pub audio_or_hdr_note_count: usize,
    pub sync_drift_arr_missing_jf_count: usize,
    pub sync_drift_jf_untracked_arr_count: usize,
    pub estimated_savings_bytes: i64,
    pub available_profiles: Vec<QualityProfileOption>,
    pub items: Vec<AuditItem>,
    pub disk_hogs: Vec<DiskHogItem>,
    pub sync_drift_items: Vec<SyncDriftItem>,
    pub recent_events: Vec<LibraryEventRow>,
}

/// Deterministically audits every owned/monitored library movie against `transfer_guides`,
/// foreign original-audio tracks, *arr <-> Jellyfin sync drift, and recent silent-upgrade events.
pub fn audit_library_transfers(
    db: &Database,
    mappings: &TransferProfileMappings,
    profile_names: &HashMap<String, String>,
    jellyfin_public_url: Option<&str>,
    radarr_url: Option<&str>,
    scryer_url: Option<&str>,
) -> Result<LibraryTransferAudit> {
    let conn = db.conn()?;
    let mut stmt = conn.prepare(
        "SELECT
            tg.imdb_id, COALESCE(m.title, tg.title), COALESCE(m.year, tg.year),
            tg.video_tier, tg.hdr_verdict, tg.audio_verdict,
            tg.recommended_edition, tg.avoid_editions_json, tg.edition_note,
            tg.aspect_ratio_verdict, tg.aspect_note, tg.three_d_verdict,
            tg.transfer_note, tg.sources_json,
            m.tmdb_id, m.poster_path, m.composite_score, m.original_lang,
            COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
            COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
            l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
            COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
            l.media_source AS media_source, l.media_url AS media_url,
            l.quality_profile_id AS quality_profile_id,
            l.quality_profile_name AS quality_profile_name,
            l.file_edition AS file_edition,
            l.file_runtime_min AS file_runtime_min,
            l.relative_path AS relative_path,
            l.size_on_disk_bytes AS size_on_disk_bytes,
            l.quality_name AS quality_name,
            COALESCE(l.quality_rank, 0) AS quality_rank,
            l.hdr_format AS hdr_format,
            l.audio_format AS audio_format,
            l.audio_languages_json AS audio_languages_json,
            l.subtitle_languages_json AS subtitle_languages_json,
            l.date_added AS date_added,
            m.runtime_min AS catalog_runtime_min
         FROM library_state l
         JOIN transfer_guides tg ON tg.imdb_id = l.imdb_id
         LEFT JOIN movies m ON m.imdb_id = l.imdb_id
         WHERE l.in_arr = 1 OR l.has_file = 1 OR l.jellyfin_id IS NOT NULL
         ORDER BY tg.title ASC",
    )?;

    let rows = stmt.query_map([], |r| {
        let guide = decode_transfer_entry(r)?;
        let tmdb_id: Option<i64> = r.get(14)?;
        let poster_path: Option<String> = r.get(15)?;
        let composite_score: Option<f64> = r.get(16)?;
        let original_lang: Option<String> = r.get(17)?;
        let catalog_runtime_min: Option<i32> = r.get("catalog_runtime_min").ok().flatten();
        let mut library = LibraryInfo::from_row_at(r, 18, jellyfin_public_url)?;
        library.arr_url = build_arr_web_url(
            library.arr_source.as_deref(),
            library.arr_id.as_deref(),
            tmdb_id,
            &guide.imdb_id,
            radarr_url,
            scryer_url,
        );
        Ok((
            guide,
            tmdb_id,
            poster_path,
            composite_score,
            original_lang,
            catalog_runtime_min,
            library,
        ))
    })?;

    let mut library_movies_audited = 0usize;
    let mut botched_4k_count = 0usize;
    let mut no_official_4k_count = 0usize;
    let mut space_saver_count = 0usize;
    let mut wrong_profile_count = 0usize;
    let mut edition_mismatch_count = 0usize;
    let mut upgrade_worthy_count = 0usize;
    let mut below_hd_count = 0usize;
    let mut original_audio_missing_count = 0usize;
    let mut audio_or_hdr_note_count = 0usize;
    let mut estimated_savings_bytes = 0i64;
    let mut items = Vec::new();
    let mut audited_orig_audio_ids = std::collections::HashSet::new();
    let mut audited_below_hd_ids = std::collections::HashSet::new();

    for row in rows {
        let (
            guide,
            tmdb_id,
            poster_path,
            composite_score,
            original_lang,
            catalog_runtime_min,
            library,
        ) = row?;
        library_movies_audited += 1;

        let mut flags = Vec::new();
        let mut reasons = Vec::new();

        let has_4k_file = is_4k_resolution(library.resolution.as_deref());
        let has_4k_prof = is_4k_profile(
            library.quality_profile_id.as_deref(),
            library.quality_profile_name.as_deref(),
            mappings,
        );

        let rec_profile_id = mappings
            .profile_for_tier(guide.video_tier)
            .map(String::from);
        let rec_profile_name = rec_profile_id
            .as_deref()
            .and_then(|id| profile_names.get(id).cloned());

        let mut item_savings = 0i64;

        // 1. Botched 4K Alert (or calm WrongProfile if file on disk is already 1080p OK)
        if guide.video_tier == VideoTier::FourKBotchedStay1080p {
            let profile_mismatch = rec_profile_id.is_some()
                && library.in_arr
                && library.quality_profile_id.as_deref() != rec_profile_id.as_deref();
            if has_4k_file || has_4k_prof || profile_mismatch {
                if library.has_file && !has_4k_file {
                    flags.push(AuditFlagKind::WrongProfile);
                    wrong_profile_count += 1;
                    reasons.push(format!(
                        "File on disk is already {} (OK) — only the '{}' profile allows unwanted 4K upgrades. Switch profile to lock 1080p (no re-download needed).",
                        library.resolution.as_deref().unwrap_or("1080p"),
                        library.quality_profile_name.as_deref().unwrap_or("4K")
                    ));
                } else {
                    flags.push(AuditFlagKind::Botched4k);
                    botched_4k_count += 1;
                    item_savings =
                        estimate_1080p_savings_bytes(library.size_on_disk_bytes, has_4k_file);
                    if has_4k_file {
                        reasons.push(format!(
                            "Currently {} on a botched 4K transfer — keep 1080p Blu-ray",
                            library.resolution.as_deref().unwrap_or("2160p")
                        ));
                    } else if has_4k_prof {
                        reasons.push(format!(
                            "Assigned '{}' profile on a botched 4K transfer — switch to 1080p",
                            library.quality_profile_name.as_deref().unwrap_or("4K")
                        ));
                    } else {
                        reasons.push(
                            "Assigned quality profile differs from your mapped 1080p botched-4K profile"
                                .to_string(),
                        );
                    }
                }
            }
        }

        // 1b. No Official 4K (Fake-4K Shield)
        if guide.video_tier == VideoTier::NoOfficial4kStay1080p {
            let profile_mismatch = rec_profile_id.is_some()
                && library.in_arr
                && library.quality_profile_id.as_deref() != rec_profile_id.as_deref();
            if has_4k_file || has_4k_prof || profile_mismatch {
                if library.has_file && !has_4k_file {
                    flags.push(AuditFlagKind::WrongProfile);
                    wrong_profile_count += 1;
                    reasons.push(format!(
                        "File on disk is already {} (OK) — only the '{}' profile risks grabbing a fake/AI 4K upscale. Switch profile to lock 1080p.",
                        library.resolution.as_deref().unwrap_or("1080p"),
                        library.quality_profile_name.as_deref().unwrap_or("4K")
                    ));
                } else {
                    flags.push(AuditFlagKind::NoOfficial4k);
                    no_official_4k_count += 1;
                    item_savings =
                        estimate_1080p_savings_bytes(library.size_on_disk_bytes, has_4k_file);
                    if has_4k_file {
                        reasons.push(format!(
                            "Owned at {} despite NO official 4K release — likely fake/AI upscale (keep 1080p REMUX)",
                            library.resolution.as_deref().unwrap_or("2160p")
                        ));
                    } else if has_4k_prof {
                        reasons.push(format!(
                            "Assigned '{}' profile with no official 4K release — switch to 1080p to block fake 4K upscales",
                            library.quality_profile_name.as_deref().unwrap_or("4K")
                        ));
                    } else {
                        reasons.push(
                            "Assigned quality profile differs from your mapped 1080p Fake-4K Shield profile"
                                .to_string(),
                        );
                    }
                }
            }
        }

        // 1c. 1080p Space-Saver (Storage Optimizer)
        if guide.video_tier == VideoTier::Hd1080pSpaceSaver {
            let profile_mismatch = rec_profile_id.is_some()
                && library.in_arr
                && library.quality_profile_id.as_deref() != rec_profile_id.as_deref();
            if has_4k_file || has_4k_prof || profile_mismatch {
                if library.has_file && !has_4k_file {
                    flags.push(AuditFlagKind::WrongProfile);
                    wrong_profile_count += 1;
                    reasons.push(format!(
                        "File on disk is already {} (OK) — switch '{}' profile to 1080p Space-Saver to prevent unwanted 4K upgrades.",
                        library.resolution.as_deref().unwrap_or("1080p"),
                        library.quality_profile_name.as_deref().unwrap_or("4K")
                    ));
                } else {
                    flags.push(AuditFlagKind::SpaceSaver);
                    space_saver_count += 1;
                    item_savings =
                        estimate_1080p_savings_bytes(library.size_on_disk_bytes, has_4k_file);
                    if has_4k_file {
                        reasons.push(format!(
                            "Owned at {} on a 1080p Space-Saver title — switching to 1080p reclaims storage with ~95% identical fidelity",
                            library.resolution.as_deref().unwrap_or("2160p")
                        ));
                    } else {
                        reasons.push(
                            "Dialogue-driven title eligible for 1080p Space-Saver profile to reserve 4K disk space"
                                .to_string(),
                        );
                    }
                }
            }
        }

        estimated_savings_bytes = estimated_savings_bytes.saturating_add(item_savings);

        // 2. Edition Mismatch (combines edition tag, filename, and actual file runtime vs catalog runtime)
        let detected_kinds = parse_edition_tokens(
            library.file_edition.as_deref(),
            library.relative_path.as_deref(),
        );
        let mut detected_editions: Vec<String> = detected_kinds
            .iter()
            .map(|k| k.display_name().to_string())
            .collect();
        if detected_editions.is_empty()
            && let (Some(f), Some(c)) = (library.file_runtime_min, catalog_runtime_min)
            && f > 0
            && c > 0
            && f.saturating_sub(c) >= 12
            && let Some(rec) = guide.recommended_edition.as_deref()
        {
            detected_editions.push(format!("{rec} (by runtime: {f}m vs {c}m)"));
        }

        if library.has_file
            && let Some(msg) = detect_edition_mismatch_for_detected(
                &guide,
                &detected_kinds,
                library.file_runtime_min,
                catalog_runtime_min,
            )
        {
            flags.push(AuditFlagKind::EditionMismatch);
            edition_mismatch_count += 1;
            reasons.push(msg);
        }

        // 3. 4K Reference Upgrade Worthy
        let is_reference_4k_worthy = !matches!(
            guide.video_tier,
            VideoTier::FourKBotchedStay1080p
                | VideoTier::NoOfficial4kStay1080p
                | VideoTier::Hd1080pSpaceSaver
                | VideoTier::Hd1080pBestAvailable
        ) && (guide.video_tier == VideoTier::FourKReference
            || guide.hdr_verdict == HdrVerdict::DvReference
            || guide.audio_verdict == AudioVerdict::AtmosReference
            || guide.aspect_ratio_verdict == AspectRatioVerdict::ImaxSwitching);

        let sdr_on_dv_or_hdr = library.has_file
            && matches!(
                guide.hdr_verdict,
                HdrVerdict::DvReference | HdrVerdict::Hdr10Reference
            )
            && library.hdr_format.as_deref() == Some("SDR");
        let missing_atmos_on_ref = library.has_file
            && guide.audio_verdict == AudioVerdict::AtmosReference
            && matches!(
                library.audio_format.as_deref(),
                Some("AAC" | "AC3" | "EAC3" | "DTS")
            );

        if library.has_file && (!has_4k_file || sdr_on_dv_or_hdr) && is_reference_4k_worthy {
            flags.push(AuditFlagKind::UpgradeWorthy);
            upgrade_worthy_count += 1;
            if !has_4k_file {
                let cur_res = library
                    .quality_name
                    .as_deref()
                    .or(library.resolution.as_deref())
                    .unwrap_or("1080p");
                reasons.push(format!(
                    "Owned at {cur_res} — verified 4K/HDR/Atmos showcase worth upgrading"
                ));
            } else if sdr_on_dv_or_hdr {
                let target_hdr = if guide.hdr_verdict == HdrVerdict::DvReference {
                    "Dolby Vision"
                } else {
                    "HDR10"
                };
                reasons.push(format!(
                    "Owned 4K file is SDR — guide flags this as a reference {target_hdr} showcase"
                ));
            }
        } else if missing_atmos_on_ref && is_reference_4k_worthy {
            flags.push(AuditFlagKind::AudioOrHdrNote);
            audio_or_hdr_note_count += 1;
            reasons.push(format!(
                "Owned audio is {} — reference Dolby Atmos track available",
                library.audio_format.as_deref().unwrap_or("non-Atmos")
            ));
        }

        // 4. Audio / HDR / IMAX / 3D Note
        let mut tech_notes = Vec::new();
        if guide.audio_verdict == AudioVerdict::OriginalMixPreferred {
            tech_notes.push("Original audio mix preferred");
        } else if guide.audio_verdict == AudioVerdict::FilteredBassWarning {
            tech_notes.push("Filtered bass / dynamic range warning");
        }
        if guide.hdr_verdict == HdrVerdict::DimOrFakeHdr {
            tech_notes.push("Dim / conservative HDR grade");
        } else if guide.hdr_verdict == HdrVerdict::ColorRevisionWarning {
            tech_notes.push("Color revision warning");
        }
        if guide.aspect_ratio_verdict == AspectRatioVerdict::ImaxSwitching {
            tech_notes.push("IMAX shifting aspect ratio");
        }
        if guide.three_d_verdict == ThreeDVerdict::Native3dReference {
            tech_notes.push("Native 3D reference");
        }
        if !tech_notes.is_empty() {
            if !flags.contains(&AuditFlagKind::AudioOrHdrNote) {
                flags.push(AuditFlagKind::AudioOrHdrNote);
                audio_or_hdr_note_count += 1;
            }
            reasons.push(tech_notes.join(" · "));
        }

        // 5. Foreign Original Audio Track Missing (accidental English-only dub check)
        if is_original_audio_missing(original_lang.as_deref(), &library) {
            audited_orig_audio_ids.insert(guide.imdb_id.clone());
            flags.push(AuditFlagKind::OriginalAudioMissing);
            original_audio_missing_count += 1;
            let orig = original_lang.as_deref().unwrap_or("?").to_ascii_uppercase();
            let have = library
                .audio_languages
                .iter()
                .map(|s| s.to_ascii_uppercase())
                .collect::<Vec<_>>()
                .join(", ");
            reasons.push(format!(
                "Original language ({orig}) audio track missing — file only reports: {have}"
            ));
        }

        // 6. Below Full HD (< 1080p, e.g. 720p / DVD / SD)
        if is_below_full_hd(&library) {
            audited_below_hd_ids.insert(guide.imdb_id.clone());
            flags.push(AuditFlagKind::BelowHd);
            below_hd_count += 1;
            let qual_label = library
                .quality_name
                .as_deref()
                .or(library.resolution.as_deref())
                .unwrap_or("Non-HD");
            reasons.push(format!(
                "Owned below Full HD ({qual_label}) — upgrade to 1080p or 4K"
            ));
        }

        if flags.is_empty() {
            continue;
        }

        let can_switch_profile = library.in_arr
            && library.arr_id.is_some()
            && rec_profile_id.is_some()
            && library.quality_profile_id.as_deref() != rec_profile_id.as_deref();

        items.push(AuditItem {
            imdb_id: guide.imdb_id.clone(),
            tmdb_id,
            title: guide.title.clone(),
            year: guide.year,
            poster_path,
            composite_score,
            flags,
            reasons,
            detected_editions,
            size_on_disk_bytes: library.size_on_disk_bytes,
            estimated_savings_bytes: item_savings,
            recommended_profile_id: rec_profile_id,
            recommended_profile_name: rec_profile_name,
            can_switch_profile,
            guide,
            library,
        });
    }

    // Also scan ALL owned non-English library movies (even without a transfer_guides entry)
    // to catch accidental English-only dubs across the entire library.
    {
        let mut oa_stmt = conn.prepare(
            "SELECT
                l.imdb_id, m.tmdb_id, COALESCE(m.title, l.imdb_id), m.year,
                m.poster_path, m.composite_score, m.original_lang,
                COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
                COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
                l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
                COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
                l.media_source AS media_source, l.media_url AS media_url,
                l.quality_profile_id AS quality_profile_id,
                l.quality_profile_name AS quality_profile_name,
                l.file_edition AS file_edition,
                l.relative_path AS relative_path,
                l.size_on_disk_bytes AS size_on_disk_bytes,
                l.quality_name AS quality_name,
                COALESCE(l.quality_rank, 0) AS quality_rank,
                l.hdr_format AS hdr_format,
                l.audio_format AS audio_format,
                l.audio_languages_json AS audio_languages_json,
                l.subtitle_languages_json AS subtitle_languages_json,
                l.date_added AS date_added
             FROM library_state l
             JOIN movies m ON m.imdb_id = l.imdb_id
             WHERE l.has_file = 1
               AND m.original_lang IS NOT NULL
               AND lower(m.original_lang) != 'en'
               AND l.audio_languages_json != '[]'
             ORDER BY l.imdb_id ASC",
        )?;
        let oa_rows = oa_stmt.query_map([], |r| {
            let imdb_id: String = r.get(0)?;
            let tmdb_id: Option<i64> = r.get(1)?;
            let title: String = r.get(2)?;
            let year: Option<i32> = r.get(3)?;
            let poster_path: Option<String> = r.get(4)?;
            let composite_score: Option<f64> = r.get(5)?;
            let original_lang: Option<String> = r.get(6)?;
            let mut library = LibraryInfo::from_row_at(r, 7, jellyfin_public_url)?;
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
                year,
                poster_path,
                composite_score,
                original_lang,
                library,
            ))
        })?;
        for row in oa_rows {
            let (
                imdb_id,
                tmdb_id,
                title,
                year,
                poster_path,
                composite_score,
                original_lang,
                library,
            ) = row?;
            if audited_orig_audio_ids.contains(&imdb_id) {
                continue;
            }
            if !is_original_audio_missing(original_lang.as_deref(), &library) {
                continue;
            }
            original_audio_missing_count += 1;
            let orig = original_lang.as_deref().unwrap_or("?").to_ascii_uppercase();
            let have = library
                .audio_languages
                .iter()
                .map(|s| s.to_ascii_uppercase())
                .collect::<Vec<_>>()
                .join(", ");
            let note = format!(
                "Original language ({orig}) audio track missing — file only reports: {have}"
            );
            let synthetic_guide = TransferGuideEntry {
                imdb_id: imdb_id.clone(),
                title: title.clone(),
                year,
                video_tier: VideoTier::Hd1080pBestAvailable,
                hdr_verdict: HdrVerdict::None,
                audio_verdict: AudioVerdict::OriginalMixPreferred,
                recommended_edition: None,
                avoid_editions: Vec::new(),
                edition_note: None,
                aspect_ratio_verdict: AspectRatioVerdict::Standard,
                aspect_note: None,
                three_d_verdict: ThreeDVerdict::None,
                transfer_note: note.clone(),
                sources: vec!["Radarr MediaInfo".to_string()],
            };
            items.push(AuditItem {
                imdb_id,
                tmdb_id,
                title,
                year,
                poster_path,
                composite_score,
                flags: vec![AuditFlagKind::OriginalAudioMissing],
                reasons: vec![note],
                detected_editions: Vec::new(),
                size_on_disk_bytes: library.size_on_disk_bytes,
                estimated_savings_bytes: 0,
                recommended_profile_id: None,
                recommended_profile_name: None,
                can_switch_profile: false,
                guide: synthetic_guide,
                library,
            });
        }
    }

    // Also scan ALL owned library movies below Full HD (<1080p: 720p / 576p / 480p / DVD / SD)
    // across the entire library (even films without a transfer_guides entry) so users can
    // easily upgrade every non-HD straggler from Quality & Editions.
    {
        let mut hd_stmt = conn.prepare(
            "SELECT
                l.imdb_id, COALESCE(m.tmdb_id, l.tmdb_id), COALESCE(m.title, l.imdb_id), m.year,
                m.poster_path, m.composite_score,
                COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
                COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
                l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
                COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
                l.media_source AS media_source, l.media_url AS media_url,
                l.quality_profile_id AS quality_profile_id,
                l.quality_profile_name AS quality_profile_name,
                l.file_edition AS file_edition,
                l.relative_path AS relative_path,
                l.size_on_disk_bytes AS size_on_disk_bytes,
                l.quality_name AS quality_name,
                COALESCE(l.quality_rank, 0) AS quality_rank,
                l.hdr_format AS hdr_format,
                l.audio_format AS audio_format,
                l.audio_languages_json AS audio_languages_json,
                l.subtitle_languages_json AS subtitle_languages_json,
                l.date_added AS date_added
             FROM library_state l
             LEFT JOIN movies m ON m.imdb_id = l.imdb_id
             WHERE l.has_file = 1
               AND (
                   (COALESCE(l.quality_rank, 0) > 0 AND COALESCE(l.quality_rank, 0) < 40)
                   OR lower(COALESCE(l.resolution, '')) LIKE '%720%'
                   OR lower(COALESCE(l.resolution, '')) LIKE '%576%'
                   OR lower(COALESCE(l.resolution, '')) LIKE '%480%'
                   OR lower(COALESCE(l.resolution, '')) IN ('sd', 'dvd')
                   OR lower(COALESCE(l.quality_name, '')) LIKE '%720%'
                   OR lower(COALESCE(l.quality_name, '')) LIKE '%dvd%'
                   OR lower(COALESCE(l.quality_name, '')) LIKE '%sdtv%'
                   OR lower(COALESCE(l.quality_name, '')) LIKE '%480%'
               )
             ORDER BY COALESCE(l.quality_rank, 0) ASC, COALESCE(m.title, l.imdb_id) ASC",
        )?;
        let hd_rows = hd_stmt.query_map([], |r| {
            let imdb_id: String = r.get(0)?;
            let tmdb_id: Option<i64> = r.get(1)?;
            let title: String = r.get(2)?;
            let year: Option<i32> = r.get(3)?;
            let poster_path: Option<String> = r.get(4)?;
            let composite_score: Option<f64> = r.get(5)?;
            let mut library = LibraryInfo::from_row_at(r, 6, jellyfin_public_url)?;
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
                year,
                poster_path,
                composite_score,
                library,
            ))
        })?;
        for row in hd_rows {
            let (imdb_id, tmdb_id, title, year, poster_path, composite_score, library) = row?;
            if audited_below_hd_ids.contains(&imdb_id) || !is_below_full_hd(&library) {
                continue;
            }
            below_hd_count += 1;
            let qual_label = library
                .quality_name
                .as_deref()
                .or(library.resolution.as_deref())
                .unwrap_or("Non-HD");
            let note = format!("Owned below Full HD ({qual_label}) — upgrade to 1080p or 4K");
            if let Some(existing) = items.iter_mut().find(|it| it.imdb_id == imdb_id) {
                if !existing.flags.contains(&AuditFlagKind::BelowHd) {
                    existing.flags.push(AuditFlagKind::BelowHd);
                    existing.reasons.push(note);
                }
                continue;
            }
            let synthetic_guide = TransferGuideEntry {
                imdb_id: imdb_id.clone(),
                title: title.clone(),
                year,
                video_tier: VideoTier::Hd1080pBestAvailable,
                hdr_verdict: HdrVerdict::None,
                audio_verdict: AudioVerdict::None,
                recommended_edition: None,
                avoid_editions: Vec::new(),
                edition_note: None,
                aspect_ratio_verdict: AspectRatioVerdict::Standard,
                aspect_note: None,
                three_d_verdict: ThreeDVerdict::None,
                transfer_note: note.clone(),
                sources: vec!["Radarr MediaInfo".to_string()],
            };
            items.push(AuditItem {
                imdb_id,
                tmdb_id,
                title,
                year,
                poster_path,
                composite_score,
                flags: vec![AuditFlagKind::BelowHd],
                reasons: vec![note],
                detected_editions: Vec::new(),
                size_on_disk_bytes: library.size_on_disk_bytes,
                estimated_savings_bytes: 0,
                recommended_profile_id: None,
                recommended_profile_name: None,
                can_switch_profile: false,
                guide: synthetic_guide,
                library,
            });
        }
    }

    // Sort highest-priority alerts first: Botched 4K -> No Official 4K -> Edition Mismatch -> Original Audio -> Non-HD -> Space Saver -> Upgrade Worthy -> Notes
    items.sort_by(|a, b| {
        let rank = |f: &[AuditFlagKind]| -> u8 {
            if f.contains(&AuditFlagKind::Botched4k) {
                0
            } else if f.contains(&AuditFlagKind::NoOfficial4k) {
                1
            } else if f.contains(&AuditFlagKind::EditionMismatch) {
                2
            } else if f.contains(&AuditFlagKind::OriginalAudioMissing) {
                3
            } else if f.contains(&AuditFlagKind::BelowHd) {
                4
            } else if f.contains(&AuditFlagKind::SpaceSaver) {
                5
            } else if f.contains(&AuditFlagKind::UpgradeWorthy) {
                6
            } else {
                7
            }
        };
        rank(&a.flags)
            .cmp(&rank(&b.flags))
            .then_with(|| b.estimated_savings_bytes.cmp(&a.estimated_savings_bytes))
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.imdb_id.cmp(&b.imdb_id))
    });

    // Disk Hogs / Storage Optimizer: top 50 largest owned files cross-referenced with transfer verdicts, score, and watched state.
    let default_1080p_id = mappings.preferred_1080p_profile_id().map(String::from);
    let mut disk_stmt = conn.prepare(
        "SELECT
            l.imdb_id, m.tmdb_id, COALESCE(m.title, tg.title, l.imdb_id), COALESCE(m.year, tg.year),
            m.poster_path, m.composite_score, l.size_on_disk_bytes,
            tg.video_tier, tg.hdr_verdict, tg.audio_verdict,
            tg.recommended_edition, tg.avoid_editions_json,
            tg.aspect_ratio_verdict, tg.three_d_verdict,
            COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
            COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
            l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
            COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
            l.media_source AS media_source, l.media_url AS media_url,
            l.quality_profile_id AS quality_profile_id,
            l.quality_profile_name AS quality_profile_name,
            l.file_edition AS file_edition,
            l.relative_path AS relative_path,
            l.size_on_disk_bytes AS size_on_disk_bytes,
            l.quality_name AS quality_name,
            COALESCE(l.quality_rank, 0) AS quality_rank,
            l.hdr_format AS hdr_format,
            l.audio_format AS audio_format,
            l.audio_languages_json AS audio_languages_json,
            l.subtitle_languages_json AS subtitle_languages_json,
            l.date_added AS date_added
         FROM library_state l
         LEFT JOIN movies m ON m.imdb_id = l.imdb_id
         LEFT JOIN transfer_guides tg ON tg.imdb_id = l.imdb_id
         WHERE l.has_file = 1 AND l.size_on_disk_bytes > 0
         ORDER BY l.size_on_disk_bytes DESC, l.imdb_id ASC
         LIMIT 100",
    )?;

    let mut disk_hogs = Vec::new();
    let hog_rows = disk_stmt.query_map([], |r| {
        let imdb_id: String = r.get(0)?;
        let tmdb_id: Option<i64> = r.get(1)?;
        let title: String = r.get(2)?;
        let year: Option<i32> = r.get(3)?;
        let poster_path: Option<String> = r.get(4)?;
        let composite_score: Option<f64> = r.get(5)?;
        let size_bytes: i64 = r.get(6)?;
        let raw_tier: Option<String> = r.get(7)?;
        let transfer = raw_tier.as_deref().and_then(VideoTier::parse).map(|vt| {
            let hdr = r
                .get::<_, Option<String>>(8)
                .ok()
                .flatten()
                .map(|s| HdrVerdict::parse(&s))
                .unwrap_or_default();
            let audio = r
                .get::<_, Option<String>>(9)
                .ok()
                .flatten()
                .map(|s| AudioVerdict::parse(&s))
                .unwrap_or_default();
            let rec_ed = r.get::<_, Option<String>>(10).ok().flatten();
            let avoid_json = r
                .get::<_, Option<String>>(11)
                .ok()
                .flatten()
                .unwrap_or_else(|| "[]".to_string());
            let aspect = r
                .get::<_, Option<String>>(12)
                .ok()
                .flatten()
                .map(|s| AspectRatioVerdict::parse(&s))
                .unwrap_or_default();
            let three_d = r
                .get::<_, Option<String>>(13)
                .ok()
                .flatten()
                .map(|s| ThreeDVerdict::parse(&s))
                .unwrap_or_default();
            TransferSummary {
                video_tier: vt,
                hdr_verdict: hdr,
                audio_verdict: audio,
                recommended_edition: rec_ed,
                avoid_editions: crate::db::movies::parse_json_string_vec(&avoid_json),
                aspect_ratio_verdict: aspect,
                three_d_verdict: three_d,
            }
        });
        let mut library = LibraryInfo::from_row_at(r, 14, jellyfin_public_url)?;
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
            year,
            poster_path,
            composite_score,
            size_bytes,
            transfer,
            library,
        ))
    })?;

    // Hoist invariant non-Remux 4K profile lookup outside the Disk Hogs loop
    let base_standard_4k_profile_id: Option<String> = mappings
        .worth_it_4k_profile_id
        .as_deref()
        .filter(|id| {
            profile_names
                .get(*id)
                .is_none_or(|n| !n.to_ascii_lowercase().contains("remux"))
        })
        .map(String::from)
        .or_else(|| {
            profile_names
                .iter()
                .filter(|(_, name)| {
                    let lower = name.to_ascii_lowercase();
                    (lower.contains("4k") || lower.contains("2160") || lower.contains("uhd"))
                        && !lower.contains("remux")
                })
                .min_by(|(id_a, name_a), (id_b, name_b)| {
                    name_a.cmp(name_b).then_with(|| id_a.cmp(id_b))
                })
                .map(|(id, _)| id.clone())
        });

    for row in hog_rows {
        let (
            imdb_id,
            tmdb_id,
            title,
            year,
            poster_path,
            composite_score,
            size_on_disk_bytes,
            transfer,
            library,
        ) = row?;

        let is_4k_file = is_4k_resolution(library.resolution.as_deref());
        let is_4k_remux = is_4k_file
            && (library.quality_rank >= 100
                || library
                    .quality_name
                    .as_deref()
                    .is_some_and(|q| q.to_ascii_lowercase().contains("remux"))
                || library
                    .relative_path
                    .as_deref()
                    .is_some_and(|p| p.to_ascii_lowercase().contains("remux")));
        let tier = transfer.as_ref().map(|t| t.video_tier);
        let is_4k_keeper = matches!(
            tier,
            Some(
                VideoTier::FourKReference
                    | VideoTier::FourKWorthIt
                    | VideoTier::Upscale2kDiGreatHdr
            )
        );

        let standard_4k_profile_id = if is_4k_keeper && is_4k_remux {
            base_standard_4k_profile_id.clone().or_else(|| {
                mappings
                    .reference_4k_profile_id
                    .as_deref()
                    .filter(|id| Some(*id) != library.quality_profile_id.as_deref())
                    .map(String::from)
            })
        } else {
            None
        };

        let (recommended_action, savings, downgrade_reason, target_profile_id) = if is_4k_keeper {
            if is_4k_remux {
                let gib = 1024_i64 * 1024 * 1024;
                let encode_savings = if size_on_disk_bytes > 30 * gib {
                    size_on_disk_bytes.saturating_sub(26 * gib)
                } else {
                    0
                };
                (
                    "keep_4k_encode".to_string(),
                    encode_savings,
                    Some(
                        "4K showcase Remux — keep in 4K (switch to a standard 4K encode to save space, not 1080p)"
                            .to_string(),
                    ),
                    standard_4k_profile_id.clone(),
                )
            } else {
                ("keep_4k".to_string(), 0, None, None)
            }
        } else {
            let s1080 = estimate_1080p_savings_bytes(Some(size_on_disk_bytes), is_4k_file);
            let reason = match tier {
                Some(VideoTier::FourKBotchedStay1080p) if is_4k_file => Some(
                    "Botched 4K transfer — 1080p Blu-ray looks better & saves space".to_string(),
                ),
                Some(VideoTier::NoOfficial4kStay1080p) if is_4k_file => {
                    Some("No official 4K exists — likely fake/AI upscale".to_string())
                }
                Some(VideoTier::Hd1080pSpaceSaver) if is_4k_file => {
                    Some("1080p Space-Saver — dialogue-driven film".to_string())
                }
                _ if is_4k_file && composite_score.is_some_and(|s| s < 68.0) => {
                    Some("Large 4K file with low composite score (< 68)".to_string())
                }
                _ if is_4k_file && library.watched => Some(
                    "Already watched 4K file (reclaimable if not a rewatch favorite)".to_string(),
                ),
                _ => None,
            };
            let target_1080p = match tier {
                Some(
                    vt @ (VideoTier::FourKBotchedStay1080p
                    | VideoTier::NoOfficial4kStay1080p
                    | VideoTier::Hd1080pSpaceSaver),
                ) => mappings
                    .profile_for_tier(vt)
                    .map(String::from)
                    .or_else(|| default_1080p_id.clone()),
                _ => default_1080p_id.clone(),
            };
            ("downgrade_1080p".to_string(), s1080, reason, target_1080p)
        };

        let target_profile_name = target_profile_id
            .as_deref()
            .and_then(|id| profile_names.get(id).cloned());
        let target_1080p_id = if recommended_action == "downgrade_1080p" {
            target_profile_id.clone()
        } else {
            None
        };
        let target_1080p_name = if recommended_action == "downgrade_1080p" {
            target_profile_name.clone()
        } else {
            None
        };

        let can_downgrade_profile = is_4k_file
            && recommended_action != "keep_4k"
            && library.in_arr
            && library.arr_id.is_some()
            && target_profile_id.is_some()
            && library.quality_profile_id.as_deref() != target_profile_id.as_deref();

        disk_hogs.push(DiskHogItem {
            imdb_id,
            tmdb_id,
            title,
            year,
            poster_path,
            composite_score,
            size_on_disk_bytes,
            estimated_savings_bytes: savings,
            is_4k_file,
            downgrade_reason,
            recommended_action,
            recommended_profile_id: target_profile_id,
            recommended_profile_name: target_profile_name,
            recommended_1080p_profile_id: target_1080p_id,
            recommended_1080p_profile_name: target_1080p_name,
            can_downgrade_profile,
            transfer,
            library,
        });
    }

    let (total_owned_movies, total_disk_bytes, truly_missing_count, unreleased_monitored_count): (
        i64,
        i64,
        i64,
        i64,
    ) = conn.query_row(
        "SELECT
            SUM(CASE WHEN has_file = 1 OR jellyfin_id IS NOT NULL THEN 1 ELSE 0 END),
            COALESCE(SUM(CASE WHEN has_file = 1 THEN COALESCE(size_on_disk_bytes, 0) ELSE 0 END), 0),
            SUM(CASE WHEN in_arr = 1 AND monitored = 1 AND has_file = 0 AND is_downloading = 0 AND COALESCE(is_available, 1) = 1 THEN 1 ELSE 0 END),
            SUM(CASE WHEN in_arr = 1 AND monitored = 1 AND has_file = 0 AND is_downloading = 0 AND COALESCE(is_available, 1) = 0 THEN 1 ELSE 0 END)
         FROM library_state",
        [],
        |r| {
            Ok((
                r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                r.get::<_, Option<i64>>(3)?.unwrap_or(0),
            ))
        },
    )?;

    // Sync Drift Audit: *arr <-> Jellyfin discrepancy detection
    let mut sync_drift_items = Vec::new();
    let mut sync_drift_arr_missing_jf_count = 0usize;
    let mut sync_drift_jf_untracked_arr_count = 0usize;
    {
        let mut drift_stmt = conn.prepare(
            "SELECT
                l.imdb_id, m.tmdb_id, COALESCE(m.title, l.imdb_id), m.year, m.poster_path,
                COALESCE(l.in_arr, 0), l.arr_source, l.arr_id, COALESCE(l.monitored, 0),
                COALESCE(l.has_file, 0), COALESCE(l.is_downloading, 0), l.resolution,
                l.jellyfin_id, COALESCE(l.watched, 0), COALESCE(l.play_count, 0),
                COALESCE(l.jellyfin_favorite, 0), COALESCE(l.jellyfin_tags_json, '[]'),
                l.media_source AS media_source, l.media_url AS media_url,
                l.quality_profile_id AS quality_profile_id,
                l.quality_profile_name AS quality_profile_name,
                l.file_edition AS file_edition,
                l.relative_path AS relative_path,
                l.size_on_disk_bytes AS size_on_disk_bytes,
                l.quality_name AS quality_name,
                COALESCE(l.quality_rank, 0) AS quality_rank,
                l.hdr_format AS hdr_format,
                l.audio_format AS audio_format,
                l.audio_languages_json AS audio_languages_json,
                l.subtitle_languages_json AS subtitle_languages_json,
                l.date_added AS date_added
             FROM library_state l
             LEFT JOIN movies m ON m.imdb_id = l.imdb_id
             WHERE (l.in_arr = 1 AND l.has_file = 1 AND l.jellyfin_id IS NULL)
                OR (l.jellyfin_id IS NOT NULL AND l.in_arr = 0)
             ORDER BY COALESCE(m.title, l.imdb_id) ASC, l.imdb_id ASC",
        )?;
        let drift_rows = drift_stmt.query_map([], |r| {
            let imdb_id: String = r.get(0)?;
            let tmdb_id: Option<i64> = r.get(1)?;
            let title: String = r.get(2)?;
            let year: Option<i32> = r.get(3)?;
            let poster_path: Option<String> = r.get(4)?;
            let mut library = LibraryInfo::from_row_at(r, 5, jellyfin_public_url)?;
            library.arr_url = build_arr_web_url(
                library.arr_source.as_deref(),
                library.arr_id.as_deref(),
                tmdb_id,
                &imdb_id,
                radarr_url,
                scryer_url,
            );
            Ok((imdb_id, tmdb_id, title, year, poster_path, library))
        })?;
        for row in drift_rows {
            let (imdb_id, tmdb_id, title, year, poster_path, library) = row?;
            let drift_kind = if library.in_arr && library.has_file && library.jellyfin_id.is_none()
            {
                sync_drift_arr_missing_jf_count += 1;
                SyncDriftKind::ArrMissingInJellyfin
            } else {
                sync_drift_jf_untracked_arr_count += 1;
                SyncDriftKind::JellyfinUntrackedInArr
            };
            sync_drift_items.push(SyncDriftItem {
                imdb_id,
                tmdb_id,
                title,
                year,
                poster_path,
                drift_kind,
                library,
            });
        }
    }

    let mut all_profiles_map: HashMap<String, String> = profile_names.clone();
    {
        let mut prof_stmt = conn.prepare(
            "SELECT DISTINCT quality_profile_id, quality_profile_name
             FROM library_state
             WHERE quality_profile_id IS NOT NULL",
        )?;
        let prof_rows = prof_stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?;
        for row in prof_rows {
            let (pid, pname) = row?;
            all_profiles_map
                .entry(pid.clone())
                .or_insert_with(|| pname.unwrap_or_else(|| format!("Profile #{pid}")));
        }
    }
    let mut available_profiles: Vec<QualityProfileOption> = all_profiles_map
        .into_iter()
        .map(|(id, name)| QualityProfileOption {
            id,
            name,
            upgrade_allowed: None,
            allows_2160p: None,
            allows_1080p: None,
            allows_remux: None,
            can_auto_downgrade_from_4k: None,
            can_auto_downgrade_from_remux: None,
            summary: None,
        })
        .collect();
    available_profiles.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));

    // Release pooled SQLite connection BEFORE querying `library_events` so single-conn / saturated
    // pools can never self-deadlock on re-entrant `db.conn()` acquisition.
    drop(stmt);
    drop(disk_stmt);
    drop(conn);
    let recent_events = db.list_recent_library_events(20)?;

    Ok(LibraryTransferAudit {
        total_owned_movies: total_owned_movies.max(0) as usize,
        total_disk_bytes: total_disk_bytes.max(0),
        truly_missing_count: truly_missing_count.max(0) as usize,
        unreleased_monitored_count: unreleased_monitored_count.max(0) as usize,
        library_movies_audited,
        botched_4k_count,
        no_official_4k_count,
        space_saver_count,
        wrong_profile_count,
        edition_mismatch_count,
        upgrade_worthy_count,
        below_hd_count,
        original_audio_missing_count,
        audio_or_hdr_note_count,
        sync_drift_arr_missing_jf_count,
        sync_drift_jf_untracked_arr_count,
        estimated_savings_bytes,
        available_profiles,
        items,
        disk_hogs,
        sync_drift_items,
        recent_events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::ArrLibraryItem;
    use crate::db::movies::ImdbMovieInput;
    use crate::engine::scoring::ScoringConfig;

    #[test]
    fn edition_token_parser_extracts_standard_cuts_without_false_positives() {
        assert_eq!(
            parse_edition_tokens(Some("Director's Cut"), None),
            vec![EditionKind::DirectorsCut]
        );
        assert_eq!(
            parse_edition_tokens(
                None,
                Some("Kingdom.of.Heaven.2005.Directors.Cut.2160p.REMUX.mkv")
            ),
            vec![EditionKind::DirectorsCut]
        );
        assert_eq!(
            parse_edition_tokens(
                None,
                Some("Blade Runner (1982) {edition-Final Cut} [2160p].mkv")
            ),
            vec![EditionKind::FinalCut]
        );
        assert_eq!(
            parse_edition_tokens(
                Some("Extended"),
                Some("LOTR.Fellowship.2001.Extended.Edition.2160p.mkv")
            ),
            vec![EditionKind::Extended]
        );
        assert_eq!(
            parse_edition_tokens(Some("DC"), None),
            vec![EditionKind::DirectorsCut]
        );
        // Must NOT falsely detect DC from movie title words like "DC Comics" or "Washington DC"
        assert!(parse_edition_tokens(None, Some("Washington.DC.2020.1080p.BluRay.mkv")).is_empty());
        assert_eq!(
            parse_edition_tokens(None, Some("Donnie.Darko.2001.Theatrical.1080p.mkv")),
            vec![EditionKind::Theatrical]
        );
        assert_eq!(
            parse_edition_tokens(
                None,
                Some("The.Lord.of.the.Rings.The.Return.of.the.King.2003.EE.2160p.UHD.BluRay.mkv"),
            ),
            vec![EditionKind::Extended]
        );
    }

    #[test]
    fn library_auditor_flags_botched_4k_edition_mismatches_and_upgrades_deterministically() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();

        db.bulk_upsert_imdb_movies(
            &[
                ImdbMovieInput {
                    imdb_id: "tt0103064".into(),
                    title: "Terminator 2: Judgment Day".into(),
                    original_title: None,
                    year: Some(1991),
                    runtime_min: Some(137),
                    genres: vec!["Action".into(), "Sci-Fi".into()],
                    imdb_rating: 8.6,
                    imdb_votes: 1_200_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0320661".into(),
                    title: "Kingdom of Heaven".into(),
                    original_title: None,
                    year: Some(2005),
                    runtime_min: Some(144),
                    genres: vec!["Action".into(), "Drama".into()],
                    imdb_rating: 7.3,
                    imdb_votes: 310_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0246578".into(),
                    title: "Donnie Darko".into(),
                    original_title: None,
                    year: Some(2001),
                    runtime_min: Some(113),
                    genres: vec!["Drama".into(), "Sci-Fi".into()],
                    imdb_rating: 8.0,
                    imdb_votes: 850_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0062622".into(),
                    title: "2001: A Space Odyssey".into(),
                    original_title: None,
                    year: Some(1968),
                    runtime_min: Some(149),
                    genres: vec!["Sci-Fi".into()],
                    imdb_rating: 8.3,
                    imdb_votes: 720_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0335266".into(),
                    title: "Lost in Translation".into(),
                    original_title: None,
                    year: Some(2003),
                    runtime_min: Some(102),
                    genres: vec!["Drama".into()],
                    imdb_rating: 7.7,
                    imdb_votes: 490_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0829482".into(),
                    title: "Superbad".into(),
                    original_title: None,
                    year: Some(2007),
                    runtime_min: Some(113),
                    genres: vec!["Comedy".into()],
                    imdb_rating: 7.6,
                    imdb_votes: 630_000,
                },
            ],
            &scoring,
        )
        .unwrap();

        let gib = 1024 * 1024 * 1024_i64;
        db.sync_arr_library(
            "radarr",
            &[
                // 1. Botched 4K owned at 2160p on a 4K profile (60 GiB)
                ArrLibraryItem {
                    imdb_id: Some("tt0103064".into()),
                    tmdb_id: Some(280),
                    arr_id: "10".into(),
                    monitored: true,
                    has_file: true,
                    is_downloading: false,
                    resolution: Some("2160p".into()),
                    quality_profile_id: Some("6".into()),
                    quality_profile_name: Some("Ultra-HD".into()),
                    file_edition: None,
                    relative_path: Some("Terminator 2 (1991) [2160p].mkv".into()),
                    size_on_disk_bytes: Some(60 * gib),
                    ..Default::default()
                },
                // 2. Mandatory Director's Cut missing edition tag (untagged Theatrical)
                ArrLibraryItem {
                    imdb_id: Some("tt0320661".into()),
                    tmdb_id: Some(1495),
                    arr_id: "11".into(),
                    monitored: true,
                    has_file: true,
                    is_downloading: false,
                    resolution: Some("2160p".into()),
                    quality_profile_id: Some("6".into()),
                    quality_profile_name: Some("Ultra-HD".into()),
                    file_edition: None,
                    relative_path: Some("Kingdom of Heaven (2005) [2160p].mkv".into()),
                    size_on_disk_bytes: Some(55 * gib),
                    ..Default::default()
                },
                // 3. Avoided Director's Cut owned explicitly on Donnie Darko
                ArrLibraryItem {
                    imdb_id: Some("tt0246578".into()),
                    tmdb_id: Some(141),
                    arr_id: "12".into(),
                    monitored: true,
                    has_file: true,
                    is_downloading: false,
                    resolution: Some("2160p".into()),
                    quality_profile_id: Some("6".into()),
                    quality_profile_name: Some("Ultra-HD".into()),
                    file_edition: Some("Director's Cut".into()),
                    relative_path: Some("Donnie Darko (2001) {edition-Director's Cut}.mkv".into()),
                    size_on_disk_bytes: Some(30 * gib),
                    ..Default::default()
                },
                // 4. 4K Reference owned at 1080p -> upgrade worthy
                ArrLibraryItem {
                    imdb_id: Some("tt0062622".into()),
                    tmdb_id: Some(62),
                    arr_id: "13".into(),
                    monitored: true,
                    has_file: true,
                    is_downloading: false,
                    resolution: Some("1080p".into()),
                    quality_profile_id: Some("4".into()),
                    quality_profile_name: Some("HD-1080p".into()),
                    file_edition: None,
                    relative_path: Some("2001 A Space Odyssey (1968) [1080p].mkv".into()),
                    size_on_disk_bytes: Some(25 * gib),
                    ..Default::default()
                },
                // 5. No Official 4K owned at fake 2160p (40 GiB) -> Fake-4K Shield
                ArrLibraryItem {
                    imdb_id: Some("tt0335266".into()),
                    tmdb_id: Some(153),
                    arr_id: "14".into(),
                    monitored: true,
                    has_file: true,
                    is_downloading: false,
                    resolution: Some("2160p".into()),
                    quality_profile_id: Some("6".into()),
                    quality_profile_name: Some("Ultra-HD".into()),
                    file_edition: None,
                    relative_path: Some("Lost in Translation (2003) [2160p AI].mkv".into()),
                    size_on_disk_bytes: Some(40 * gib),
                    ..Default::default()
                },
                // 6. 1080p Space-Saver owned at 2160p (50 GiB)
                ArrLibraryItem {
                    imdb_id: Some("tt0829482".into()),
                    tmdb_id: Some(8363),
                    arr_id: "15".into(),
                    monitored: true,
                    has_file: true,
                    is_downloading: false,
                    resolution: Some("2160p".into()),
                    quality_profile_id: Some("6".into()),
                    quality_profile_name: Some("Ultra-HD".into()),
                    file_edition: None,
                    relative_path: Some("Superbad (2007) [2160p].mkv".into()),
                    size_on_disk_bytes: Some(50 * gib),
                    ..Default::default()
                },
            ],
        )
        .unwrap();

        let mappings = TransferProfileMappings {
            botched_4k_profile_id: Some("4".into()),
            no_official_4k_profile_id: Some("4".into()),
            space_saver_1080p_profile_id: Some("4".into()),
            reference_4k_profile_id: Some("6".into()),
            ..Default::default()
        };
        let mut names = HashMap::new();
        names.insert("4".to_string(), "HD-1080p".to_string());
        names.insert("6".to_string(), "Ultra-HD".to_string());

        let audit = audit_library_transfers(&db, &mappings, &names, None, None, None).unwrap();
        assert_eq!(audit.library_movies_audited, 6);
        assert_eq!(audit.botched_4k_count, 1);
        assert_eq!(audit.no_official_4k_count, 1);
        assert_eq!(audit.space_saver_count, 1);
        assert_eq!(audit.edition_mismatch_count, 2);
        assert_eq!(audit.upgrade_worthy_count, 1);
        // Savings: T2 (60-16=44 GiB) + Lost in Translation (40-14=26 GiB) + Superbad (50-16=34 GiB) = 104 GiB
        assert_eq!(audit.estimated_savings_bytes, 104 * gib);
        assert_eq!(audit.disk_hogs.len(), 6);
        assert_eq!(audit.disk_hogs[0].imdb_id, "tt0103064");
        assert!(audit.disk_hogs[0].can_downgrade_profile);

        let lit = audit
            .items
            .iter()
            .find(|i| i.imdb_id == "tt0335266")
            .unwrap();
        assert!(lit.flags.contains(&AuditFlagKind::NoOfficial4k));
        assert_eq!(lit.recommended_profile_id.as_deref(), Some("4"));
        assert_eq!(lit.estimated_savings_bytes, 26 * gib);

        let sb = audit
            .items
            .iter()
            .find(|i| i.imdb_id == "tt0829482")
            .unwrap();
        assert!(sb.flags.contains(&AuditFlagKind::SpaceSaver));
        assert_eq!(sb.estimated_savings_bytes, 34 * gib);

        let t2 = audit
            .items
            .iter()
            .find(|i| i.imdb_id == "tt0103064")
            .unwrap();
        assert!(t2.flags.contains(&AuditFlagKind::Botched4k));
        assert!(t2.can_switch_profile);
        assert_eq!(t2.recommended_profile_id.as_deref(), Some("4"));
        assert_eq!(t2.recommended_profile_name.as_deref(), Some("HD-1080p"));

        let koh = audit
            .items
            .iter()
            .find(|i| i.imdb_id == "tt0320661")
            .unwrap();
        assert!(koh.flags.contains(&AuditFlagKind::EditionMismatch));

        let dd = audit
            .items
            .iter()
            .find(|i| i.imdb_id == "tt0246578")
            .unwrap();
        assert!(dd.flags.contains(&AuditFlagKind::EditionMismatch));

        let space = audit
            .items
            .iter()
            .find(|i| i.imdb_id == "tt0062622")
            .unwrap();
        assert!(space.flags.contains(&AuditFlagKind::UpgradeWorthy));
        assert!(space.can_switch_profile);
        assert_eq!(space.recommended_profile_id.as_deref(), Some("6"));
    }

    #[test]
    fn audit_returns_recent_events_without_pool_deadlock_and_dedups_audio_notes() {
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
                imdb_votes: 670_000,
            }],
            &scoring,
        )
        .unwrap();

        // Seed a transfer guide that has BOTH AtmosReference and ImaxSwitching (triggers both
        // missing_atmos_on_ref and has_tech_note for a 4K AAC file).
        db.upsert_transfer_guides(
            &[crate::db::transfers::TransferGuideEntry {
                imdb_id: "tt1856101".into(),
                title: "Blade Runner 2049".into(),
                year: Some(2017),
                video_tier: VideoTier::FourKReference,
                hdr_verdict: HdrVerdict::Hdr10Reference,
                audio_verdict: AudioVerdict::AtmosReference,
                recommended_edition: None,
                avoid_editions: vec![],
                edition_note: None,
                aspect_ratio_verdict: AspectRatioVerdict::ImaxSwitching,
                aspect_note: Some("Open matte IMAX version exists.".into()),
                three_d_verdict: ThreeDVerdict::None,
                transfer_note: "Reference 4K disc and Atmos mix.".into(),
                sources: vec!["AVSForum".into()],
            }],
            "local",
        )
        .unwrap();

        // First sync: 1080p Bluray
        db.sync_arr_library(
            "radarr",
            &[ArrLibraryItem {
                imdb_id: Some("tt1856101".into()),
                tmdb_id: Some(335984),
                arr_id: "99".into(),
                monitored: true,
                has_file: true,
                resolution: Some("1080p".into()),
                quality_name: Some("Bluray-1080p".into()),
                quality_rank: 60,
                ..Default::default()
            }],
        )
        .unwrap();

        // Second sync: silent upgrade to 2160p with AAC audio (triggers library_events + both note checks)
        db.sync_arr_library(
            "radarr",
            &[ArrLibraryItem {
                imdb_id: Some("tt1856101".into()),
                tmdb_id: Some(335984),
                arr_id: "99".into(),
                monitored: true,
                has_file: true,
                resolution: Some("2160p".into()),
                quality_name: Some("WEBDL-2160p".into()),
                quality_rank: 80,
                hdr_format: Some("HDR10".into()),
                audio_format: Some("AAC".into()),
                ..Default::default()
            }],
        )
        .unwrap();

        let started = std::time::Instant::now();
        let audit = audit_library_transfers(
            &db,
            &TransferProfileMappings::default(),
            &HashMap::new(),
            None,
            None,
            None,
        )
        .unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "audit_library_transfers must not stall waiting on its own pooled SQLite connection"
        );
        assert_eq!(audit.recent_events.len(), 1);
        assert_eq!(audit.recent_events[0].imdb_id, "tt1856101");
        assert_eq!(audit.audio_or_hdr_note_count, 1);
        let br = audit
            .items
            .iter()
            .find(|i| i.imdb_id == "tt1856101")
            .unwrap();
        let note_flags = br
            .flags
            .iter()
            .filter(|f| **f == AuditFlagKind::AudioOrHdrNote)
            .count();
        assert_eq!(
            note_flags, 1,
            "AudioOrHdrNote flag must not be pushed twice"
        );
    }

    #[test]
    fn disk_hogs_keeps_4k_reference_remux_in_4k_instead_of_forcing_1080p() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();
        let gib = 1024_i64 * 1024 * 1024;
        db.bulk_upsert_imdb_movies(
            &[ImdbMovieInput {
                imdb_id: "tt0047478".into(),
                title: "Seven Samurai".into(),
                original_title: None,
                year: Some(1954),
                runtime_min: Some(207),
                genres: vec!["Action".into(), "Drama".into()],
                imdb_rating: 8.6,
                imdb_votes: 380_000,
            }],
            &scoring,
        )
        .unwrap();

        db.upsert_transfer_guides(
            &[crate::db::transfers::TransferGuideEntry {
                imdb_id: "tt0047478".into(),
                title: "Seven Samurai".into(),
                year: Some(1954),
                video_tier: VideoTier::FourKReference,
                hdr_verdict: HdrVerdict::SdrPreferred,
                audio_verdict: AudioVerdict::OriginalMixPreferred,
                recommended_edition: None,
                avoid_editions: vec![],
                edition_note: None,
                aspect_ratio_verdict: AspectRatioVerdict::Standard,
                aspect_note: None,
                three_d_verdict: ThreeDVerdict::None,
                transfer_note: "Reference 4K restoration on UHD Blu-ray.".into(),
                sources: vec!["Criterion".into()],
            }],
            "local",
        )
        .unwrap();

        db.sync_arr_library(
            "radarr",
            &[ArrLibraryItem {
                imdb_id: Some("tt0047478".into()),
                tmdb_id: Some(346),
                arr_id: "77".into(),
                monitored: true,
                has_file: true,
                resolution: Some("2160p".into()),
                quality_name: Some("Remux-2160p".into()),
                quality_rank: 100,
                quality_profile_id: Some("8".into()),
                quality_profile_name: Some("UHD Remux".into()),
                size_on_disk_bytes: Some(88 * gib),
                ..Default::default()
            }],
        )
        .unwrap();

        let mappings = TransferProfileMappings {
            botched_4k_profile_id: Some("4".into()),
            reference_4k_profile_id: Some("8".into()),
            worth_it_4k_profile_id: Some("6".into()),
            ..Default::default()
        };
        let mut names = HashMap::new();
        names.insert("4".into(), "HD-1080p".into());
        names.insert("6".into(), "4K Standard".into());
        names.insert("8".into(), "UHD Remux".into());

        let audit = audit_library_transfers(&db, &mappings, &names, None, None, None).unwrap();
        let hog = audit
            .disk_hogs
            .iter()
            .find(|h| h.imdb_id == "tt0047478")
            .unwrap();
        assert_eq!(hog.recommended_action, "keep_4k_encode");
        assert_eq!(hog.recommended_profile_id.as_deref(), Some("6"));
        assert_eq!(hog.recommended_profile_name.as_deref(), Some("4K Standard"));
        assert!(
            hog.recommended_1080p_profile_id.is_none(),
            "4K Reference Remux must NOT recommend downgrading to 1080p"
        );
        assert!(hog.can_downgrade_profile);
        assert_eq!(audit.available_profiles.len(), 3);
    }

    #[test]
    fn compliant_1080p_file_on_4k_profile_flags_wrong_profile_not_botched_4k() {
        let db = Database::open_in_memory().unwrap();
        let scoring = ScoringConfig::default();
        let gib = 1024_i64 * 1024 * 1024;
        db.bulk_upsert_imdb_movies(
            &[ImdbMovieInput {
                imdb_id: "tt0360717".into(),
                title: "King Kong".into(),
                original_title: None,
                year: Some(2005),
                runtime_min: Some(187),
                genres: vec!["Action".into(), "Adventure".into()],
                imdb_rating: 7.2,
                imdb_votes: 450_000,
            }],
            &scoring,
        )
        .unwrap();

        db.sync_arr_library(
            "radarr",
            &[ArrLibraryItem {
                imdb_id: Some("tt0360717".into()),
                tmdb_id: Some(254),
                arr_id: "55".into(),
                monitored: true,
                has_file: true,
                resolution: Some("1080p".into()),
                quality_name: Some("Bluray-1080p".into()),
                quality_rank: 60,
                quality_profile_id: Some("6".into()),
                quality_profile_name: Some("Ultra-HD".into()),
                size_on_disk_bytes: Some(18 * gib),
                ..Default::default()
            }],
        )
        .unwrap();

        let mappings = TransferProfileMappings {
            botched_4k_profile_id: Some("4".into()),
            ..Default::default()
        };
        let mut names = HashMap::new();
        names.insert("4".into(), "HD-1080p".into());
        names.insert("6".into(), "Ultra-HD".into());

        let audit = audit_library_transfers(&db, &mappings, &names, None, None, None).unwrap();
        assert_eq!(
            audit.botched_4k_count, 0,
            "file on disk is already 1080p OK"
        );
        assert_eq!(audit.wrong_profile_count, 1);
        let kk = audit
            .items
            .iter()
            .find(|i| i.imdb_id == "tt0360717")
            .unwrap();
        assert!(kk.flags.contains(&AuditFlagKind::WrongProfile));
        assert!(!kk.flags.contains(&AuditFlagKind::Botched4k));
        assert_eq!(kk.estimated_savings_bytes, 0);
        assert!(kk.can_switch_profile);
    }

    #[test]
    fn runtime_comparison_verifies_untagged_extended_and_catches_untagged_avoided_dc() {
        let lotr = TransferGuideEntry {
            imdb_id: "tt0167260".into(),
            title: "The Lord of the Rings: The Return of the King".into(),
            year: Some(2003),
            video_tier: VideoTier::FourKWorthIt,
            hdr_verdict: HdrVerdict::DvReference,
            audio_verdict: AudioVerdict::AtmosReference,
            recommended_edition: Some("Extended".into()),
            avoid_editions: vec!["Theatrical".into()],
            edition_note: None,
            aspect_ratio_verdict: AspectRatioVerdict::Standard,
            aspect_note: None,
            three_d_verdict: ThreeDVerdict::None,
            transfer_note: "Extended cut recommended.".into(),
            sources: vec!["AVSForum".into()],
        };
        // Untagged file on disk is 263m vs 201m theatrical -> verified Extended by runtime!
        assert!(
            detect_edition_mismatch_with_runtime(
                &lotr,
                None,
                Some("Return of the King (2003) [2160p].mkv"),
                Some(263),
                Some(201),
            )
            .is_none()
        );
        // Untagged file on disk is 201m vs 201m theatrical -> real mismatch!
        assert!(
            detect_edition_mismatch_with_runtime(
                &lotr,
                None,
                Some("Return of the King (2003) [2160p].mkv"),
                Some(201),
                Some(201),
            )
            .is_some()
        );

        let darko = TransferGuideEntry {
            imdb_id: "tt0246578".into(),
            title: "Donnie Darko".into(),
            year: Some(2001),
            video_tier: VideoTier::FourKReference,
            hdr_verdict: HdrVerdict::DvReference,
            audio_verdict: AudioVerdict::Lossless51Reference,
            recommended_edition: Some("Theatrical".into()),
            avoid_editions: vec!["Director's Cut".into()],
            edition_note: None,
            aspect_ratio_verdict: AspectRatioVerdict::Standard,
            aspect_note: None,
            three_d_verdict: ThreeDVerdict::None,
            transfer_note: "Theatrical cut recommended.".into(),
            sources: vec!["Arrow".into()],
        };
        // Untagged 133m file vs 113m theatrical -> caught avoided Director's Cut by runtime!
        let err = detect_edition_mismatch_with_runtime(
            &darko,
            None,
            Some("Donnie Darko (2001) [2160p].mkv"),
            Some(133),
            Some(113),
        );
        assert!(err.is_some());
        assert!(err.unwrap().contains("+20m"));
    }

    #[test]
    fn profile_for_tier_cross_fallbacks_within_resolution_families() {
        let m = TransferProfileMappings {
            botched_4k_profile_id: Some("4".into()),
            reference_4k_profile_id: Some("7".into()),
            ..Default::default()
        };
        assert_eq!(
            m.profile_for_tier(VideoTier::FourKBotchedStay1080p),
            Some("4")
        );
        assert_eq!(
            m.profile_for_tier(VideoTier::NoOfficial4kStay1080p),
            Some("4")
        );
        assert_eq!(m.profile_for_tier(VideoTier::Hd1080pBestAvailable), None);
        assert_eq!(m.profile_for_tier(VideoTier::Hd1080pSpaceSaver), None);
        assert_eq!(m.profile_for_tier(VideoTier::FourKReference), Some("7"));
        assert_eq!(m.profile_for_tier(VideoTier::FourKWorthIt), Some("7"));
        assert_eq!(
            m.profile_for_tier(VideoTier::Upscale2kDiGreatHdr),
            Some("7")
        );
    }

    #[test]
    fn is_below_full_hd_flags_720p_and_sd_without_false_positives() {
        let mk = |has_file: bool, res: Option<&str>, q: Option<&str>, rank: i32| LibraryInfo {
            has_file,
            resolution: res.map(String::from),
            quality_name: q.map(String::from),
            quality_rank: rank,
            ..Default::default()
        };
        assert!(is_below_full_hd(&mk(
            true,
            Some("720p"),
            Some("Bluray-720p"),
            30
        )));
        assert!(is_below_full_hd(&mk(true, Some("480p"), Some("DVD"), 10)));
        assert!(is_below_full_hd(&mk(true, None, Some("WEBRip-720p"), 20)));
        assert!(!is_below_full_hd(&mk(
            true,
            Some("1080p"),
            Some("Bluray-1080p"),
            60
        )));
        assert!(!is_below_full_hd(&mk(
            true,
            Some("2160p"),
            Some("Remux-2160p"),
            100
        )));
        assert!(!is_below_full_hd(&mk(
            false,
            Some("720p"),
            Some("Bluray-720p"),
            30
        )));
    }

    #[test]
    fn audit_detects_missing_original_audio_below_hd_and_sync_drift_across_library() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("audit_extra.db")).unwrap();
        let scoring = crate::engine::scoring::ScoringConfig::default();

        db.bulk_upsert_imdb_movies(
            &[
                ImdbMovieInput {
                    imdb_id: "tt0245429".into(),
                    title: "Spirited Away".into(),
                    original_title: None,
                    year: Some(2001),
                    runtime_min: Some(125),
                    genres: vec!["Animation".into()],
                    imdb_rating: 8.6,
                    imdb_votes: 850_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt9000001".into(),
                    title: "Uncataloged Foreign Dub".into(),
                    original_title: None,
                    year: Some(2015),
                    runtime_min: Some(110),
                    genres: vec!["Drama".into()],
                    imdb_rating: 7.5,
                    imdb_votes: 12_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt9000002".into(),
                    title: "Old 720p Rip".into(),
                    original_title: None,
                    year: Some(1998),
                    runtime_min: Some(100),
                    genres: vec!["Drama".into()],
                    imdb_rating: 6.2,
                    imdb_votes: 8_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt9000003".into(),
                    title: "Untracked In Jellyfin".into(),
                    original_title: None,
                    year: Some(2010),
                    runtime_min: Some(95),
                    genres: vec!["Comedy".into()],
                    imdb_rating: 7.0,
                    imdb_votes: 20_000,
                },
            ],
            &scoring,
        )
        .unwrap();

        // Mark non-English original_lang so accidental English-only dub triggers OriginalAudioMissing
        db.conn()
            .unwrap()
            .execute(
                "UPDATE movies SET original_lang = 'ja' WHERE imdb_id IN ('tt0245429', 'tt9000001')",
                [],
            )
            .unwrap();

        db.sync_arr_library(
            "radarr",
            &[
                ArrLibraryItem {
                    imdb_id: Some("tt9000001".into()),
                    tmdb_id: Some(900_001),
                    arr_id: "101".into(),
                    monitored: true,
                    has_file: true,
                    resolution: Some("720p".into()),
                    quality_name: Some("Bluray-720p".into()),
                    quality_rank: 30,
                    quality_profile_id: Some("1".into()),
                    quality_profile_name: Some("HD-1080p".into()),
                    audio_languages: vec!["en".into()],
                    subtitle_languages: vec![],
                    size_on_disk_bytes: Some(5_000_000_000),
                    is_available: Some(true),
                    ..Default::default()
                },
                ArrLibraryItem {
                    imdb_id: Some("tt9000002".into()),
                    tmdb_id: Some(900_002),
                    arr_id: "102".into(),
                    monitored: true,
                    has_file: true,
                    resolution: Some("480p".into()),
                    quality_name: Some("DVD".into()),
                    quality_rank: 10,
                    quality_profile_id: Some("1".into()),
                    quality_profile_name: Some("HD-1080p".into()),
                    audio_languages: vec!["en".into()],
                    subtitle_languages: vec!["en".into()],
                    size_on_disk_bytes: Some(2_000_000_000),
                    is_available: Some(true),
                    ..Default::default()
                },
            ],
        )
        .unwrap();

        // Sync Jellyfin with ONLY tt9000003 (untracked in *arr), leaving tt9000001/2 missing in Jellyfin
        db.sync_jellyfin_library(&[crate::connectors::JellyfinMovieState {
            imdb_id: Some("tt9000003".into()),
            tmdb_id: None,
            jellyfin_id: "jf-9000003".into(),
            watched: true,
            play_count: 1,
            favorite: false,
            tags: vec![],
        }])
        .unwrap();

        let mappings = TransferProfileMappings::default();
        let profiles = HashMap::new();
        let report = audit_library_transfers(
            &db,
            &mappings,
            &profiles,
            Some("http://jf.local"),
            Some("http://radarr.local"),
            None,
        )
        .unwrap();

        assert_eq!(report.original_audio_missing_count, 1);
        assert_eq!(report.below_hd_count, 2);
        assert_eq!(report.sync_drift_arr_missing_jf_count, 2);
        assert_eq!(report.sync_drift_jf_untracked_arr_count, 1);

        let dub_item = report
            .items
            .iter()
            .find(|i| i.imdb_id == "tt9000001")
            .expect("expected foreign dub item in audit");
        assert!(
            dub_item
                .flags
                .contains(&AuditFlagKind::OriginalAudioMissing)
        );
        assert!(dub_item.flags.contains(&AuditFlagKind::BelowHd));

        let sd_item = report
            .items
            .iter()
            .find(|i| i.imdb_id == "tt9000002")
            .expect("expected DVD item in audit");
        assert!(sd_item.flags.contains(&AuditFlagKind::BelowHd));
    }

    #[test]
    fn audit_handles_extreme_i32_catalog_runtime_without_overflow() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("rt_overflow.db")).unwrap();
        let scoring = crate::engine::scoring::ScoringConfig::default();
        db.bulk_upsert_imdb_movies(
            &[ImdbMovieInput {
                imdb_id: "tt0103064".into(),
                title: "Terminator 2: Judgment Day".into(),
                original_title: None,
                year: Some(1991),
                runtime_min: Some(i32::MAX),
                genres: vec!["Action".into()],
                imdb_rating: 8.6,
                imdb_votes: 1_200_000,
            }],
            &scoring,
        )
        .unwrap();
        db.sync_arr_library(
            "radarr",
            &[ArrLibraryItem {
                imdb_id: Some("tt0103064".into()),
                tmdb_id: Some(280),
                arr_id: "1".into(),
                monitored: true,
                has_file: true,
                resolution: Some("1080p".into()),
                quality_name: Some("Bluray-1080p".into()),
                quality_rank: 60,
                file_runtime_min: Some(153),
                relative_path: Some("Terminator 2 (1991).mkv".into()),
                is_available: Some(true),
                ..Default::default()
            }],
        )
        .unwrap();

        let report = audit_library_transfers(
            &db,
            &TransferProfileMappings::default(),
            &HashMap::new(),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(report.total_owned_movies, 1);
    }

    #[test]
    fn edition_kind_display_names_and_token_parser_cover_all_cut_variants() {
        let all_kinds = [
            EditionKind::DirectorsCut,
            EditionKind::Extended,
            EditionKind::FinalCut,
            EditionKind::SpecialEdition,
            EditionKind::UltimateCut,
            EditionKind::AssemblyCut,
            EditionKind::UntitledCut,
            EditionKind::WholeBloodyAffair,
            EditionKind::Uncut,
            EditionKind::Redux,
            EditionKind::Theatrical,
            EditionKind::LoveConquersAll,
            EditionKind::Remake20,
            EditionKind::RRated,
            EditionKind::Anniversary20th,
            EditionKind::Censored,
            EditionKind::AlternateEnding,
        ];
        for k in all_kinds {
            assert!(!k.display_name().is_empty());
        }

        let token_cases = [
            (Some("DC"), None, EditionKind::DirectorsCut),
            (Some("SE"), None, EditionKind::SpecialEdition),
            (Some("Untitled"), None, EditionKind::UntitledCut),
            (
                None,
                Some("Brazil.1985.Love.Conquers.All.1080p.mkv"),
                EditionKind::LoveConquersAll,
            ),
            (
                None,
                Some("Alien.3.Assembly.Cut.1080p.mkv"),
                EditionKind::AssemblyCut,
            ),
            (
                None,
                Some("Blade.Runner.Final.Cut.2160p.mkv"),
                EditionKind::FinalCut,
            ),
            (
                None,
                Some("Watchmen.Ultimate.Cut.2160p.mkv"),
                EditionKind::UltimateCut,
            ),
            (
                None,
                Some("Apocalypse.Now.Redux.1080p.mkv"),
                EditionKind::Redux,
            ),
            (
                None,
                Some("The.Hateful.Eight.Roadshow.1080p.mkv"),
                EditionKind::Extended,
            ),
            (
                None,
                Some("Gravity.Diamond.Luxe.1080p.mkv"),
                EditionKind::SpecialEdition,
            ),
            (None, Some("Robocop.Uncut.2160p.mkv"), EditionKind::Uncut),
            (
                None,
                Some("Movie.20th.Anniversary.1080p.mkv"),
                EditionKind::Anniversary20th,
            ),
            (None, Some("Movie.R.Rated.1080p.mkv"), EditionKind::RRated),
            (
                None,
                Some("Kill.Bill.Whole.Bloody.Affair.1080p.mkv"),
                EditionKind::WholeBloodyAffair,
            ),
            (
                None,
                Some("Movie.Theatrical.1080p.mkv"),
                EditionKind::Theatrical,
            ),
        ];
        for (ed, path, expected) in token_cases {
            let detected = parse_edition_tokens(ed, path);
            assert!(
                detected.contains(&expected),
                "expected {expected:?} from ed={ed:?} path={path:?}, got {detected:?}"
            );
        }

        assert_eq!(
            normalize_edition_label("Director's Cut"),
            Some(EditionKind::DirectorsCut)
        );
        assert_eq!(
            normalize_edition_label("Final Cut"),
            Some(EditionKind::FinalCut)
        );
        assert_eq!(
            normalize_edition_label("Extended"),
            Some(EditionKind::Extended)
        );
        assert_eq!(
            normalize_edition_label("Special Edition"),
            Some(EditionKind::SpecialEdition)
        );
        assert_eq!(
            normalize_edition_label("Ultimate Cut"),
            Some(EditionKind::UltimateCut)
        );
        assert_eq!(
            normalize_edition_label("Assembly Cut"),
            Some(EditionKind::AssemblyCut)
        );
        assert_eq!(
            normalize_edition_label("Untitled Cut"),
            Some(EditionKind::UntitledCut)
        );
        assert_eq!(
            normalize_edition_label("The Whole Bloody Affair"),
            Some(EditionKind::WholeBloodyAffair)
        );
        assert_eq!(normalize_edition_label("Uncut"), Some(EditionKind::Uncut));
        assert_eq!(normalize_edition_label("Redux"), Some(EditionKind::Redux));
        assert_eq!(
            normalize_edition_label("Theatrical"),
            Some(EditionKind::Theatrical)
        );
        assert_eq!(normalize_edition_label("Unknown Random Cut"), None);
    }
}
