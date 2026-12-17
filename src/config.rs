// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Application configuration, environment overrides, URL validation, and redacted secret handling.

use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::engine::scoring::ScoringConfig;
use crate::engine::transfers::TransferProfileMappings;

/// Redacted wrapper for secret credentials: never prints plaintext in Debug/Display
/// and does not implement Serialize.
#[derive(Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn expose(&self) -> &str {
        self.0.trim()
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            f.write_str("\"<empty>\"")
        } else {
            f.write_str("\"[REDACTED]\"")
        }
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct AppConfig {
    pub server: ServerConfig,
    pub imdb: ImdbConfig,
    pub scoring: ScoringConfig,
    pub tmdb: TmdbConfig,
    pub omdb: OmdbConfig,
    pub radarr: RadarrConfig,
    pub scryer: ScryerConfig,
    pub jellyfin: JellyfinConfig,
    pub plex: PlexConfig,
    pub emby: EmbyConfig,
    pub transfers: TransfersConfig,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct TransfersConfig {
    /// Optional remote JSON URL for syncing community transfer guides (must be public http/https)
    pub remote_url: String,
    /// Optional mapping from Transfer Guide video tiers to Radarr/Scryer quality profile IDs
    pub profile_mappings: TransferProfileMappings,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub db_path: PathBuf,
    /// Optional directory for drop-in community/personal JSON canon packs
    pub canons_dir: Option<PathBuf>,
    /// Explicit CORS allowed origins; empty means same-origin only in release builds
    pub cors_allowed_origins: Vec<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 7424,
            db_path: PathBuf::from("data/cinegraph.db"),
            canons_dir: Some(PathBuf::from("canons")),
            cors_allowed_origins: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ImdbConfig {
    pub base_url: String,
    pub min_votes: i64,
    pub include_adult: bool,
}

impl Default for ImdbConfig {
    fn default() -> Self {
        Self {
            base_url: "https://datasets.imdbws.com".to_string(),
            min_votes: 500,
            include_adult: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct TmdbConfig {
    pub api_key: SecretString,
    /// Minimum delay between TMDB requests in milliseconds (default 260ms ~= 3.8 req/s)
    pub rate_limit_ms: u64,
    /// Enable higher throughput / unlimited catalog batching for paid/commercial TMDB plans
    pub paid: bool,
}

impl Default for TmdbConfig {
    fn default() -> Self {
        Self {
            api_key: SecretString::default(),
            rate_limit_ms: 260,
            paid: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct OmdbConfig {
    pub api_key: SecretString,
    /// Minimum delay between OMDb requests in milliseconds
    pub rate_limit_ms: u64,
    /// Re-fetch cached OMDb scores for recent releases (<2 yr old) older than this many days
    pub recent_refresh_days: i64,
    /// Bypass the 900/day free-tier cap and enable high-concurrency full-library enrichment for Patreon/paid OMDb keys
    pub paid: bool,
}

impl Default for OmdbConfig {
    fn default() -> Self {
        Self {
            api_key: SecretString::default(),
            rate_limit_ms: 250,
            recent_refresh_days: 30,
            paid: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct RadarrConfig {
    pub enabled: bool,
    pub url: String,
    pub api_key: SecretString,
    pub quality_profile_id: i64,
    pub root_folder_path: String,
}

impl Default for RadarrConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            url: String::new(),
            api_key: SecretString::default(),
            quality_profile_id: 1,
            root_folder_path: "/movies".to_string(),
        }
    }
}

impl RadarrConfig {
    pub fn is_configured(&self) -> bool {
        self.enabled && is_valid_http_url(&self.url) && !self.api_key.is_empty()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ScryerConfig {
    pub enabled: bool,
    pub url: String,
    pub api_key: SecretString,
    pub quality_profile_id: String,
    pub root_folder_path: String,
}

impl Default for ScryerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            url: String::new(),
            api_key: SecretString::default(),
            quality_profile_id: "1080p".to_string(),
            root_folder_path: "/movies".to_string(),
        }
    }
}

impl ScryerConfig {
    pub fn is_configured(&self) -> bool {
        self.enabled && is_valid_http_url(&self.url)
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct JellyfinConfig {
    pub enabled: bool,
    pub url: String,
    pub api_key: SecretString,
    pub user_id: String,
    pub public_url: String,
}

impl JellyfinConfig {
    pub fn is_configured(&self) -> bool {
        self.enabled && is_valid_http_url(&self.url) && !self.api_key.is_empty()
    }

    /// Returns the validated public base URL (http/https only) for deep links, or `None`.
    pub fn effective_public_url(&self) -> Option<String> {
        let candidate = if !self.public_url.trim().is_empty() {
            self.public_url.trim()
        } else {
            self.url.trim()
        };
        if is_valid_http_url(candidate) {
            Some(candidate.trim_end_matches('/').to_string())
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct PlexConfig {
    pub enabled: bool,
    pub url: String,
    pub token: SecretString,
    pub public_url: String,
    pub section_ids: Vec<String>,
}

impl PlexConfig {
    pub fn is_configured(&self) -> bool {
        self.enabled && is_valid_http_url(&self.url) && !self.token.is_empty()
    }

    pub fn effective_public_url(&self) -> Option<String> {
        let candidate = self.public_url.trim();
        if !candidate.is_empty() && is_valid_http_url(candidate) {
            Some(candidate.trim_end_matches('/').to_string())
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct EmbyConfig {
    pub enabled: bool,
    pub url: String,
    pub api_key: SecretString,
    pub user_id: String,
    pub public_url: String,
}

impl EmbyConfig {
    pub fn is_configured(&self) -> bool {
        self.enabled && is_valid_http_url(&self.url) && !self.api_key.is_empty()
    }

    pub fn effective_public_url(&self) -> Option<String> {
        let candidate = if !self.public_url.trim().is_empty() {
            self.public_url.trim()
        } else {
            self.url.trim()
        };
        if is_valid_http_url(candidate) {
            Some(candidate.trim_end_matches('/').to_string())
        } else {
            None
        }
    }
}

/// Safe public view of connector and scoring configuration (zero secrets exposed).
#[derive(Debug, Clone, Serialize)]
pub struct PublicStatusConfig {
    pub imdb_min_votes: i64,
    pub scoring: ScoringConfig,
    pub radarr: RadarrPublicStatus,
    pub scryer: ScryerPublicStatus,
    pub jellyfin: JellyfinPublicStatus,
    pub plex: PlexPublicStatus,
    pub emby: EmbyPublicStatus,
    pub tmdb_configured: bool,
    pub tmdb_paid: bool,
    pub omdb_configured: bool,
    pub omdb_paid: bool,
    pub transfers: TransfersConfig,
}

#[derive(Debug, Clone, Serialize)]
pub struct RadarrPublicStatus {
    pub enabled: bool,
    pub configured: bool,
    pub url: String,
    pub quality_profile_id: i64,
    pub root_folder_path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScryerPublicStatus {
    pub enabled: bool,
    pub configured: bool,
    pub url: String,
    pub quality_profile_id: String,
    pub root_folder_path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct JellyfinPublicStatus {
    pub enabled: bool,
    pub configured: bool,
    pub url: String,
    pub public_url: String,
    pub user_id_configured: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlexPublicStatus {
    pub enabled: bool,
    pub configured: bool,
    pub url: String,
    pub public_url: String,
    pub section_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EmbyPublicStatus {
    pub enabled: bool,
    pub configured: bool,
    pub url: String,
    pub public_url: String,
    pub user_id_configured: bool,
}

/// Validates that a URL uses http/https and has a host.
pub fn is_valid_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    Url::parse(trimmed)
        .map(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        .unwrap_or(false)
}

/// Checks whether a host belongs to Untangled (`movies.slidebean.com`), which CineGraph must never contact.
pub fn is_forbidden_untangled_host(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    h == "movies.slidebean.com" || h.ends_with(".movies.slidebean.com")
}

/// Validates an http/https URL, rejects embedded credentials, and optionally forbids Untangled.
pub fn validate_http_url(field: &str, raw: &str, forbid_untangled: bool) -> Result<Url> {
    let trimmed = raw.trim();
    let parsed =
        Url::parse(trimmed).with_context(|| format!("{field} must be a valid http/https URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("{field} must use http:// or https:// scheme");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("{field} must not contain embedded username or password credentials");
    }
    let Some(host) = parsed.host_str() else {
        bail!("{field} must include a hostname");
    };
    if forbid_untangled && is_forbidden_untangled_host(host) {
        bail!("{field} must never target Untangled (movies.slidebean.com)");
    }
    Ok(parsed)
}

/// Extracts normalized `(scheme, host, effective_port)` for origin equality checks.
pub fn url_origin_key(raw: &str) -> Option<(String, String, u16)> {
    let parsed = Url::parse(raw.trim()).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let port = parsed.port_or_known_default()?;
    Some((parsed.scheme().to_ascii_lowercase(), host, port))
}

impl AppConfig {
    pub fn resolve_path(explicit_path: Option<&Path>) -> PathBuf {
        let env_path = env::var("CINEGRAPH_CONFIG").ok().map(PathBuf::from);
        explicit_path
            .map(Path::to_path_buf)
            .or(env_path)
            .unwrap_or_else(|| PathBuf::from("config.toml"))
    }

    /// Loads strictly the on-disk TOML config without applying environment overrides.
    pub fn load_file_only(path: &Path) -> Result<Self> {
        if path.is_file() {
            let raw = fs::read_to_string(path)
                .with_context(|| format!("failed to read config file {}", path.display()))?;
            toml::from_str::<AppConfig>(&raw)
                .with_context(|| format!("failed to parse TOML in {}", path.display()))
        } else {
            Ok(AppConfig::default())
        }
    }

    pub fn load(explicit_path: Option<&Path>) -> Result<Self> {
        let config_path = Self::resolve_path(explicit_path);
        let mut cfg = Self::load_file_only(&config_path)?;
        cfg.apply_env_overrides()?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Checks whether the parent directory of `path` supports atomic temp-file creation & rename.
    pub fn is_path_writable(path: &Path) -> bool {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if !parent.is_dir() {
            return false;
        }
        let probe = parent.join(format!(".cinegraph-write-probe-{}", Uuid::new_v4()));
        match fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&probe)
        {
            Ok(_) => {
                let _ = fs::remove_file(&probe);
                true
            }
            Err(_) => false,
        }
    }

    /// Atomically persists the validated configuration to `path` using a unique `O_CREAT|O_EXCL`
    /// sibling temp file (`0600` on Unix) and cleans up on any error.
    pub fn save_to_file(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create config directory {}", parent.display()))?;

        let persisted = PersistAppConfig::from(self);
        let serialized =
            toml::to_string_pretty(&persisted).context("failed to serialize config.toml")?;
        let header = "# CineGraph configuration (managed via Setup Wizard / manual edits)\n# Keep this file private — it contains API credentials.\n\n";
        let full_body = format!("{header}{serialized}");

        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config.toml");
        let tmp_path = parent.join(format!(".{file_name}.tmp.{}", Uuid::new_v4()));

        let write_result: Result<()> = (|| {
            #[cfg(unix)]
            {
                use std::io::Write;
                use std::os::unix::fs::OpenOptionsExt;
                // O_CREAT | O_EXCL (create_new) atomically refuses to follow symlinks and enforces 0600 mode
                let mut file = fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(&tmp_path)
                    .with_context(|| {
                        format!("failed to open temp config {}", tmp_path.display())
                    })?;
                file.write_all(full_body.as_bytes())?;
                file.sync_all()?;
            }
            #[cfg(not(unix))]
            {
                use std::io::Write;
                let mut file = fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&tmp_path)
                    .with_context(|| {
                        format!("failed to open temp config {}", tmp_path.display())
                    })?;
                file.write_all(full_body.as_bytes())?;
                file.sync_all()?;
            }
            fs::rename(&tmp_path, path)
                .with_context(|| format!("failed to persist config to {}", path.display()))?;
            Ok(())
        })();

        if write_result.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        write_result
    }

    pub fn validate(&self) -> Result<()> {
        validate_http_url("imdb.base_url", &self.imdb.base_url, true)?;
        if self.imdb.min_votes < 0 {
            bail!("imdb.min_votes must be >= 0");
        }
        if !self.radarr.url.trim().is_empty() {
            validate_http_url("radarr.url", &self.radarr.url, true)?;
        } else if self.radarr.enabled {
            bail!("radarr.url is required when Radarr is enabled");
        }
        if !self.scryer.url.trim().is_empty() {
            validate_http_url("scryer.url", &self.scryer.url, true)?;
        } else if self.scryer.enabled {
            bail!("scryer.url is required when Scryer is enabled");
        }
        if !self.jellyfin.url.trim().is_empty() {
            validate_http_url("jellyfin.url", &self.jellyfin.url, true)?;
        } else if self.jellyfin.enabled {
            bail!("jellyfin.url is required when Jellyfin is enabled");
        }
        if !self.jellyfin.public_url.trim().is_empty() {
            validate_http_url("jellyfin.public_url", &self.jellyfin.public_url, true)?;
        }
        if !self.plex.url.trim().is_empty() {
            validate_http_url("plex.url", &self.plex.url, true)?;
        } else if self.plex.enabled {
            bail!("plex.url is required when Plex is enabled");
        }
        if !self.plex.public_url.trim().is_empty() {
            validate_http_url("plex.public_url", &self.plex.public_url, true)?;
        }
        if !self.emby.url.trim().is_empty() {
            validate_http_url("emby.url", &self.emby.url, true)?;
        } else if self.emby.enabled {
            bail!("emby.url is required when Emby is enabled");
        }
        if !self.emby.public_url.trim().is_empty() {
            validate_http_url("emby.public_url", &self.emby.public_url, true)?;
        }
        if !self.transfers.remote_url.trim().is_empty() {
            validate_http_url("transfers.remote_url", &self.transfers.remote_url, true)?;
        }
        Ok(())
    }

    fn apply_env_overrides(&mut self) -> Result<()> {
        self.apply_env_from(|k| env::var(k).ok())
    }

    fn apply_env_from(&mut self, lookup: impl Fn(&str) -> Option<String>) -> Result<()> {
        if let Some(v) = lookup("CINEGRAPH_HOST") {
            self.server.host = v;
        }
        if let Some(v) = lookup("CINEGRAPH_PORT") {
            self.server.port = v
                .trim()
                .parse()
                .with_context(|| format!("invalid CINEGRAPH_PORT '{v}'"))?;
        }
        if let Some(v) = lookup("CINEGRAPH_DB_PATH") {
            self.server.db_path = PathBuf::from(v);
        }
        if let Some(v) = lookup("CINEGRAPH_CANONS_DIR") {
            let trimmed = v.trim();
            self.server.canons_dir = if trimmed.is_empty() {
                None
            } else {
                Some(PathBuf::from(trimmed))
            };
        }
        if let Some(v) = lookup("CINEGRAPH_CORS_ALLOWED_ORIGINS") {
            self.server.cors_allowed_origins = v
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect();
        }
        if let Some(v) = lookup("CINEGRAPH_IMDB_BASE_URL") {
            self.imdb.base_url = v;
        }
        if let Some(v) = lookup("CINEGRAPH_IMDB_MIN_VOTES") {
            self.imdb.min_votes = v
                .trim()
                .parse()
                .with_context(|| format!("invalid CINEGRAPH_IMDB_MIN_VOTES '{v}'"))?;
        }
        if let Some(v) = lookup("CINEGRAPH_TMDB_API_KEY") {
            self.tmdb.api_key = SecretString::new(v);
        }
        if let Some(v) = lookup("CINEGRAPH_TMDB_PAID") {
            self.tmdb.paid = parse_bool(&v);
        }
        if let Some(v) = lookup("CINEGRAPH_OMDB_API_KEY") {
            self.omdb.api_key = SecretString::new(v);
        }
        if let Some(v) = lookup("CINEGRAPH_OMDB_PAID") {
            self.omdb.paid = parse_bool(&v);
        }

        if let Some(v) = lookup("CINEGRAPH_RADARR_ENABLED") {
            self.radarr.enabled = parse_bool(&v);
        }
        if let Some(v) = lookup("CINEGRAPH_RADARR_URL") {
            self.radarr.url = v;
        }
        if let Some(v) = lookup("CINEGRAPH_RADARR_API_KEY") {
            self.radarr.api_key = SecretString::new(v);
        }
        if let Some(v) = lookup("CINEGRAPH_RADARR_QUALITY_PROFILE_ID") {
            self.radarr.quality_profile_id = v
                .trim()
                .parse()
                .with_context(|| format!("invalid CINEGRAPH_RADARR_QUALITY_PROFILE_ID '{v}'"))?;
        }
        if let Some(v) = lookup("CINEGRAPH_RADARR_ROOT_FOLDER_PATH") {
            self.radarr.root_folder_path = v;
        }

        if let Some(v) = lookup("CINEGRAPH_SCRYER_ENABLED") {
            self.scryer.enabled = parse_bool(&v);
        }
        if let Some(v) = lookup("CINEGRAPH_SCRYER_URL") {
            self.scryer.url = v;
        }
        if let Some(v) = lookup("CINEGRAPH_SCRYER_API_KEY") {
            self.scryer.api_key = SecretString::new(v);
        }
        if let Some(v) = lookup("CINEGRAPH_SCRYER_QUALITY_PROFILE_ID") {
            self.scryer.quality_profile_id = v;
        }
        if let Some(v) = lookup("CINEGRAPH_SCRYER_ROOT_FOLDER_PATH") {
            self.scryer.root_folder_path = v;
        }

        if let Some(v) = lookup("CINEGRAPH_JELLYFIN_ENABLED") {
            self.jellyfin.enabled = parse_bool(&v);
        }
        if let Some(v) = lookup("CINEGRAPH_JELLYFIN_URL") {
            self.jellyfin.url = v;
        }
        if let Some(v) = lookup("CINEGRAPH_JELLYFIN_API_KEY") {
            self.jellyfin.api_key = SecretString::new(v);
        }
        if let Some(v) = lookup("CINEGRAPH_JELLYFIN_USER_ID") {
            self.jellyfin.user_id = v;
        }
        if let Some(v) = lookup("CINEGRAPH_JELLYFIN_PUBLIC_URL") {
            self.jellyfin.public_url = v;
        }
        if let Some(v) = lookup("CINEGRAPH_PLEX_ENABLED") {
            self.plex.enabled = parse_bool(&v);
        }
        if let Some(v) = lookup("CINEGRAPH_PLEX_URL") {
            self.plex.url = v;
        }
        if let Some(v) = lookup("CINEGRAPH_PLEX_TOKEN") {
            self.plex.token = SecretString::new(v);
        }
        if let Some(v) = lookup("CINEGRAPH_PLEX_PUBLIC_URL") {
            self.plex.public_url = v;
        }
        if let Some(v) = lookup("CINEGRAPH_PLEX_SECTION_IDS") {
            self.plex.section_ids = v
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect();
        }
        if let Some(v) = lookup("CINEGRAPH_EMBY_ENABLED") {
            self.emby.enabled = parse_bool(&v);
        }
        if let Some(v) = lookup("CINEGRAPH_EMBY_URL") {
            self.emby.url = v;
        }
        if let Some(v) = lookup("CINEGRAPH_EMBY_API_KEY") {
            self.emby.api_key = SecretString::new(v);
        }
        if let Some(v) = lookup("CINEGRAPH_EMBY_USER_ID") {
            self.emby.user_id = v;
        }
        if let Some(v) = lookup("CINEGRAPH_EMBY_PUBLIC_URL") {
            self.emby.public_url = v;
        }
        Ok(())
    }

    pub fn public_status(&self) -> PublicStatusConfig {
        PublicStatusConfig {
            imdb_min_votes: self.imdb.min_votes,
            scoring: self.scoring.clone(),
            radarr: RadarrPublicStatus {
                enabled: self.radarr.enabled,
                configured: self.radarr.is_configured(),
                url: self.radarr.url.clone(),
                quality_profile_id: self.radarr.quality_profile_id,
                root_folder_path: self.radarr.root_folder_path.clone(),
            },
            scryer: ScryerPublicStatus {
                enabled: self.scryer.enabled,
                configured: self.scryer.is_configured(),
                url: self.scryer.url.clone(),
                quality_profile_id: self.scryer.quality_profile_id.clone(),
                root_folder_path: self.scryer.root_folder_path.clone(),
            },
            jellyfin: JellyfinPublicStatus {
                enabled: self.jellyfin.enabled,
                configured: self.jellyfin.is_configured(),
                url: self.jellyfin.url.clone(),
                public_url: self.jellyfin.public_url.clone(),
                user_id_configured: !self.jellyfin.user_id.trim().is_empty(),
            },
            plex: PlexPublicStatus {
                enabled: self.plex.enabled,
                configured: self.plex.is_configured(),
                url: self.plex.url.clone(),
                public_url: self.plex.public_url.clone(),
                section_ids: self.plex.section_ids.clone(),
            },
            emby: EmbyPublicStatus {
                enabled: self.emby.enabled,
                configured: self.emby.is_configured(),
                url: self.emby.url.clone(),
                public_url: self.emby.public_url.clone(),
                user_id_configured: !self.emby.user_id.trim().is_empty(),
            },
            tmdb_configured: !self.tmdb.api_key.is_empty(),
            tmdb_paid: self.tmdb.paid,
            omdb_configured: !self.omdb.api_key.is_empty(),
            omdb_paid: self.omdb.paid,
            transfers: self.transfers.clone(),
        }
    }
}

/// Private TOML serialization view used exclusively by `AppConfig::save_to_file` so `SecretString`
/// itself never implements `Serialize` globally.
#[derive(Serialize)]
struct PersistAppConfig<'a> {
    server: PersistServer<'a>,
    imdb: PersistImdb<'a>,
    scoring: &'a ScoringConfig,
    tmdb: PersistTmdb<'a>,
    omdb: PersistOmdb<'a>,
    radarr: PersistRadarr<'a>,
    scryer: PersistScryer<'a>,
    jellyfin: PersistJellyfin<'a>,
    plex: PersistPlex<'a>,
    emby: PersistEmby<'a>,
    transfers: &'a TransfersConfig,
}

#[derive(Serialize)]
struct PersistServer<'a> {
    host: &'a str,
    port: u16,
    db_path: &'a Path,
    canons_dir: Option<&'a Path>,
    cors_allowed_origins: &'a [String],
}

#[derive(Serialize)]
struct PersistImdb<'a> {
    base_url: &'a str,
    min_votes: i64,
    include_adult: bool,
}

#[derive(Serialize)]
struct PersistTmdb<'a> {
    api_key: &'a str,
    rate_limit_ms: u64,
    paid: bool,
}

#[derive(Serialize)]
struct PersistOmdb<'a> {
    api_key: &'a str,
    rate_limit_ms: u64,
    recent_refresh_days: i64,
    paid: bool,
}

#[derive(Serialize)]
struct PersistRadarr<'a> {
    enabled: bool,
    url: &'a str,
    api_key: &'a str,
    quality_profile_id: i64,
    root_folder_path: &'a str,
}

#[derive(Serialize)]
struct PersistScryer<'a> {
    enabled: bool,
    url: &'a str,
    api_key: &'a str,
    quality_profile_id: &'a str,
    root_folder_path: &'a str,
}

#[derive(Serialize)]
struct PersistJellyfin<'a> {
    enabled: bool,
    url: &'a str,
    api_key: &'a str,
    user_id: &'a str,
    public_url: &'a str,
}

#[derive(Serialize)]
struct PersistPlex<'a> {
    enabled: bool,
    url: &'a str,
    token: &'a str,
    public_url: &'a str,
    section_ids: &'a [String],
}

#[derive(Serialize)]
struct PersistEmby<'a> {
    enabled: bool,
    url: &'a str,
    api_key: &'a str,
    user_id: &'a str,
    public_url: &'a str,
}

impl<'a> From<&'a AppConfig> for PersistAppConfig<'a> {
    fn from(c: &'a AppConfig) -> Self {
        Self {
            server: PersistServer {
                host: &c.server.host,
                port: c.server.port,
                db_path: &c.server.db_path,
                canons_dir: c.server.canons_dir.as_deref(),
                cors_allowed_origins: &c.server.cors_allowed_origins,
            },
            imdb: PersistImdb {
                base_url: &c.imdb.base_url,
                min_votes: c.imdb.min_votes,
                include_adult: c.imdb.include_adult,
            },
            scoring: &c.scoring,
            tmdb: PersistTmdb {
                api_key: c.tmdb.api_key.expose(),
                rate_limit_ms: c.tmdb.rate_limit_ms,
                paid: c.tmdb.paid,
            },
            omdb: PersistOmdb {
                api_key: c.omdb.api_key.expose(),
                rate_limit_ms: c.omdb.rate_limit_ms,
                recent_refresh_days: c.omdb.recent_refresh_days,
                paid: c.omdb.paid,
            },
            radarr: PersistRadarr {
                enabled: c.radarr.enabled,
                url: &c.radarr.url,
                api_key: c.radarr.api_key.expose(),
                quality_profile_id: c.radarr.quality_profile_id,
                root_folder_path: &c.radarr.root_folder_path,
            },
            scryer: PersistScryer {
                enabled: c.scryer.enabled,
                url: &c.scryer.url,
                api_key: c.scryer.api_key.expose(),
                quality_profile_id: &c.scryer.quality_profile_id,
                root_folder_path: &c.scryer.root_folder_path,
            },
            jellyfin: PersistJellyfin {
                enabled: c.jellyfin.enabled,
                url: &c.jellyfin.url,
                api_key: c.jellyfin.api_key.expose(),
                user_id: &c.jellyfin.user_id,
                public_url: &c.jellyfin.public_url,
            },
            plex: PersistPlex {
                enabled: c.plex.enabled,
                url: &c.plex.url,
                token: c.plex.token.expose(),
                public_url: &c.plex.public_url,
                section_ids: &c.plex.section_ids,
            },
            emby: PersistEmby {
                enabled: c.emby.enabled,
                url: &c.emby.url,
                api_key: c.emby.api_key.expose(),
                user_id: &c.emby.user_id,
                public_url: &c.emby.public_url,
            },
            transfers: &c.transfers,
        }
    }
}

fn parse_bool(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_string_is_redacted_in_debug_and_display() {
        let mut cfg = AppConfig::default();
        cfg.tmdb.api_key = SecretString::new("TMDB_SUPER_SECRET");
        cfg.omdb.api_key = SecretString::new("OMDB_SUPER_SECRET");
        cfg.radarr.api_key = SecretString::new("RADARR_SUPER_SECRET");
        cfg.scryer.api_key = SecretString::new("SCRYER_SUPER_SECRET");
        cfg.jellyfin.api_key = SecretString::new("JF_SUPER_SECRET");

        let dbg = format!("{cfg:?}");
        for secret in [
            "TMDB_SUPER_SECRET",
            "OMDB_SUPER_SECRET",
            "RADARR_SUPER_SECRET",
            "SCRYER_SUPER_SECRET",
            "JF_SUPER_SECRET",
        ] {
            assert!(!dbg.contains(secret), "Debug output leaked {secret}");
        }
        assert_eq!(format!("{}", cfg.tmdb.api_key), "[REDACTED]");
    }

    #[test]
    fn config_rejects_unsafe_url_schemes_and_untangled_host() {
        let mut cfg = AppConfig::default();
        cfg.jellyfin.public_url = "javascript:alert(1)".to_string();
        assert!(cfg.validate().is_err());
        assert!(cfg.jellyfin.effective_public_url().is_none());

        let mut cfg2 = AppConfig::default();
        cfg2.imdb.base_url = "https://movies.slidebean.com".to_string();
        assert!(cfg2.validate().is_err());

        // Validate every connector URL rejection branch cleanly
        let mut c = AppConfig::default();
        c.radarr.url = "ftp://radarr.local".into();
        assert!(c.validate().is_err());

        let mut c = AppConfig::default();
        c.scryer.url = "https://movies.slidebean.com/graphql".into();
        assert!(c.validate().is_err());

        let mut c = AppConfig::default();
        c.jellyfin.url = "file:///etc/passwd".into();
        assert!(c.validate().is_err());

        let mut c = AppConfig::default();
        c.plex.url = "ftp://plex.local".into();
        assert!(c.validate().is_err());

        let mut c = AppConfig::default();
        c.plex.public_url = "javascript:alert(1)".into();
        assert!(c.validate().is_err());
        assert!(c.plex.effective_public_url().is_none());

        let mut c = AppConfig::default();
        c.emby.url = "ftp://emby.local".into();
        assert!(c.validate().is_err());

        let mut c = AppConfig::default();
        c.emby.public_url = "javascript:alert(1)".into();
        assert!(c.validate().is_err());
        assert!(c.emby.effective_public_url().is_none());

        let mut c = AppConfig::default();
        c.transfers.remote_url = "https://movies.slidebean.com/t.json".into();
        assert!(c.validate().is_err());

        // Effective public URLs fall back cleanly to internal URL when public_url is empty
        let mut c = AppConfig::default();
        c.jellyfin.url = "http://127.0.0.1:8096/".into();
        assert_eq!(
            c.jellyfin.effective_public_url().as_deref(),
            Some("http://127.0.0.1:8096")
        );
        c.plex.url = "http://127.0.0.1:32400/".into();
        assert_eq!(c.plex.effective_public_url(), None);
        c.plex.public_url = "https://plex.home/".into();
        assert_eq!(
            c.plex.effective_public_url().as_deref(),
            Some("https://plex.home")
        );
        c.emby.url = "http://127.0.0.1:8097/".into();
        assert_eq!(
            c.emby.effective_public_url().as_deref(),
            Some("http://127.0.0.1:8097")
        );

        // Load from non-existent file returns defaults; malformed TOML returns Err
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope.toml");
        let loaded = AppConfig::load(Some(&missing)).unwrap();
        assert_eq!(loaded.server.port, 7424);

        let bad_toml = dir.path().join("bad.toml");
        std::fs::write(&bad_toml, "not = [valid toml").unwrap();
        assert!(AppConfig::load(Some(&bad_toml)).is_err());

        // Enabled connectors without URL must fail validation
        for cfg in [
            {
                let mut x = AppConfig::default();
                x.imdb.min_votes = -1;
                x
            },
            {
                let mut x = AppConfig::default();
                x.radarr.enabled = true;
                x
            },
            {
                let mut x = AppConfig::default();
                x.scryer.enabled = true;
                x
            },
            {
                let mut x = AppConfig::default();
                x.jellyfin.enabled = true;
                x
            },
            {
                let mut x = AppConfig::default();
                x.plex.enabled = true;
                x
            },
            {
                let mut x = AppConfig::default();
                x.emby.enabled = true;
                x
            },
        ] {
            assert!(cfg.validate().is_err());
        }

        // Test all CINEGRAPH_* environment variable overrides deterministically without mutating process env
        let vars: std::collections::HashMap<&str, &str> = [
            ("CINEGRAPH_HOST", "0.0.0.0"),
            ("CINEGRAPH_PORT", "8088"),
            ("CINEGRAPH_DB_PATH", "/tmp/cg.db"),
            ("CINEGRAPH_CANONS_DIR", "/tmp/canons"),
            (
                "CINEGRAPH_CORS_ALLOWED_ORIGINS",
                "https://a.example, https://b.example",
            ),
            ("CINEGRAPH_IMDB_BASE_URL", "https://imdb.example"),
            ("CINEGRAPH_IMDB_MIN_VOTES", "1200"),
            ("CINEGRAPH_TMDB_API_KEY", "tmdb-env"),
            ("CINEGRAPH_TMDB_PAID", "true"),
            ("CINEGRAPH_OMDB_API_KEY", "omdb-env"),
            ("CINEGRAPH_OMDB_PAID", "1"),
            ("CINEGRAPH_RADARR_ENABLED", "yes"),
            ("CINEGRAPH_RADARR_URL", "http://radarr.local:7878"),
            ("CINEGRAPH_RADARR_API_KEY", "rad-env"),
            ("CINEGRAPH_RADARR_QUALITY_PROFILE_ID", "4"),
            ("CINEGRAPH_RADARR_ROOT_FOLDER_PATH", "/data/movies"),
            ("CINEGRAPH_SCRYER_ENABLED", "true"),
            ("CINEGRAPH_SCRYER_URL", "http://scryer.local:8080/graphql"),
            ("CINEGRAPH_SCRYER_API_KEY", "scr-env"),
            ("CINEGRAPH_SCRYER_QUALITY_PROFILE_ID", "4k-prof"),
            ("CINEGRAPH_SCRYER_ROOT_FOLDER_PATH", "/data/scryer"),
            ("CINEGRAPH_JELLYFIN_ENABLED", "true"),
            ("CINEGRAPH_JELLYFIN_URL", "http://jf.local:8096"),
            ("CINEGRAPH_JELLYFIN_API_KEY", "jf-env"),
            ("CINEGRAPH_JELLYFIN_USER_ID", "u123"),
            ("CINEGRAPH_JELLYFIN_PUBLIC_URL", "https://jf.example"),
            ("CINEGRAPH_PLEX_ENABLED", "true"),
            ("CINEGRAPH_PLEX_URL", "http://plex.local:32400"),
            ("CINEGRAPH_PLEX_TOKEN", "plex-env"),
            ("CINEGRAPH_PLEX_PUBLIC_URL", "https://plex.example"),
            ("CINEGRAPH_PLEX_SECTION_IDS", "1, 2"),
            ("CINEGRAPH_EMBY_ENABLED", "true"),
            ("CINEGRAPH_EMBY_URL", "http://emby.local:8096"),
            ("CINEGRAPH_EMBY_API_KEY", "emby-env"),
            ("CINEGRAPH_EMBY_USER_ID", "emby-u1"),
            ("CINEGRAPH_EMBY_PUBLIC_URL", "https://emby.example"),
        ]
        .into_iter()
        .collect();

        let mut env_cfg = AppConfig::default();
        env_cfg
            .apply_env_from(|k| vars.get(k).map(|v| (*v).to_string()))
            .unwrap();
        assert_eq!(env_cfg.server.host, "0.0.0.0");
        assert_eq!(env_cfg.server.port, 8088);
        assert_eq!(env_cfg.server.db_path, PathBuf::from("/tmp/cg.db"));
        assert_eq!(
            env_cfg.server.canons_dir,
            Some(PathBuf::from("/tmp/canons"))
        );
        assert_eq!(
            env_cfg.server.cors_allowed_origins,
            vec!["https://a.example", "https://b.example"]
        );
        assert_eq!(env_cfg.imdb.base_url, "https://imdb.example");
        assert_eq!(env_cfg.imdb.min_votes, 1200);
        assert_eq!(env_cfg.tmdb.api_key.expose(), "tmdb-env");
        assert!(env_cfg.tmdb.paid);
        assert_eq!(env_cfg.omdb.api_key.expose(), "omdb-env");
        assert!(env_cfg.omdb.paid);
        assert!(env_cfg.radarr.enabled);
        assert_eq!(env_cfg.radarr.url, "http://radarr.local:7878");
        assert_eq!(env_cfg.radarr.api_key.expose(), "rad-env");
        assert_eq!(env_cfg.radarr.quality_profile_id, 4);
        assert_eq!(env_cfg.radarr.root_folder_path, "/data/movies");
        assert!(env_cfg.scryer.enabled);
        assert_eq!(env_cfg.scryer.url, "http://scryer.local:8080/graphql");
        assert_eq!(env_cfg.scryer.api_key.expose(), "scr-env");
        assert_eq!(env_cfg.scryer.quality_profile_id, "4k-prof");
        assert_eq!(env_cfg.scryer.root_folder_path, "/data/scryer");
        assert!(env_cfg.jellyfin.enabled);
        assert_eq!(env_cfg.jellyfin.url, "http://jf.local:8096");
        assert_eq!(env_cfg.jellyfin.api_key.expose(), "jf-env");
        assert_eq!(env_cfg.jellyfin.user_id, "u123");
        assert_eq!(env_cfg.jellyfin.public_url, "https://jf.example");
        assert!(env_cfg.plex.enabled);
        assert_eq!(env_cfg.plex.url, "http://plex.local:32400");
        assert_eq!(env_cfg.plex.token.expose(), "plex-env");
        assert_eq!(env_cfg.plex.public_url, "https://plex.example");
        assert_eq!(env_cfg.plex.section_ids, vec!["1", "2"]);
        assert!(env_cfg.emby.enabled);
        assert_eq!(env_cfg.emby.url, "http://emby.local:8096");
        assert_eq!(env_cfg.emby.api_key.expose(), "emby-env");
        assert_eq!(env_cfg.emby.user_id, "emby-u1");
        assert_eq!(env_cfg.emby.public_url, "https://emby.example");
        assert!(env_cfg.validate().is_ok());

        // Empty CINEGRAPH_CANONS_DIR clears canons_dir; invalid numbers fail cleanly
        env_cfg
            .apply_env_from(|k| (k == "CINEGRAPH_CANONS_DIR").then(|| "".to_string()))
            .unwrap();
        assert!(env_cfg.server.canons_dir.is_none());
        assert!(
            env_cfg
                .apply_env_from(|k| (k == "CINEGRAPH_PORT").then(|| "notaport".to_string()))
                .is_err()
        );
        assert!(
            env_cfg
                .apply_env_from(|k| (k == "CINEGRAPH_IMDB_MIN_VOTES").then(|| "abc".to_string()))
                .is_err()
        );
        assert!(
            env_cfg
                .apply_env_from(|k| {
                    (k == "CINEGRAPH_RADARR_QUALITY_PROFILE_ID").then(|| "abc".to_string())
                })
                .is_err()
        );
        // Embedded credentials in URL must be rejected
        assert!(validate_http_url("test", "http://user:pass@radarr.local", true).is_err());
    }
}
