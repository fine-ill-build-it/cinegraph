// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use jiff::{Timestamp, tz::Offset};
use reqwest::Client;
use serde::{Deserialize, Serialize};

use crate::config::RadarrConfig;
use crate::connectors::{
    AddMovieRequest, AddMovieResponse, ArrClient, ArrLibraryItem, ArrReleaseCandidate,
    ConnectorHealth, compute_quality_rank, normalize_audio_format, normalize_hdr_format,
    normalize_language_list,
};
use crate::db::library::parse_valid_imdb_id;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(25);
const MAX_QUEUE_PAGES: usize = 100;

pub struct RadarrClient {
    http: Client,
    base_url: String,
    api_key: String,
    quality_profile_id: i64,
    root_folder_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RadarrQualityProfile {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub upgrade_allowed: bool,
    #[serde(default)]
    pub allows_2160p: bool,
    #[serde(default)]
    pub allows_1080p: bool,
    #[serde(default)]
    pub allows_remux: bool,
    #[serde(default)]
    pub max_resolution: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cutoff_name: Option<String>,
    /// True when this 1080p-capped profile ranks allowed 1080p qualities ABOVE all 2160p
    /// qualities (with Upgrades Allowed enabled), allowing Radarr to auto-replace 4K files
    /// without deleting them first.
    #[serde(default)]
    pub can_auto_downgrade_from_4k: bool,
    /// True when this non-Remux 4K profile ranks allowed non-Remux 2160p qualities ABOVE
    /// Remux-2160p (with Upgrades Allowed enabled).
    #[serde(default)]
    pub can_auto_downgrade_from_remux: bool,
    #[serde(default)]
    pub summary: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRadarrQualityProfile {
    id: i64,
    name: String,
    #[serde(default)]
    upgrade_allowed: bool,
    cutoff: Option<i64>,
    #[serde(default)]
    items: Vec<RawRadarrQualityProfileItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRadarrQualityProfileItem {
    #[serde(default)]
    allowed: bool,
    id: Option<i64>,
    name: Option<String>,
    quality: Option<RawRadarrQualityDef>,
    #[serde(default)]
    items: Vec<RawRadarrQualityProfileItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRadarrQualityDef {
    id: Option<i64>,
    name: Option<String>,
    resolution: Option<i32>,
}

fn summarize_radarr_profile(raw: RawRadarrQualityProfile) -> RadarrQualityProfile {
    #[derive(Default)]
    struct ProfileAcc {
        allows_2160p: bool,
        allows_1080p: bool,
        allows_remux: bool,
        max_resolution: i32,
        cutoff_name: Option<String>,
        cutoff_idx: Option<usize>,
        max_2160p_idx: Option<usize>,
        max_allowed_1080p_idx: Option<usize>,
        max_remux_2160p_idx: Option<usize>,
        max_allowed_non_remux_2160p_idx: Option<usize>,
    }

    fn record_max(slot: &mut Option<usize>, idx: usize) {
        *slot = Some(slot.map_or(idx, |prev| prev.max(idx)));
    }

    fn visit(
        item: &RawRadarrQualityProfileItem,
        top_idx: usize,
        depth: usize,
        inherited_group_allowed: bool,
        cutoff_id: Option<i64>,
        acc: &mut ProfileAcc,
    ) {
        if depth > 8 {
            return;
        }
        let effective_allowed = inherited_group_allowed || item.allowed;
        if let Some(cid) = cutoff_id {
            if item.id == Some(cid) {
                acc.cutoff_idx = Some(top_idx);
                if let Some(n) = item
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    acc.cutoff_name = Some(n.to_string());
                }
            }
            if let Some(q) = item.quality.as_ref()
                && q.id == Some(cid)
            {
                acc.cutoff_idx = Some(top_idx);
                if let Some(n) = q.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    acc.cutoff_name = Some(n.to_string());
                }
            }
        }
        if let Some(q) = item.quality.as_ref() {
            let name_lower = q.name.as_deref().unwrap_or("").to_ascii_lowercase();
            let res = q.resolution.unwrap_or_else(|| {
                if name_lower.contains("2160") || name_lower.contains("4k") {
                    2160
                } else if name_lower.contains("1080") {
                    1080
                } else if name_lower.contains("720") {
                    720
                } else if name_lower.contains("480") || name_lower.contains("576") {
                    480
                } else {
                    0
                }
            });
            let is_remux = name_lower.contains("remux");

            // Track global (allowed or disallowed) 2160p & Remux-2160p preference indices
            // (in Radarr v3 JSON, higher index = higher preference).
            if res >= 2160 {
                record_max(&mut acc.max_2160p_idx, top_idx);
                if is_remux {
                    record_max(&mut acc.max_remux_2160p_idx, top_idx);
                }
            }

            if effective_allowed {
                if res >= 2160 {
                    acc.allows_2160p = true;
                    if !is_remux {
                        record_max(&mut acc.max_allowed_non_remux_2160p_idx, top_idx);
                    }
                } else if res >= 1080 {
                    acc.allows_1080p = true;
                    record_max(&mut acc.max_allowed_1080p_idx, top_idx);
                }
                if res > acc.max_resolution {
                    acc.max_resolution = res;
                }
                if is_remux {
                    acc.allows_remux = true;
                }
            }
        }
        for child in &item.items {
            // In Radarr v3 quality groups, `allowed` is set on the group wrapper while children
            // may have `allowed: false` in JSON, so group members inherit group `allowed`.
            visit(child, top_idx, depth + 1, effective_allowed, cutoff_id, acc);
        }
    }

    let mut acc = ProfileAcc::default();
    for (top_idx, item) in raw.items.iter().enumerate() {
        visit(item, top_idx, 0, false, raw.cutoff, &mut acc);
    }

    let can_auto_downgrade_from_4k = !acc.allows_2160p
        && acc.allows_1080p
        && raw.upgrade_allowed
        && acc.max_2160p_idx.is_none_or(|i4k| {
            acc.max_allowed_1080p_idx.is_some_and(|i1080| i1080 > i4k)
                && acc.cutoff_idx.is_none_or(|c| c > i4k)
        });

    let can_auto_downgrade_from_remux = acc.allows_2160p
        && !acc.allows_remux
        && raw.upgrade_allowed
        && acc.max_remux_2160p_idx.is_none_or(|ir| {
            acc.max_allowed_non_remux_2160p_idx
                .is_some_and(|is| is > ir)
                && acc.cutoff_idx.is_none_or(|c| c > ir)
        });

    let mut parts = Vec::new();
    if acc.max_resolution > 0 {
        parts.push(format!("Max {}p", acc.max_resolution));
    }
    if acc.allows_remux {
        parts.push("Remux".to_string());
    }
    if !raw.upgrade_allowed {
        parts.push("No upgrades".to_string());
    }
    let summary = parts.join(" · ");

    RadarrQualityProfile {
        id: raw.id,
        name: raw.name,
        upgrade_allowed: raw.upgrade_allowed,
        allows_2160p: acc.allows_2160p,
        allows_1080p: acc.allows_1080p,
        allows_remux: acc.allows_remux,
        max_resolution: acc.max_resolution,
        cutoff_name: acc.cutoff_name,
        can_auto_downgrade_from_4k,
        can_auto_downgrade_from_remux,
        summary,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RadarrRootFolder {
    pub id: i64,
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RadarrOptions {
    pub quality_profiles: Vec<RadarrQualityProfile>,
    pub root_folders: Vec<RadarrRootFolder>,
}

impl RadarrClient {
    pub fn new(http: Client, cfg: &RadarrConfig) -> Self {
        Self {
            http,
            base_url: cfg.url.trim().trim_end_matches('/').to_string(),
            api_key: cfg.api_key.expose().trim().to_string(),
            quality_profile_id: cfg.quality_profile_id,
            root_folder_path: cfg.root_folder_path.clone(),
        }
    }

    /// Fetches available Quality Profiles and Root Folders concurrently from Radarr v3
    /// so the Settings UI can offer real dropdown pickers instead of numeric IDs.
    pub async fn fetch_options(&self) -> Result<RadarrOptions> {
        let profiles_url = format!("{}/api/v3/qualityprofile", self.base_url);
        let folders_url = format!("{}/api/v3/rootfolder", self.base_url);

        let profiles_fut = async {
            self.http
                .get(&profiles_url)
                .header("X-Api-Key", &self.api_key)
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|e| e.without_url())
                .context("failed to GET Radarr quality profiles")?
                .error_for_status()
                .map_err(|e| e.without_url())
                .context("Radarr quality profiles returned error status")?
                .json::<Vec<RawRadarrQualityProfile>>()
                .await
                .context("failed to decode Radarr quality profiles")
                .map(|list| {
                    list.into_iter()
                        .map(summarize_radarr_profile)
                        .collect::<Vec<_>>()
                })
        };

        let folders_fut = async {
            self.http
                .get(&folders_url)
                .header("X-Api-Key", &self.api_key)
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|e| e.without_url())
                .context("failed to GET Radarr root folders")?
                .error_for_status()
                .map_err(|e| e.without_url())
                .context("Radarr root folders returned error status")?
                .json::<Vec<RadarrRootFolder>>()
                .await
                .context("failed to decode Radarr root folders")
        };

        let (quality_profiles, root_folders) = tokio::try_join!(profiles_fut, folders_fut)?;
        Ok(RadarrOptions {
            quality_profiles,
            root_folders,
        })
    }

    async fn fetch_downloading_movie_ids(&self) -> Result<HashSet<i64>> {
        let mut downloading = HashSet::new();
        let mut page = 1usize;
        let page_size = 500usize;
        let url = format!("{}/api/v3/queue", self.base_url);

        loop {
            let page_str = page.to_string();
            let page_size_str = page_size.to_string();
            let resp: RadarrQueuePage = self
                .http
                .get(&url)
                .query(&[
                    ("page", page_str.as_str()),
                    ("pageSize", page_size_str.as_str()),
                    ("includeMovie", "false"),
                ])
                .header("X-Api-Key", &self.api_key)
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|e| e.without_url())
                .context("failed to GET Radarr queue")?
                .error_for_status()
                .map_err(|e| e.without_url())
                .context("Radarr queue returned error status")?
                .json()
                .await
                .context("failed to decode Radarr queue JSON")?;

            let count = resp.records.len();
            for rec in resp.records {
                if let Some(movie_id) = rec.movie_id
                    && is_active_download(&rec.status, rec.tracked_download_state.as_deref())
                {
                    downloading.insert(movie_id);
                }
            }

            if !should_continue_queue_pagination(page, page_size, count, resp.total_records) {
                break;
            }
            page += 1;
        }

        Ok(downloading)
    }
}

fn should_continue_queue_pagination(
    page: usize,
    page_size: usize,
    count: usize,
    total_records: usize,
) -> bool {
    count > 0
        && count >= page_size
        && page < MAX_QUEUE_PAGES
        && page.saturating_mul(page_size) < total_records
}

fn is_active_download(status: &str, tracked_state: Option<&str>) -> bool {
    let s = status.to_ascii_lowercase();
    let t = tracked_state.unwrap_or("").to_ascii_lowercase();
    if matches!(s.as_str(), "failed" | "warning") || matches!(t.as_str(), "imported" | "failed") {
        return false;
    }
    matches!(
        s.as_str(),
        "downloading" | "queued" | "paused" | "delay" | "downloadclientunavailable" | "completed"
    ) || matches!(t.as_str(), "downloading" | "importing" | "importpending")
}

#[async_trait]
impl ArrClient for RadarrClient {
    fn source_name(&self) -> &'static str {
        "radarr"
    }

    async fn health_check(&self) -> Result<ConnectorHealth> {
        let url = format!("{}/api/v3/system/status", self.base_url);
        let status: RadarrSystemStatus = self
            .http
            .get(&url)
            .header("X-Api-Key", &self.api_key)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to reach Radarr")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Radarr health check failed")?
            .json()
            .await
            .context("failed to decode Radarr system status")?;

        Ok(ConnectorHealth {
            source: "radarr".to_string(),
            ok: true,
            version: status.version,
            message: format!(
                "Connected to Radarr ({})",
                status.app_name.unwrap_or_else(|| "Radarr".into())
            ),
        })
    }

    async fn fetch_library(&self) -> Result<Vec<ArrLibraryItem>> {
        let movies_url = format!("{}/api/v3/movie", self.base_url);
        let profiles_url = format!("{}/api/v3/qualityprofile", self.base_url);

        let movies_fut = async {
            self.http
                .get(&movies_url)
                .header("X-Api-Key", &self.api_key)
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|e| e.without_url())
                .context("failed to GET Radarr movies")?
                .error_for_status()
                .map_err(|e| e.without_url())
                .context("Radarr /api/v3/movie returned error status")?
                .json::<Vec<RadarrMovie>>()
                .await
                .context("failed to decode Radarr movies JSON")
        };

        let profiles_fut = async {
            let resp = self
                .http
                .get(&profiles_url)
                .header("X-Api-Key", &self.api_key)
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .ok()?;
            resp.error_for_status()
                .ok()?
                .json::<Vec<RawRadarrQualityProfile>>()
                .await
                .ok()
                .map(|list| {
                    list.into_iter()
                        .map(summarize_radarr_profile)
                        .collect::<Vec<_>>()
                })
        };

        let (movies, profiles_opt, downloading_ids) =
            tokio::join!(movies_fut, profiles_fut, self.fetch_downloading_movie_ids());
        let movies = movies?;
        let downloading_ids = downloading_ids?;
        let profile_names: HashMap<i64, String> = profiles_opt
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect();

        Ok(movies
            .into_iter()
            .map(|m| map_radarr_movie(m, &downloading_ids, &profile_names))
            .collect())
    }

    async fn add_movie(&self, req: &AddMovieRequest) -> Result<AddMovieResponse> {
        let imdb_id = match parse_valid_imdb_id(&req.imdb_id) {
            Some(id) => id,
            None => bail!("invalid imdb_id for Radarr add_movie"),
        };

        let tmdb_id = match req.tmdb_id {
            Some(id) if id > 0 => id,
            _ => {
                let lookup_url = format!("{}/api/v3/movie/lookup/imdb", self.base_url);
                let looked_up: RadarrLookupMovie = self
                    .http
                    .get(&lookup_url)
                    .query(&[("imdbId", imdb_id.as_str())])
                    .header("X-Api-Key", &self.api_key)
                    .timeout(REQUEST_TIMEOUT)
                    .send()
                    .await
                    .map_err(|e| e.without_url())
                    .with_context(|| format!("failed to lookup {imdb_id} in Radarr"))?
                    .error_for_status()
                    .map_err(|e| e.without_url())
                    .context("Radarr IMDb lookup failed")?
                    .json()
                    .await
                    .context("failed to decode Radarr lookup response")?;
                looked_up.tmdb_id
            }
        };

        let effective_profile_id = match req
            .quality_profile_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => raw
                .parse::<i64>()
                .ok()
                .filter(|&id| id > 0)
                .with_context(|| {
                    format!("invalid numeric Radarr quality_profile_override '{raw}'")
                })?,
            None => self.quality_profile_id,
        };

        let payload = RadarrAddPayload {
            title: req.title.clone(),
            tmdb_id,
            quality_profile_id: effective_profile_id,
            root_folder_path: self.root_folder_path.clone(),
            monitored: true,
            add_options: RadarrAddOptions {
                search_for_movie: req.search_now,
            },
        };

        let add_url = format!("{}/api/v3/movie", self.base_url);
        let created: RadarrMovie = self
            .http
            .post(&add_url)
            .header("X-Api-Key", &self.api_key)
            .timeout(REQUEST_TIMEOUT)
            .json(&payload)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to POST movie to Radarr")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Radarr rejected add movie request")?
            .json()
            .await
            .context("failed to decode Radarr add response")?;

        Ok(AddMovieResponse {
            source: "radarr".to_string(),
            arr_id: created.id.to_string(),
            title: created.title.unwrap_or_else(|| req.title.clone()),
            monitored: created.monitored,
            quality_profile_id: Some(effective_profile_id.to_string()),
            quality_profile_name: None,
            profile_from_transfer_guide: false,
            recommended_edition: None,
        })
    }

    async fn update_quality_profile(&self, arr_id: &str, profile_id: &str) -> Result<()> {
        let movie_id: i64 = arr_id
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|&id| id > 0)
            .context("invalid numeric Radarr movie ID")?;
        let new_profile_id: i64 = profile_id
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|&id| id > 0)
            .context("invalid numeric Radarr quality profile ID")?;

        let movie_url = format!("{}/api/v3/movie/{movie_id}", self.base_url);
        let current: serde_json::Value = self
            .http
            .get(&movie_url)
            .header("X-Api-Key", &self.api_key)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to GET current Radarr movie before profile update")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Radarr GET movie returned error status")?
            .json()
            .await
            .context("failed to decode current Radarr movie JSON")?;

        let patched = patch_radarr_movie_quality_profile(current, new_profile_id)?;

        self.http
            .put(&movie_url)
            .header("X-Api-Key", &self.api_key)
            .timeout(REQUEST_TIMEOUT)
            .json(&patched)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to PUT updated Radarr movie quality profile")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Radarr rejected quality profile update")?;

        Ok(())
    }

    async fn set_monitored(&self, arr_id: &str, monitored: bool) -> Result<()> {
        let movie_id: i64 = arr_id
            .trim()
            .parse()
            .ok()
            .filter(|&id| id > 0)
            .context("invalid numeric Radarr movie id")?;

        let movie_url = format!("{}/api/v3/movie/{movie_id}", self.base_url);
        let current: serde_json::Value = self
            .http
            .get(&movie_url)
            .header("X-Api-Key", &self.api_key)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to GET Radarr movie before monitored update")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Radarr returned error fetching movie")?
            .json()
            .await
            .context("failed to decode Radarr movie JSON")?;

        let patched = patch_radarr_movie_monitored(current, monitored)?;

        self.http
            .put(&movie_url)
            .header("X-Api-Key", &self.api_key)
            .timeout(REQUEST_TIMEOUT)
            .json(&patched)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to PUT updated Radarr monitored flag")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Radarr rejected monitored flag update")?;

        Ok(())
    }

    async fn trigger_movies_search(&self, arr_ids: &[String]) -> Result<()> {
        let mut movie_ids: Vec<i64> = Vec::with_capacity(arr_ids.len());
        for raw in arr_ids {
            let trimmed = raw.trim();
            let id: i64 = trimmed
                .parse()
                .with_context(|| format!("invalid Radarr movie id '{trimmed}'"))?;
            if id <= 0 {
                bail!("Radarr movie id must be positive");
            }
            if !movie_ids.contains(&id) {
                movie_ids.push(id);
            }
        }
        if movie_ids.is_empty() {
            return Ok(());
        }

        let cmd_url = format!("{}/api/v3/command", self.base_url);
        let payload = serde_json::json!({
            "name": "MoviesSearch",
            "movieIds": movie_ids,
        });
        self.http
            .post(&cmd_url)
            .header("X-Api-Key", &self.api_key)
            .json(&payload)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to trigger Radarr MoviesSearch command")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Radarr rejected POST /api/v3/command MoviesSearch")?;

        Ok(())
    }

    async fn delete_movie_file(&self, arr_id: &str) -> Result<bool> {
        let movie_id: i64 = arr_id
            .trim()
            .parse()
            .ok()
            .filter(|&id| id > 0)
            .context("invalid numeric Radarr movie id")?;

        let movie_url = format!("{}/api/v3/movie/{movie_id}", self.base_url);
        let current: serde_json::Value = self
            .http
            .get(&movie_url)
            .header("X-Api-Key", &self.api_key)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to GET Radarr movie before deleting file")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Radarr returned error fetching movie")?
            .json()
            .await
            .context("failed to decode Radarr movie JSON")?;

        if current.get("id").and_then(serde_json::Value::as_i64) != Some(movie_id) {
            bail!("Radarr returned mismatched movie id for delete_movie_file");
        }
        let Some(movie_file_id) = extract_radarr_movie_file_id(&current) else {
            return Ok(false);
        };

        let file_url = format!("{}/api/v3/moviefile/{movie_file_id}", self.base_url);
        self.http
            .delete(&file_url)
            .header("X-Api-Key", &self.api_key)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to DELETE Radarr movie file")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Radarr rejected DELETE /api/v3/moviefile")?;

        Ok(true)
    }

    async fn fetch_releases(&self, arr_id: &str) -> Result<Vec<ArrReleaseCandidate>> {
        let movie_id: i64 = arr_id
            .trim()
            .parse()
            .ok()
            .filter(|&id| id > 0)
            .context("invalid numeric Radarr movie id")?;

        let url = format!("{}/api/v3/release", self.base_url);
        let raw: Vec<RadarrRelease> = self
            .http
            .get(&url)
            .query(&[("movieId", movie_id.to_string())])
            .header("X-Api-Key", &self.api_key)
            .timeout(Duration::from_secs(90))
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to GET Radarr interactive releases")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Radarr interactive release search returned error status")?
            .json()
            .await
            .context("failed to decode Radarr releases JSON")?;

        Ok(raw
            .into_iter()
            .filter(|r| !r.guid.trim().is_empty() && r.indexer_id > 0)
            .take(250)
            .map(|r| {
                let quality_name = r
                    .quality
                    .as_ref()
                    .and_then(|q| q.quality.as_ref())
                    .and_then(|q| q.name.clone())
                    .unwrap_or_default();
                let res_num = r
                    .quality
                    .as_ref()
                    .and_then(|q| q.quality.as_ref())
                    .and_then(|q| q.resolution)
                    .filter(|&v| v > 0);
                let resolution = res_num.map(|v| format!("{v}p")).or_else(|| {
                    let lower = quality_name.to_ascii_lowercase();
                    if lower.contains("2160") || lower.contains("4k") {
                        Some("2160p".to_string())
                    } else if lower.contains("1080") {
                        Some("1080p".to_string())
                    } else if lower.contains("720") {
                        Some("720p".to_string())
                    } else {
                        None
                    }
                });
                let quality_rank = compute_quality_rank(Some(&quality_name), resolution.as_deref());
                let info_url = r.info_url.and_then(|u| {
                    let trimmed = u.trim();
                    (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
                        .then(|| trimmed.to_string())
                });
                ArrReleaseCandidate {
                    guid: r.guid,
                    indexer_id: r.indexer_id,
                    indexer: r.indexer.unwrap_or_else(|| "Indexer".to_string()),
                    title: r.title.unwrap_or_default(),
                    quality_name,
                    resolution,
                    quality_rank,
                    size_bytes: r.size.unwrap_or(0).max(0),
                    protocol: r.protocol.unwrap_or_else(|| "unknown".to_string()),
                    seeders: r.seeders,
                    leechers: r.leechers,
                    age_days: r.age,
                    custom_format_score: r.custom_format_score.unwrap_or(0),
                    rejected: r.rejected,
                    rejections: r.rejections,
                    info_url,
                }
            })
            .collect())
    }

    async fn grab_release(&self, guid: &str, indexer_id: i64) -> Result<()> {
        let trimmed = guid.trim();
        if trimmed.is_empty() || trimmed.len() > 2048 {
            bail!("invalid release guid");
        }
        if indexer_id <= 0 {
            bail!("indexer_id must be positive");
        }
        let url = format!("{}/api/v3/release", self.base_url);
        let payload = serde_json::json!({
            "guid": trimmed,
            "indexerId": indexer_id,
        });
        self.http
            .post(&url)
            .header("X-Api-Key", &self.api_key)
            .json(&payload)
            .timeout(Duration::from_secs(90))
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to POST Radarr release grab")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Radarr rejected POST /api/v3/release")?;
        Ok(())
    }

    async fn fetch_movies_by_ids(
        &self,
        arr_ids: &[String],
        profile_names_str: &HashMap<String, String>,
    ) -> Result<Vec<ArrLibraryItem>> {
        use futures_util::stream::{self, StreamExt};

        let mut movie_ids = Vec::with_capacity(arr_ids.len());
        for raw in arr_ids {
            let id: i64 = raw
                .trim()
                .parse()
                .ok()
                .filter(|&v| v > 0)
                .with_context(|| format!("invalid numeric Radarr movie id '{}'", raw.trim()))?;
            if !movie_ids.contains(&id) {
                movie_ids.push(id);
            }
        }
        if movie_ids.is_empty() {
            return Ok(Vec::new());
        }

        let downloading_ids = self.fetch_downloading_movie_ids().await.unwrap_or_default();
        let profile_names: HashMap<i64, String> = profile_names_str
            .iter()
            .filter_map(|(k, v)| k.parse::<i64>().ok().map(|id| (id, v.clone())))
            .collect();

        let fetched: Vec<Option<ArrLibraryItem>> = stream::iter(movie_ids)
            .map(|movie_id| {
                let url = format!("{}/api/v3/movie/{movie_id}", self.base_url);
                let http = self.http.clone();
                let api_key = self.api_key.clone();
                let dl = &downloading_ids;
                let pnames = &profile_names;
                async move {
                    let resp = http
                        .get(&url)
                        .header("X-Api-Key", &api_key)
                        .timeout(REQUEST_TIMEOUT)
                        .send()
                        .await
                        .ok()?;
                    if !resp.status().is_success() {
                        return None;
                    }
                    let m = resp.json::<RadarrMovie>().await.ok()?;
                    Some(map_radarr_movie(m, dl, pnames))
                }
            })
            .buffer_unordered(8)
            .collect()
            .await;

        Ok(fetched.into_iter().flatten().collect())
    }
}

fn map_radarr_movie(
    m: RadarrMovie,
    downloading_ids: &HashSet<i64>,
    profile_names: &HashMap<i64, String>,
) -> ArrLibraryItem {
    let resolution = m.movie_file.as_ref().and_then(|mf| {
        mf.quality
            .as_ref()
            .and_then(|q| q.quality.as_ref())
            .and_then(|inner| {
                if let Some(res) = inner.resolution.filter(|&r| r > 0) {
                    Some(format!("{res}p"))
                } else {
                    inner.name.clone()
                }
            })
    });

    let file_edition = m
        .movie_file
        .as_ref()
        .and_then(|mf| mf.edition.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let relative_path = m
        .movie_file
        .as_ref()
        .and_then(|mf| mf.relative_path.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let quality_profile_id = m.quality_profile_id.map(|id| id.to_string());
    let quality_profile_name = m
        .quality_profile_id
        .and_then(|id| profile_names.get(&id).cloned());

    let size_on_disk_bytes = m.size_on_disk.filter(|&b| b > 0).or_else(|| {
        m.movie_file
            .as_ref()
            .and_then(|mf| mf.size)
            .filter(|&b| b > 0)
    });

    let quality_name = m.movie_file.as_ref().and_then(|mf| {
        mf.quality
            .as_ref()
            .and_then(|q| q.quality.as_ref())
            .and_then(|inner| inner.name.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    });
    let quality_rank = if m.has_file {
        compute_quality_rank(quality_name.as_deref(), resolution.as_deref())
    } else {
        0
    };
    let hdr_format = if m.has_file {
        let mi = m.movie_file.as_ref().and_then(|mf| mf.media_info.as_ref());
        normalize_hdr_format(
            mi.and_then(|x| x.video_dynamic_range_type.as_deref()),
            mi.and_then(|x| x.video_dynamic_range.as_deref()),
            relative_path.as_deref(),
        )
    } else {
        None
    };
    let audio_format = if m.has_file {
        let mi = m.movie_file.as_ref().and_then(|mf| mf.media_info.as_ref());
        normalize_audio_format(
            mi.and_then(|x| x.audio_codec.as_deref()),
            mi.and_then(|x| x.audio_additional_features.as_deref()),
            relative_path.as_deref(),
        )
    } else {
        None
    };
    let audio_languages = if m.has_file {
        let mi = m.movie_file.as_ref().and_then(|mf| mf.media_info.as_ref());
        normalize_language_list(mi.and_then(|x| x.audio_languages.as_deref()))
    } else {
        Vec::new()
    };
    let subtitle_languages = if m.has_file {
        let mi = m.movie_file.as_ref().and_then(|mf| mf.media_info.as_ref());
        normalize_language_list(mi.and_then(|x| x.subtitles.as_deref()))
    } else {
        Vec::new()
    };
    let file_runtime_min = if m.has_file {
        m.movie_file
            .as_ref()
            .and_then(|mf| mf.media_info.as_ref())
            .and_then(|mi| mi.run_time.as_deref())
            .and_then(parse_radarr_runtime_minutes)
    } else {
        None
    };

    let date_added = m
        .movie_file
        .as_ref()
        .and_then(|mf| mf.date_added.clone())
        .or(m.added);

    let (is_available, release_status, home_release_date) = compute_home_release_availability(
        m.status.as_deref(),
        m.digital_release.as_deref(),
        m.physical_release.as_deref(),
        m.is_available,
        Timestamp::now(),
    );

    let imdb_id = m.imdb_id.as_deref().and_then(parse_valid_imdb_id);

    let title = m
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let year = m.year.filter(|&y| (1880..=2100).contains(&y));

    ArrLibraryItem {
        imdb_id,
        tmdb_id: m.tmdb_id,
        title,
        year,
        arr_id: m.id.to_string(),
        monitored: m.monitored,
        has_file: m.has_file,
        is_downloading: downloading_ids.contains(&m.id),
        is_available: Some(is_available),
        release_status,
        home_release_date,
        resolution,
        quality_profile_id,
        quality_profile_name,
        file_edition,
        file_runtime_min,
        relative_path,
        size_on_disk_bytes,
        quality_name,
        quality_rank,
        hdr_format,
        audio_format,
        audio_languages,
        subtitle_languages,
        date_added,
    }
}

/// Extracts a positive `movieFile.id` from a Radarr v3 movie payload, if a file is attached.
fn extract_radarr_movie_file_id(movie_json: &serde_json::Value) -> Option<i64> {
    movie_json
        .get("movieFile")
        .and_then(|mf| mf.get("id"))
        .and_then(serde_json::Value::as_i64)
        .filter(|&id| id > 0)
}

/// Safely updates ONLY `monitored` inside a Radarr v3 movie JSON object.
fn patch_radarr_movie_monitored(
    mut movie_json: serde_json::Value,
    monitored: bool,
) -> Result<serde_json::Value> {
    let obj = movie_json
        .as_object_mut()
        .context("Radarr movie payload must be a JSON object")?;
    if !obj.contains_key("id") {
        bail!("Radarr movie payload missing required id field");
    }
    obj.insert("monitored".to_string(), serde_json::Value::Bool(monitored));
    Ok(movie_json)
}

fn parse_release_datetime(raw: Option<&str>) -> Option<Timestamp> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(ts) = trimmed.parse::<Timestamp>() {
        return Some(ts);
    }
    let date_prefix = trimmed.get(..10)?;
    let d: jiff::civil::Date = date_prefix.parse().ok()?;
    Offset::UTC.to_timestamp(d.at(0, 0, 0, 0)).ok()
}

/// Determines whether a Radarr movie is actually available for home release (digital/streaming
/// or Blu-ray/physical) as of `now`, independent of theatrical-only minimum availability rules.
///
/// Returns `(is_available, normalized_release_status, earliest_home_release_iso_date)`.
fn compute_home_release_availability(
    status: Option<&str>,
    digital_release: Option<&str>,
    physical_release: Option<&str>,
    radarr_is_available: Option<bool>,
    now: Timestamp,
) -> (bool, Option<String>, Option<String>) {
    let digital_dt = parse_release_datetime(digital_release);
    let physical_dt = parse_release_datetime(physical_release);

    let earliest_dt = match (digital_dt, physical_dt) {
        (Some(d), Some(p)) => Some(d.min(p)),
        (Some(d), None) => Some(d),
        (None, Some(p)) => Some(p),
        (None, None) => None,
    };
    let home_release_date = earliest_dt.map(|dt| Offset::UTC.to_datetime(dt).date().to_string());

    let norm_status = status.map(str::trim).filter(|s| !s.is_empty()).map(|s| {
        match s.to_ascii_lowercase().as_str() {
            "released" => "released".to_string(),
            "incinemas" | "in_cinemas" => "inCinemas".to_string(),
            "announced" => "announced".to_string(),
            "tba" => "tba".to_string(),
            other => other.to_string(),
        }
    });

    let has_passed_home_release =
        digital_dt.is_some_and(|dt| dt <= now) || physical_dt.is_some_and(|dt| dt <= now);
    let all_known_home_releases_future = earliest_dt.is_some() && !has_passed_home_release;

    let is_available = if has_passed_home_release {
        true
    } else if all_known_home_releases_future {
        false
    } else if let Some(st) = norm_status.as_deref() {
        match st {
            "released" => true,
            "tba" | "announced" | "inCinemas" => false,
            _ => radarr_is_available.unwrap_or(true),
        }
    } else {
        radarr_is_available.unwrap_or(true)
    };

    (is_available, norm_status, home_release_date)
}

/// Safely updates ONLY `qualityProfileId` inside a Radarr v3 movie JSON object,
/// preserving tags, path, monitored state, rootFolderPath, and all other fields untouched.
fn patch_radarr_movie_quality_profile(
    mut movie_json: serde_json::Value,
    new_profile_id: i64,
) -> Result<serde_json::Value> {
    if new_profile_id <= 0 {
        bail!("new_profile_id must be positive");
    }
    let obj = movie_json
        .as_object_mut()
        .context("Radarr movie payload must be a JSON object")?;
    if !obj.contains_key("id") {
        bail!("Radarr movie payload missing required id field");
    }
    obj.insert(
        "qualityProfileId".to_string(),
        serde_json::Value::Number(new_profile_id.into()),
    );
    Ok(movie_json)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadarrSystemStatus {
    app_name: Option<String>,
    version: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadarrMovie {
    id: i64,
    title: Option<String>,
    year: Option<i32>,
    imdb_id: Option<String>,
    tmdb_id: Option<i64>,
    quality_profile_id: Option<i64>,
    #[serde(default)]
    monitored: bool,
    #[serde(default)]
    has_file: bool,
    status: Option<String>,
    is_available: Option<bool>,
    digital_release: Option<String>,
    physical_release: Option<String>,
    size_on_disk: Option<i64>,
    added: Option<String>,
    movie_file: Option<RadarrMovieFile>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadarrMovieFile {
    quality: Option<RadarrQualityWrapper>,
    edition: Option<String>,
    relative_path: Option<String>,
    size: Option<i64>,
    date_added: Option<String>,
    media_info: Option<RadarrMediaInfo>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadarrMediaInfo {
    video_dynamic_range: Option<String>,
    video_dynamic_range_type: Option<String>,
    audio_codec: Option<String>,
    audio_additional_features: Option<String>,
    audio_languages: Option<String>,
    subtitles: Option<String>,
    run_time: Option<String>,
}

/// Parses Radarr `mediaInfo.runTime` (`"HH:MM:SS"` or `"MM:SS"`) into rounded whole minutes.
fn parse_radarr_runtime_minutes(raw: &str) -> Option<i32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    let total_secs: u64 = match parts.as_slice() {
        [h, m, s] => {
            let hh: u64 = h.trim().parse().ok()?;
            let mm: u64 = m.trim().parse().ok()?;
            let ss: u64 = s.trim().split('.').next()?.parse().ok()?;
            if mm >= 60 || ss >= 60 {
                return None;
            }
            hh.checked_mul(3600)?
                .checked_add(mm.checked_mul(60)?)?
                .checked_add(ss)?
        }
        [m, s] => {
            let mm: u64 = m.trim().parse().ok()?;
            let ss: u64 = s.trim().split('.').next()?.parse().ok()?;
            if ss >= 60 {
                return None;
            }
            mm.checked_mul(60)?.checked_add(ss)?
        }
        _ => return None,
    };
    if total_secs == 0 {
        return None;
    }
    let mins = total_secs.saturating_add(30) / 60;
    if mins == 0 || mins > 2000 {
        return None;
    }
    i32::try_from(mins).ok()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadarrQualityWrapper {
    quality: Option<RadarrQualityInner>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadarrQualityInner {
    name: Option<String>,
    resolution: Option<i32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadarrRelease {
    #[serde(default)]
    guid: String,
    #[serde(default)]
    indexer_id: i64,
    indexer: Option<String>,
    title: Option<String>,
    quality: Option<RadarrQualityWrapper>,
    size: Option<i64>,
    protocol: Option<String>,
    seeders: Option<i64>,
    leechers: Option<i64>,
    age: Option<i64>,
    custom_format_score: Option<i64>,
    #[serde(default)]
    rejected: bool,
    #[serde(default)]
    rejections: Vec<String>,
    info_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadarrQueuePage {
    #[serde(default)]
    total_records: usize,
    #[serde(default)]
    records: Vec<RadarrQueueRecord>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadarrQueueRecord {
    movie_id: Option<i64>,
    #[serde(default)]
    status: String,
    tracked_download_state: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadarrLookupMovie {
    tmdb_id: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RadarrAddPayload {
    title: String,
    tmdb_id: i64,
    quality_profile_id: i64,
    root_folder_path: String,
    monitored: bool,
    add_options: RadarrAddOptions,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RadarrAddOptions {
    search_for_movie: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radarr_queue_status_classification() {
        assert!(is_active_download("downloading", Some("downloading")));
        assert!(is_active_download("queued", None));
        assert!(is_active_download("completed", Some("importing")));
        assert!(!is_active_download("completed", Some("imported")));
        assert!(!is_active_download("failed", Some("failed")));
    }

    #[test]
    fn radarr_queue_pagination_respects_page_cap_and_overflow_safety() {
        assert!(should_continue_queue_pagination(1, 500, 500, 1200));
        assert!(!should_continue_queue_pagination(1, 500, 0, 1200));
        assert!(!should_continue_queue_pagination(1, 500, 200, 1200));
        assert!(!should_continue_queue_pagination(3, 500, 500, 1500));
        assert!(!should_continue_queue_pagination(
            MAX_QUEUE_PAGES,
            500,
            500,
            usize::MAX
        ));
        assert!(!should_continue_queue_pagination(
            usize::MAX,
            500,
            500,
            usize::MAX
        ));
    }

    #[tokio::test]
    async fn radarr_add_movie_rejects_invalid_imdb_id_before_network() {
        let client = RadarrClient::new(Client::new(), &RadarrConfig::default());
        let err = client
            .add_movie(&AddMovieRequest {
                imdb_id: "tt123&extra=1".into(),
                tmdb_id: None,
                title: "Test".into(),
                year: Some(2020),
                search_now: false,
                quality_profile_override: None,
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("invalid imdb_id"));
    }

    #[tokio::test]
    async fn radarr_add_movie_rejects_invalid_quality_profile_override() {
        let client = RadarrClient::new(Client::new(), &RadarrConfig::default());
        for bad in ["0", "-5", "hd-1080p"] {
            let err = client
                .add_movie(&AddMovieRequest {
                    imdb_id: "tt0133093".into(),
                    tmdb_id: Some(603),
                    title: "The Matrix".into(),
                    year: Some(1999),
                    search_now: false,
                    quality_profile_override: Some(bad.into()),
                })
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("invalid numeric Radarr quality_profile_override"),
                "expected rejection for '{bad}', got: {err:#}"
            );
        }
    }

    #[test]
    fn radarr_profile_patch_preserves_all_other_movie_fields() {
        let original = serde_json::json!({
            "id": 42,
            "title": "Terminator 2: Judgment Day",
            "qualityProfileId": 6,
            "monitored": true,
            "path": "/movies/Terminator 2 (1991)",
            "rootFolderPath": "/movies",
            "tags": [1, 7],
            "movieFile": {
                "relativePath": "Terminator 2 (1991) [2160p].mkv",
                "edition": "Theatrical"
            }
        });
        let patched = patch_radarr_movie_quality_profile(original.clone(), 4).unwrap();
        assert_eq!(patched["qualityProfileId"], 4);
        assert_eq!(patched["id"], 42);
        assert_eq!(patched["monitored"], true);
        assert_eq!(patched["path"], "/movies/Terminator 2 (1991)");
        assert_eq!(patched["tags"], serde_json::json!([1, 7]));
        assert_eq!(patched["movieFile"], original["movieFile"]);

        // Reject invalid profile ID or non-movie payloads
        assert!(patch_radarr_movie_quality_profile(original, 0).is_err());
        assert!(
            patch_radarr_movie_quality_profile(serde_json::json!({"title": "No ID"}), 4).is_err()
        );
    }

    #[tokio::test]
    async fn radarr_update_quality_profile_rejects_traversal_and_non_numeric_ids() {
        let client = RadarrClient::new(Client::new(), &RadarrConfig::default());
        assert!(client.update_quality_profile("../1", "4").await.is_err());
        assert!(client.update_quality_profile("42", "bad").await.is_err());
        assert!(client.update_quality_profile("0", "4").await.is_err());
    }

    #[test]
    fn radarr_monitored_patch_preserves_all_other_fields() {
        let original = serde_json::json!({
            "id": 99,
            "title": "Heat",
            "qualityProfileId": 4,
            "monitored": true,
            "path": "/movies/Heat (1995)",
            "tags": [3]
        });
        let patched = patch_radarr_movie_monitored(original.clone(), false).unwrap();
        assert_eq!(patched["monitored"], false);
        assert_eq!(patched["qualityProfileId"], 4);
        assert_eq!(patched["path"], "/movies/Heat (1995)");
        assert_eq!(patched["tags"], serde_json::json!([3]));
        assert!(
            patch_radarr_movie_monitored(serde_json::json!({"title": "No ID"}), false).is_err()
        );
    }

    #[test]
    fn home_release_availability_filters_unreleased_and_in_cinemas_even_when_radarr_marks_available()
     {
        let now: Timestamp = "2026-04-15T12:00:00Z".parse().unwrap();

        // Announced / TBA / In Cinemas with no past digital/physical date -> NOT available
        // (even if user's Radarr Minimum Availability is 'announced' so isAvailable == true)
        assert_eq!(
            compute_home_release_availability(Some("announced"), None, None, Some(true), now),
            (false, Some("announced".into()), None)
        );
        assert_eq!(
            compute_home_release_availability(Some("tba"), None, None, Some(true), now),
            (false, Some("tba".into()), None)
        );
        assert_eq!(
            compute_home_release_availability(
                Some("inCinemas"),
                Some("2026-06-01T00:00:00Z"),
                Some("2026-07-15T00:00:00Z"),
                Some(true),
                now
            ),
            (false, Some("inCinemas".into()), Some("2026-06-01".into()))
        );

        // Digital release passed -> available!
        assert_eq!(
            compute_home_release_availability(
                Some("inCinemas"),
                Some("2026-04-10T00:00:00Z"),
                Some("2026-06-01T00:00:00Z"),
                Some(false),
                now
            ),
            (true, Some("inCinemas".into()), Some("2026-04-10".into()))
        );

        // RFC 3339 with explicit +00:00 offset and bare YYYY-MM-DD date also parse cleanly
        assert_eq!(
            compute_home_release_availability(
                Some("inCinemas"),
                Some("2026-04-10T00:00:00+00:00"),
                Some("2026-06-01"),
                Some(false),
                now
            ),
            (true, Some("inCinemas".into()), Some("2026-04-10".into()))
        );

        // Classic released film with no explicit digital/physical timestamps -> available!
        assert_eq!(
            compute_home_release_availability(Some("released"), None, None, Some(true), now),
            (true, Some("released".into()), None)
        );

        // Premature "released" status where both known digital & physical dates are strictly in future -> NOT available
        assert_eq!(
            compute_home_release_availability(
                Some("released"),
                Some("2026-11-20T00:00:00Z"),
                None,
                Some(true),
                now
            ),
            (false, Some("released".into()), Some("2026-11-20".into()))
        );
    }

    #[test]
    fn radarr_profile_introspection_detects_2160p_1080p_and_remux_capabilities() {
        let hd_only: RawRadarrQualityProfile = serde_json::from_value(serde_json::json!({
            "id": 4,
            "name": "HD-1080p",
            "upgradeAllowed": true,
            "cutoff": 30,
            "items": [
                {
                    "allowed": true,
                    "quality": { "id": 30, "name": "Remux-1080p", "resolution": 1080 }
                },
                {
                    "allowed": false,
                    "quality": { "id": 31, "name": "Remux-2160p", "resolution": 2160 }
                }
            ]
        }))
        .unwrap();
        let parsed_hd = summarize_radarr_profile(hd_only);
        assert!(!parsed_hd.allows_2160p);
        assert!(parsed_hd.allows_1080p);
        assert!(parsed_hd.allows_remux);
        assert_eq!(parsed_hd.max_resolution, 1080);
        assert_eq!(parsed_hd.cutoff_name.as_deref(), Some("Remux-1080p"));
        // Standard Radarr ordering places Remux-2160p AFTER (higher priority than) Remux-1080p
        assert!(!parsed_hd.can_auto_downgrade_from_4k);

        // Reordered 1080p profile: 2160p sits BELOW (lower index than) allowed 1080p + cutoff
        let auto_downgrade_hd: RawRadarrQualityProfile =
            serde_json::from_value(serde_json::json!({
                "id": 5,
                "name": "HD-1080p Auto-Downgrade",
                "upgradeAllowed": true,
                "cutoff": 30,
                "items": [
                    {
                        "allowed": false,
                        "quality": { "id": 31, "name": "Remux-2160p", "resolution": 2160 }
                    },
                    {
                        "allowed": true,
                        "quality": { "id": 30, "name": "Remux-1080p", "resolution": 1080 }
                    }
                ]
            }))
            .unwrap();
        let parsed_auto_hd = summarize_radarr_profile(auto_downgrade_hd);
        assert!(parsed_auto_hd.can_auto_downgrade_from_4k);

        // Reordered 1080p profile WITHOUT upgrades allowed cannot auto-downgrade
        let no_upg_hd: RawRadarrQualityProfile = serde_json::from_value(serde_json::json!({
            "id": 9,
            "name": "HD-1080p No-Upgrades",
            "upgradeAllowed": false,
            "cutoff": 30,
            "items": [
                { "allowed": false, "quality": { "id": 31, "name": "Remux-2160p", "resolution": 2160 } },
                { "allowed": true, "quality": { "id": 30, "name": "Remux-1080p", "resolution": 1080 } }
            ]
        }))
        .unwrap();
        assert!(!summarize_radarr_profile(no_upg_hd).can_auto_downgrade_from_4k);

        // Non-Remux 4K profile: Remux-2160p below Bluray-2160p -> can auto-downgrade from Remux
        let auto_downgrade_remux: RawRadarrQualityProfile = serde_json::from_value(serde_json::json!({
            "id": 10,
            "name": "4K Encode (Prefer over Remux)",
            "upgradeAllowed": true,
            "cutoff": 19,
            "items": [
                { "allowed": false, "quality": { "id": 31, "name": "Remux-2160p", "resolution": 2160 } },
                { "allowed": true, "quality": { "id": 19, "name": "Bluray-2160p", "resolution": 2160 } }
            ]
        }))
        .unwrap();
        assert!(summarize_radarr_profile(auto_downgrade_remux).can_auto_downgrade_from_remux);

        let grouped_4k: RawRadarrQualityProfile = serde_json::from_value(serde_json::json!({
            "id": 6,
            "name": "My Setup",
            "upgradeAllowed": true,
            "cutoff": 1001,
            "items": [
                {
                    "id": 1001,
                    "name": "WEB 2160p",
                    "allowed": true,
                    "items": [
                        { "allowed": false, "quality": { "id": 18, "name": "WEBDL-2160p", "resolution": 2160 } },
                        { "allowed": false, "quality": { "id": 17, "name": "WEBRip-2160p", "resolution": 2160 } }
                    ]
                }
            ]
        }))
        .unwrap();
        let parsed_4k = summarize_radarr_profile(grouped_4k);
        assert!(parsed_4k.allows_2160p);
        assert!(!parsed_4k.allows_remux);
        assert_eq!(parsed_4k.max_resolution, 2160);
        assert_eq!(parsed_4k.cutoff_name.as_deref(), Some("WEB 2160p"));
        assert_eq!(parse_radarr_runtime_minutes("04:23:10"), Some(263));
        assert_eq!(parse_radarr_runtime_minutes("02:13:45"), Some(134));
        assert_eq!(parse_radarr_runtime_minutes("00:00:00"), None);
        assert_eq!(parse_radarr_runtime_minutes("-1:90:00"), None);
        assert_eq!(parse_radarr_runtime_minutes("01:65:00"), None);
        assert_eq!(parse_radarr_runtime_minutes("2562047788015215:30:07"), None);

        // MovieFile ID extraction safety
        assert_eq!(
            extract_radarr_movie_file_id(
                &serde_json::json!({ "id": 1, "movieFile": { "id": 8842 } })
            ),
            Some(8842)
        );
        assert_eq!(
            extract_radarr_movie_file_id(&serde_json::json!({ "id": 1, "movieFile": null })),
            None
        );
        assert_eq!(
            extract_radarr_movie_file_id(&serde_json::json!({ "id": 1, "movieFile": { "id": 0 } })),
            None
        );
    }
}
