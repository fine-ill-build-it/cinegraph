// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Unified connector traits and clients for Radarr v3, Scryer GraphQL, Jellyfin, Plex, and Emby.

pub mod emby;
pub mod jellyfin;
pub mod plex;
pub mod radarr;
pub mod scryer;

use std::collections::HashMap;

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArrLibraryItem {
    pub imdb_id: Option<String>,
    pub tmdb_id: Option<i64>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub year: Option<i32>,
    pub arr_id: String,
    pub monitored: bool,
    pub has_file: bool,
    pub is_downloading: bool,
    /// `Some(true)` if released on digital/streaming or Blu-ray/physical; `Some(false)` if
    /// upcoming / TBA / announced / in-cinemas only; `None` if unknown (defaults to available).
    #[serde(default)]
    pub is_available: Option<bool>,
    #[serde(default)]
    pub release_status: Option<String>,
    #[serde(default)]
    pub home_release_date: Option<String>,
    pub resolution: Option<String>,
    #[serde(default)]
    pub quality_profile_id: Option<String>,
    #[serde(default)]
    pub quality_profile_name: Option<String>,
    #[serde(default)]
    pub file_edition: Option<String>,
    /// Actual media file duration in minutes parsed from Radarr `movieFile.mediaInfo.runTime`.
    #[serde(default)]
    pub file_runtime_min: Option<i32>,
    #[serde(default)]
    pub relative_path: Option<String>,
    #[serde(default)]
    pub size_on_disk_bytes: Option<i64>,
    #[serde(default)]
    pub quality_name: Option<String>,
    #[serde(default)]
    pub quality_rank: i32,
    #[serde(default)]
    pub hdr_format: Option<String>,
    #[serde(default)]
    pub audio_format: Option<String>,
    #[serde(default)]
    pub audio_languages: Vec<String>,
    #[serde(default)]
    pub subtitle_languages: Vec<String>,
    #[serde(default)]
    pub date_added: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JellyfinMovieState {
    pub imdb_id: Option<String>,
    pub tmdb_id: Option<i64>,
    pub jellyfin_id: String,
    pub watched: bool,
    pub play_count: i64,
    pub favorite: bool,
    pub tags: Vec<String>,
}

/// Unified movie state returned by Plex, Emby, and Jellyfin media servers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaServerMovieState {
    pub imdb_id: Option<String>,
    pub tmdb_id: Option<i64>,
    pub item_id: String,
    /// One of: "jellyfin", "plex", "emby"
    pub media_source: String,
    /// Pre-built validated http/https deep-link URL to play/open this title (optional for Jellyfin)
    pub media_url: Option<String>,
    pub watched: bool,
    pub play_count: i64,
    pub favorite: bool,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddMovieRequest {
    pub imdb_id: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub search_now: bool,
    /// Optional explicit Quality Profile ID overriding the connector's default profile
    /// (used when a Transfer & Edition Guide tier maps to a specific profile).
    #[serde(default)]
    pub quality_profile_override: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddMovieResponse {
    pub source: String,
    pub arr_id: String,
    pub title: String,
    pub monitored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_profile_name: Option<String>,
    #[serde(default)]
    pub profile_from_transfer_guide: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_edition: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArrReleaseCandidate {
    pub guid: String,
    pub indexer_id: i64,
    pub indexer: String,
    pub title: String,
    pub quality_name: String,
    pub resolution: Option<String>,
    pub quality_rank: i32,
    pub size_bytes: i64,
    pub protocol: String,
    pub seeders: Option<i64>,
    pub leechers: Option<i64>,
    pub age_days: Option<i64>,
    pub custom_format_score: i64,
    pub rejected: bool,
    pub rejections: Vec<String>,
    pub info_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectorHealth {
    pub source: String,
    pub ok: bool,
    pub version: Option<String>,
    pub message: String,
}

/// Unified movie library & acquisition client implemented by both Radarr (REST v3)
/// and Scryer (GraphQL).
#[async_trait]
pub trait ArrClient: Send + Sync {
    fn source_name(&self) -> &'static str;

    async fn health_check(&self) -> Result<ConnectorHealth>;

    /// Fetches all movies in the library merged with active queue/downloading state.
    async fn fetch_library(&self) -> Result<Vec<ArrLibraryItem>>;

    /// Adds a movie to the *arr library and optionally triggers an immediate search.
    async fn add_movie(&self, req: &AddMovieRequest) -> Result<AddMovieResponse>;

    /// Safely updates ONLY the assigned Quality Profile for an existing movie in the *arr instance.
    async fn update_quality_profile(&self, arr_id: &str, profile_id: &str) -> Result<()>;

    /// Safely updates ONLY the monitored flag for an existing movie in the *arr instance.
    async fn set_monitored(&self, arr_id: &str, monitored: bool) -> Result<()>;

    /// Triggers an immediate release search for the given *arr movie IDs (opt-in after profile switch).
    async fn trigger_movies_search(&self, arr_ids: &[String]) -> Result<()>;

    /// Explicitly removes an existing movie file in the *arr instance (uses Radarr's Recycle Bin if
    /// configured). Returns `Ok(true)` if a file was deleted, `Ok(false)` if no file existed.
    async fn delete_movie_file(&self, arr_id: &str) -> Result<bool>;

    /// Queries configured indexers in the *arr instance for live release candidates for a movie
    /// (used for interactive edition switching, e.g. Director's Cut / Special Edition).
    async fn fetch_releases(&self, arr_id: &str) -> Result<Vec<ArrReleaseCandidate>>;

    /// Grabs a specific release candidate by `(guid, indexer_id)` directly into the *arr download queue.
    async fn grab_release(&self, guid: &str, indexer_id: i64) -> Result<()>;

    /// Fetches fresh metadata/file state from the *arr instance for ONLY the specified movie IDs
    /// so CineGraph can rescan targeted titles into SQLite without a full library sync.
    async fn fetch_movies_by_ids(
        &self,
        arr_ids: &[String],
        profile_names: &HashMap<String, String>,
    ) -> Result<Vec<ArrLibraryItem>>;
}

/// Deterministic integer quality tier for strict sorting in SQLite:
/// `Remux-2160p=100`, `Bluray-2160p=90`, `WEBDL-2160p=80`, `WEBRip-2160p=75`, `HDTV-2160p=70`,
/// `Remux-1080p=65`, `Bluray-1080p=60`, `WEBDL-1080p=50`, `WEBRip-1080p=45`, `HDTV-1080p=40`,
/// `Bluray-720p=30`, `WEBDL-720p=25`, `WEBRip-720p=20`, `SD/DVD=10`, `None/Missing=0`.
pub fn compute_quality_rank(quality_name: Option<&str>, resolution: Option<&str>) -> i32 {
    let q = quality_name.unwrap_or("").trim().to_ascii_lowercase();
    let r = resolution.unwrap_or("").trim().to_ascii_lowercase();
    let combined = format!("{q} {r}");
    if combined.trim().is_empty() {
        return 0;
    }

    let is_2160 = combined.contains("2160") || combined.contains("4k") || combined.contains("uhd");
    let is_1080 = !is_2160 && combined.contains("1080");
    let is_720 = !is_2160 && !is_1080 && combined.contains("720");

    let is_remux = combined.contains("remux");
    let is_bluray = !is_remux
        && (combined.contains("bluray")
            || combined.contains("blu-ray")
            || combined.contains("brrip")
            || combined.contains("bdrip"));
    let is_webdl = combined.contains("webdl") || combined.contains("web-dl");
    let is_webrip = !is_webdl && (combined.contains("webrip") || combined.contains("web-rip"));
    let is_hdtv = combined.contains("hdtv");

    if is_2160 {
        if is_remux {
            100
        } else if is_bluray {
            90
        } else if is_webdl {
            80
        } else if is_webrip {
            75
        } else if is_hdtv {
            70
        } else {
            85
        }
    } else if is_1080 {
        if is_remux {
            65
        } else if is_bluray {
            60
        } else if is_webdl {
            50
        } else if is_webrip {
            45
        } else if is_hdtv {
            40
        } else {
            55
        }
    } else if is_720 {
        if is_bluray || is_remux {
            30
        } else if is_webdl {
            25
        } else if is_webrip {
            20
        } else {
            15
        }
    } else {
        10
    }
}

/// Normalizes HDR format from Radarr `mediaInfo.videoDynamicRangeType` / `videoDynamicRange` (with filename fallback).
pub fn normalize_hdr_format(
    dynamic_range_type: Option<&str>,
    dynamic_range: Option<&str>,
    relative_path: Option<&str>,
) -> Option<String> {
    let drt = dynamic_range_type.unwrap_or("").trim().to_ascii_lowercase();
    let dr = dynamic_range.unwrap_or("").trim().to_ascii_lowercase();
    let combined = format!("{drt} {dr}");

    if combined.contains("dv") || combined.contains("dolby vision") {
        return Some("DV".to_string());
    }
    if combined.contains("hdr10plus") || combined.contains("hdr10+") {
        return Some("HDR10+".to_string());
    }
    if combined.contains("hlg") {
        return Some("HLG".to_string());
    }
    if combined.contains("hdr") || combined.contains("pq") {
        return Some("HDR10".to_string());
    }
    if dr == "sdr" || drt == "sdr" {
        return Some("SDR".to_string());
    }
    if let Some(path) = relative_path {
        let lower = path.to_ascii_lowercase();
        if lower.contains(".dv.")
            || lower.contains(" dovi ")
            || lower.contains("[dv")
            || lower.contains("dolby.vision")
        {
            return Some("DV".to_string());
        }
        if lower.contains("hdr10+") || lower.contains("hdr10plus") {
            return Some("HDR10+".to_string());
        }
        if lower.contains(".hdr.") || lower.contains("hdr10") || lower.contains("[hdr") {
            return Some("HDR10".to_string());
        }
    }
    if !drt.is_empty() || !dr.is_empty() {
        return Some("SDR".to_string());
    }
    None
}

/// Normalizes audio format from Radarr `mediaInfo.audioCodec` / `audioAdditionalFeatures` (with filename fallback).
pub fn normalize_audio_format(
    audio_codec: Option<&str>,
    additional_features: Option<&str>,
    relative_path: Option<&str>,
) -> Option<String> {
    let codec = audio_codec.unwrap_or("").trim().to_ascii_lowercase();
    let extra = additional_features
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let combined = format!("{codec} {extra}");

    if combined.contains("atmos") {
        return Some("Atmos".to_string());
    }
    if combined.contains("dts:x") || combined.contains("dts-x") || combined.contains("dtsx") {
        return Some("DTS:X".to_string());
    }
    if combined.contains("truehd") {
        return Some("TrueHD".to_string());
    }
    if combined.contains("dts-hd ma")
        || combined.contains("dts-hd.ma")
        || combined.contains("dtshd")
    {
        return Some("DTS-HD MA".to_string());
    }
    if combined.contains("dts") {
        return Some("DTS".to_string());
    }
    if combined.contains("eac3")
        || combined.contains("ddp")
        || combined.contains("dd+")
        || combined.contains("e-ac-3")
    {
        return Some("EAC3".to_string());
    }
    if combined.contains("ac3") || combined.contains("ac-3") || combined.contains("dd5") {
        return Some("AC3".to_string());
    }
    if combined.contains("flac") {
        return Some("FLAC".to_string());
    }
    if combined.contains("pcm") || combined.contains("lpcm") {
        return Some("PCM".to_string());
    }
    if combined.contains("aac") {
        return Some("AAC".to_string());
    }
    if combined.contains("opus") {
        return Some("Opus".to_string());
    }
    if let Some(path) = relative_path {
        let lower = path.to_ascii_lowercase();
        if lower.contains("atmos") {
            return Some("Atmos".to_string());
        }
        if lower.contains("dts-x") || lower.contains("dts:x") {
            return Some("DTS:X".to_string());
        }
        if lower.contains("truehd") {
            return Some("TrueHD".to_string());
        }
        if lower.contains("dts-hd") {
            return Some("DTS-HD MA".to_string());
        }
    }
    None
}

/// Normalizes a Radarr `mediaInfo.audioLanguages` or `mediaInfo.subtitles` string
/// (e.g. `"eng / jpn"`, `"English / French"`, `"en, de"`) into deduplicated ISO-639-1
/// two-letter codes matching TMDB's `movies.original_lang`.
pub fn normalize_language_list(raw: Option<&str>) -> Vec<String> {
    let Some(text) = raw else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for token in text.split(['/', ',', ';', '|', '+']) {
        let cleaned = token
            .trim()
            .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != ' ')
            .to_ascii_lowercase();
        if cleaned.is_empty() {
            continue;
        }
        // Strip regional subtags like "en-us" or "zh-cn" or parenthetical descriptors
        let primary = cleaned
            .split(['-', '_', '(', '['])
            .next()
            .unwrap_or("")
            .trim();
        let Some(code) = map_language_token_to_iso639_1(primary) else {
            continue;
        };
        if !out.iter().any(|existing: &String| existing == code) {
            out.push(code.to_string());
        }
    }
    out
}

fn map_language_token_to_iso639_1(token: &str) -> Option<&'static str> {
    match token {
        "" | "und" | "unk" | "unknown" | "none" | "n/a" | "mul" | "zxx" | "mis" => None,
        "en" | "eng" | "english" => Some("en"),
        "ja" | "jpn" | "jap" | "japanese" => Some("ja"),
        "fr" | "fra" | "fre" | "french" => Some("fr"),
        "de" | "deu" | "ger" | "german" => Some("de"),
        "es" | "spa" | "spanish" | "castilian" => Some("es"),
        "it" | "ita" | "italian" => Some("it"),
        "ko" | "kor" | "korean" => Some("ko"),
        "zh" | "zho" | "chi" | "cmn" | "yue" | "chinese" | "mandarin" | "cantonese" => Some("zh"),
        "cn" => Some("zh"),
        "ru" | "rus" | "russian" => Some("ru"),
        "pt" | "por" | "portuguese" => Some("pt"),
        "sv" | "swe" | "swedish" => Some("sv"),
        "da" | "dan" | "danish" => Some("da"),
        "no" | "nor" | "nob" | "nno" | "norwegian" => Some("no"),
        "fi" | "fin" | "finnish" => Some("fi"),
        "is" | "isl" | "ice" | "icelandic" => Some("is"),
        "pl" | "pol" | "polish" => Some("pl"),
        "nl" | "nld" | "dut" | "dutch" | "flemish" => Some("nl"),
        "hi" | "hin" | "hindi" => Some("hi"),
        "ta" | "tam" | "tamil" => Some("ta"),
        "te" | "tel" | "telugu" => Some("te"),
        "ml" | "mal" | "malayalam" => Some("ml"),
        "bn" | "ben" | "bengali" => Some("bn"),
        "ar" | "ara" | "arabic" => Some("ar"),
        "tr" | "tur" | "turkish" => Some("tr"),
        "th" | "tha" | "thai" => Some("th"),
        "fa" | "fas" | "per" | "persian" | "farsi" => Some("fa"),
        "cs" | "ces" | "cze" | "czech" => Some("cs"),
        "sk" | "slk" | "slo" | "slovak" => Some("sk"),
        "hu" | "hun" | "hungarian" => Some("hu"),
        "el" | "ell" | "gre" | "greek" => Some("el"),
        "he" | "heb" | "iw" | "hebrew" => Some("he"),
        "id" | "ind" | "indonesian" => Some("id"),
        "vi" | "vie" | "vietnamese" => Some("vi"),
        "uk" | "ukr" | "ukrainian" => Some("uk"),
        "ro" | "ron" | "rum" | "romanian" => Some("ro"),
        "bg" | "bul" | "bulgarian" => Some("bg"),
        "hr" | "hrv" | "croatian" => Some("hr"),
        "sr" | "srp" | "serbian" => Some("sr"),
        "bs" | "bos" | "bosnian" => Some("bs"),
        "sl" | "slv" | "slovenian" => Some("sl"),
        "et" | "est" | "estonian" => Some("et"),
        "lv" | "lav" | "latvian" => Some("lv"),
        "lt" | "lit" | "lithuanian" => Some("lt"),
        "ca" | "cat" | "catalan" => Some("ca"),
        "eu" | "eus" | "baq" | "basque" => Some("eu"),
        "gl" | "glg" | "galician" => Some("gl"),
        "tl" | "tgl" | "fil" | "tagalog" | "filipino" => Some("tl"),
        "ms" | "msa" | "may" | "malay" => Some("ms"),
        "ur" | "urd" | "urdu" => Some("ur"),
        "af" | "afr" | "afrikaans" => Some("af"),
        "la" | "lat" | "latin" => Some("la"),
        _ => None,
    }
}

/// Percent-encodes an untrusted identifier for safe interpolation into a URL path segment.
pub(crate) fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Builds a validated http/https direct link to a movie inside Radarr or Scryer UI.
pub fn build_arr_web_url(
    arr_source: Option<&str>,
    arr_id: Option<&str>,
    tmdb_id: Option<i64>,
    imdb_id: &str,
    radarr_url: Option<&str>,
    scryer_url: Option<&str>,
) -> Option<String> {
    let valid_base = |raw: Option<&str>| -> Option<String> {
        let u = raw?.trim().trim_end_matches('/');
        if crate::config::is_valid_http_url(u) {
            Some(u.to_string())
        } else {
            None
        }
    };
    match arr_source {
        Some("radarr") => {
            let base = valid_base(radarr_url)?;
            if let Some(tid) = tmdb_id.filter(|&id| id > 0) {
                Some(format!("{base}/movie/{tid}"))
            } else {
                let valid_imdb = crate::db::library::parse_valid_imdb_id(imdb_id)?;
                Some(format!("{base}/movie/{valid_imdb}"))
            }
        }
        Some("scryer") => {
            let raw_base = valid_base(scryer_url)?;
            let base = raw_base.strip_suffix("/graphql").unwrap_or(&raw_base);
            if let Some(aid) = arr_id.map(str::trim).filter(|s| !s.is_empty()) {
                let encoded = encode_uri_component(aid);
                Some(format!("{base}/movies/{encoded}"))
            } else {
                Some(base.to_string())
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_rank_tiers_are_strictly_ordered() {
        let remux_4k = compute_quality_rank(Some("Remux-2160p"), Some("2160p"));
        let bluray_4k = compute_quality_rank(Some("Bluray-2160p"), Some("2160p"));
        let webdl_4k = compute_quality_rank(Some("WEBDL-2160p"), Some("2160p"));
        let remux_1080 = compute_quality_rank(Some("Remux-1080p"), Some("1080p"));
        let bluray_1080 = compute_quality_rank(Some("Bluray-1080p"), Some("1080p"));
        let webdl_1080 = compute_quality_rank(Some("WEBDL-1080p"), Some("1080p"));
        let webrip_1080 = compute_quality_rank(Some("WEBRip-1080p"), Some("1080p"));
        let bluray_720 = compute_quality_rank(Some("Bluray-720p"), Some("720p"));
        let dvd = compute_quality_rank(Some("DVD"), Some("480p"));
        let missing = compute_quality_rank(None, None);

        assert_eq!(remux_4k, 100);
        assert_eq!(bluray_4k, 90);
        assert_eq!(webdl_4k, 80);
        assert_eq!(remux_1080, 65);
        assert_eq!(bluray_1080, 60);
        assert_eq!(webdl_1080, 50);
        assert_eq!(webrip_1080, 45);
        assert_eq!(bluray_720, 30);
        assert_eq!(dvd, 10);
        assert_eq!(missing, 0);
        assert!(remux_4k > bluray_4k && bluray_4k > webdl_4k && webdl_4k > remux_1080);
        assert!(remux_1080 > bluray_1080 && bluray_1080 > webdl_1080 && webdl_1080 > webrip_1080);
        assert!(webrip_1080 > bluray_720 && bluray_720 > dvd && dvd > missing);
    }

    #[test]
    fn hdr_and_audio_normalizers_detect_media_info_and_filename_tokens() {
        assert_eq!(
            normalize_hdr_format(Some("HDR"), Some("DV HDR10"), None).as_deref(),
            Some("DV")
        );
        assert_eq!(
            normalize_hdr_format(Some("HDR"), Some("HDR10Plus"), None).as_deref(),
            Some("HDR10+")
        );
        assert_eq!(
            normalize_hdr_format(Some("HDR"), Some("HDR10"), None).as_deref(),
            Some("HDR10")
        );
        assert_eq!(
            normalize_hdr_format(Some("SDR"), None, Some("Movie.1080p.mkv")).as_deref(),
            Some("SDR")
        );
        assert_eq!(
            normalize_audio_format(Some("TrueHD"), Some("Atmos"), None).as_deref(),
            Some("Atmos")
        );
        assert_eq!(
            normalize_audio_format(Some("DTS-HD MA"), None, None).as_deref(),
            Some("DTS-HD MA")
        );
        assert_eq!(
            normalize_audio_format(None, None, Some("Dune.2160p.TrueHD.Atmos.mkv")).as_deref(),
            Some("Atmos")
        );
    }

    #[test]
    fn language_normalizer_and_arr_url_builder_work_cleanly() {
        assert_eq!(
            normalize_language_list(Some("eng / jpn / und / English")),
            vec!["en", "ja"]
        );
        assert_eq!(
            normalize_language_list(Some("French, German; Mandarin / unknown")),
            vec!["fr", "de", "zh"]
        );
        assert_eq!(
            build_arr_web_url(
                Some("radarr"),
                Some("42"),
                Some(603),
                "tt0133093",
                Some("https://radarr.lab.local/"),
                None,
            )
            .as_deref(),
            Some("https://radarr.lab.local/movie/603")
        );
        assert_eq!(
            build_arr_web_url(
                Some("scryer"),
                Some("mv-7"),
                None,
                "tt0133093",
                None,
                Some("https://scryer.lab.local/graphql"),
            )
            .as_deref(),
            Some("https://scryer.lab.local/movies/mv-7")
        );
        // Untrusted Scryer IDs must be percent-encoded (no traversal/query injection)
        assert_eq!(
            build_arr_web_url(
                Some("scryer"),
                Some("../../logout?next=evil#x"),
                None,
                "tt0133093",
                None,
                Some("https://scryer.lab.local/graphql"),
            )
            .as_deref(),
            Some("https://scryer.lab.local/movies/..%2F..%2Flogout%3Fnext%3Devil%23x")
        );
        // Invalid imdb_id or invalid base URL must return None
        assert!(
            build_arr_web_url(
                Some("radarr"),
                Some("42"),
                None,
                "../evil",
                Some("https://radarr.lab.local"),
                None,
            )
            .is_none()
        );
        assert!(
            build_arr_web_url(
                Some("radarr"),
                Some("42"),
                Some(603),
                "tt0133093",
                Some("javascript:alert(1)"),
                None,
            )
            .is_none()
        );
    }

    #[test]
    fn language_iso_normalizer_and_quality_rank_cover_all_world_languages_and_tiers() {
        let cases = [
            ("english", Some("en")),
            ("japanese", Some("ja")),
            ("french", Some("fr")),
            ("german", Some("de")),
            ("spanish", Some("es")),
            ("italian", Some("it")),
            ("korean", Some("ko")),
            ("mandarin", Some("zh")),
            ("cn", Some("zh")),
            ("russian", Some("ru")),
            ("portuguese", Some("pt")),
            ("swedish", Some("sv")),
            ("danish", Some("da")),
            ("norwegian", Some("no")),
            ("finnish", Some("fi")),
            ("icelandic", Some("is")),
            ("polish", Some("pl")),
            ("dutch", Some("nl")),
            ("hindi", Some("hi")),
            ("tamil", Some("ta")),
            ("telugu", Some("te")),
            ("malayalam", Some("ml")),
            ("bengali", Some("bn")),
            ("arabic", Some("ar")),
            ("turkish", Some("tr")),
            ("thai", Some("th")),
            ("farsi", Some("fa")),
            ("czech", Some("cs")),
            ("slovak", Some("sk")),
            ("hungarian", Some("hu")),
            ("greek", Some("el")),
            ("hebrew", Some("he")),
            ("indonesian", Some("id")),
            ("vietnamese", Some("vi")),
            ("ukrainian", Some("uk")),
            ("romanian", Some("ro")),
            ("bulgarian", Some("bg")),
            ("croatian", Some("hr")),
            ("serbian", Some("sr")),
            ("bosnian", Some("bs")),
            ("slovenian", Some("sl")),
            ("estonian", Some("et")),
            ("latvian", Some("lv")),
            ("lithuanian", Some("lt")),
            ("catalan", Some("ca")),
            ("basque", Some("eu")),
            ("galician", Some("gl")),
            ("filipino", Some("tl")),
            ("malay", Some("ms")),
            ("urdu", Some("ur")),
            ("afrikaans", Some("af")),
            ("latin", Some("la")),
            ("und", None),
            ("xyz_unknown", None),
        ];
        for (raw, expected) in cases {
            assert_eq!(map_language_token_to_iso639_1(raw), expected, "token={raw}");
        }

        // Exercise remaining compute_quality_rank tiers & HDR/audio tokens
        assert_eq!(
            compute_quality_rank(Some("WEBRip-2160p"), Some("2160p")),
            75
        );
        assert_eq!(compute_quality_rank(Some("HDTV-2160p"), Some("2160p")), 70);
        assert_eq!(
            compute_quality_rank(Some("WEBRip-1080p"), Some("1080p")),
            45
        );
        assert_eq!(compute_quality_rank(Some("HDTV-1080p"), Some("1080p")), 40);
        assert_eq!(compute_quality_rank(Some("WEBDL-720p"), Some("720p")), 25);
        assert_eq!(compute_quality_rank(Some("WEBRip-720p"), Some("720p")), 20);
        assert_eq!(compute_quality_rank(Some("HDTV-720p"), Some("720p")), 15);
        assert_eq!(compute_quality_rank(Some("SDTV"), Some("480p")), 10);
        assert_eq!(compute_quality_rank(None, Some("2160p")), 85);
        assert_eq!(compute_quality_rank(None, Some("1080p")), 55);
        assert_eq!(compute_quality_rank(None, Some("720p")), 15);
        assert_eq!(compute_quality_rank(None, Some("480p")), 10);
        assert_eq!(compute_quality_rank(None, None), 0);

        assert_eq!(
            normalize_hdr_format(Some("HDR10Plus"), None, None).as_deref(),
            Some("HDR10+")
        );
        assert_eq!(
            normalize_hdr_format(Some("HLG"), None, None).as_deref(),
            Some("HLG")
        );
        assert_eq!(
            normalize_hdr_format(None, None, Some("Movie.2160p.DV.mkv")).as_deref(),
            Some("DV")
        );
        assert_eq!(
            normalize_hdr_format(None, None, Some("Movie.2160p.HDR10.mkv")).as_deref(),
            Some("HDR10")
        );
        assert_eq!(
            normalize_hdr_format(None, Some("SDR"), None).as_deref(),
            Some("SDR")
        );
        assert_eq!(
            normalize_audio_format(Some("TrueHD"), None, None).as_deref(),
            Some("TrueHD")
        );
        assert_eq!(
            normalize_audio_format(Some("DTS-HD MA"), None, None).as_deref(),
            Some("DTS-HD MA")
        );
        assert_eq!(
            normalize_audio_format(Some("DTS:X"), None, None).as_deref(),
            Some("DTS:X")
        );
        assert_eq!(
            normalize_audio_format(Some("EAC3"), None, None).as_deref(),
            Some("EAC3")
        );
        assert_eq!(
            normalize_audio_format(Some("AC3"), None, None).as_deref(),
            Some("AC3")
        );
        assert_eq!(
            normalize_audio_format(Some("AAC"), None, None).as_deref(),
            Some("AAC")
        );
        assert_eq!(
            normalize_audio_format(Some("FLAC"), None, None).as_deref(),
            Some("FLAC")
        );
    }
}
