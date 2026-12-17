use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::Client;
use serde::Deserialize;

use crate::config::{PlexConfig, is_valid_http_url};
use crate::connectors::{ConnectorHealth, MediaServerMovieState};
use crate::db::library::parse_valid_imdb_id;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(25);

pub struct PlexClient {
    http: Client,
    base_url: String,
    public_url: Option<String>,
    token: String,
    section_ids: Vec<String>,
}

impl PlexClient {
    pub fn new(http: Client, cfg: &PlexConfig) -> Self {
        Self {
            http,
            base_url: cfg.url.trim().trim_end_matches('/').to_string(),
            public_url: cfg.effective_public_url(),
            token: cfg.token.expose().trim().to_string(),
            section_ids: cfg
                .section_ids
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
        }
    }

    async fn fetch_server_identity(&self) -> Result<PlexRootContainer> {
        let url = format!("{}/", self.base_url);
        let resp: PlexRootResponse = self
            .http
            .get(&url)
            .header("Accept", "application/json")
            .header("X-Plex-Token", &self.token)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to reach Plex Media Server")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Plex root endpoint returned error status")?
            .json()
            .await
            .context("failed to decode Plex server identity JSON")?;
        Ok(resp.media_container)
    }

    pub async fn health_check(&self) -> Result<ConnectorHealth> {
        let info = self.fetch_server_identity().await?;
        let name = info
            .friendly_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Plex Media Server".to_string());
        Ok(ConnectorHealth {
            source: "plex".to_string(),
            ok: true,
            version: info.version,
            message: format!("Connected to {name}"),
        })
    }

    pub async fn fetch_movies(&self) -> Result<Vec<MediaServerMovieState>> {
        let identity = self.fetch_server_identity().await?;
        let machine_id = identity
            .machine_identifier
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let sections_url = format!("{}/library/sections", self.base_url);
        let sections_resp: PlexSectionsResponse = self
            .http
            .get(&sections_url)
            .header("Accept", "application/json")
            .header("X-Plex-Token", &self.token)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to list Plex library sections")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Plex /library/sections returned error status")?
            .json()
            .await
            .context("failed to decode Plex sections JSON")?;

        let movie_sections: Vec<&PlexDirectory> = sections_resp
            .media_container
            .directory
            .iter()
            .filter(|d| d.section_type.eq_ignore_ascii_case("movie"))
            .filter(|d| {
                self.section_ids.is_empty() || self.section_ids.iter().any(|id| id == &d.key)
            })
            .collect();

        if movie_sections.is_empty() {
            bail!("no movie library sections found in Plex");
        }

        let mut out = Vec::new();
        for section in movie_sections {
            if !section
                .key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                continue;
            }
            let items_url = format!("{}/library/sections/{}/all", self.base_url, section.key);
            let items_resp: PlexItemsResponse = self
                .http
                .get(&items_url)
                .query(&[("includeGuids", "1")])
                .header("Accept", "application/json")
                .header("X-Plex-Token", &self.token)
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|e| e.without_url())
                .with_context(|| format!("failed to fetch Plex section {}", section.key))?
                .error_for_status()
                .map_err(|e| e.without_url())
                .with_context(|| format!("Plex section {} returned error status", section.key))?
                .json()
                .await
                .with_context(|| format!("failed to decode Plex section {} JSON", section.key))?;

            out.extend(map_plex_items(
                items_resp.media_container.metadata,
                machine_id.as_deref(),
                self.public_url.as_deref(),
            ));
        }

        Ok(out)
    }
}

pub fn build_plex_url(
    public_url: Option<&str>,
    machine_id: Option<&str>,
    rating_key: &str,
) -> Option<String> {
    let mid = machine_id?.trim();
    let rk = rating_key.trim();
    if mid.is_empty() || rk.is_empty() {
        return None;
    }
    let encoded_mid = encode_uri_component(mid);
    let encoded_rk = encode_uri_component(rk);
    if let Some(base) = public_url.map(str::trim).filter(|s| is_valid_http_url(s)) {
        let trimmed = base.trim_end_matches('/');
        Some(format!(
            "{trimmed}/web/index.html#!/server/{encoded_mid}/details?key=%2Flibrary%2Fmetadata%2F{encoded_rk}"
        ))
    } else {
        Some(format!(
            "https://app.plex.tv/desktop/#!/server/{encoded_mid}/details?key=%2Flibrary%2Fmetadata%2F{encoded_rk}"
        ))
    }
}

fn encode_uri_component(raw: &str) -> String {
    raw.bytes()
        .flat_map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                vec![b as char]
            } else {
                format!("%{b:02X}").chars().collect()
            }
        })
        .collect()
}

fn map_plex_items(
    items: Vec<PlexMetadataItem>,
    machine_id: Option<&str>,
    public_url: Option<&str>,
) -> Vec<MediaServerMovieState> {
    items
        .into_iter()
        .map(|item| {
            let mut imdb_id: Option<String> = None;
            let mut tmdb_id: Option<i64> = None;

            for g in &item.guids {
                let id_str = g.id.trim();
                if imdb_id.is_none()
                    && let Some(rest) = id_str.strip_prefix("imdb://")
                {
                    imdb_id = parse_valid_imdb_id(rest);
                } else if tmdb_id.is_none()
                    && let Some(rest) = id_str.strip_prefix("tmdb://")
                {
                    tmdb_id = rest.trim().parse::<i64>().ok().filter(|&v| v > 0);
                }
            }

            // Fallback to legacy top-level guid string if includeGuids list was empty
            if imdb_id.is_none()
                && let Some(legacy) = item.guid.as_deref()
                && let Some(pos) = legacy.find("tt")
            {
                let candidate: String = legacy[pos..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                imdb_id = parse_valid_imdb_id(&candidate);
            }

            let play_count = item.view_count.unwrap_or(0).max(0);
            let watched = play_count > 0;
            let favorite = item.user_rating.map(|r| r >= 8.0).unwrap_or(false);

            let mut tags = Vec::new();
            for lbl in item.labels {
                let t = lbl.tag.trim();
                if !t.is_empty() && !tags.iter().any(|e: &String| e.eq_ignore_ascii_case(t)) {
                    tags.push(t.to_string());
                }
            }
            for col in item.collections {
                let t = col.tag.trim();
                if !t.is_empty() && !tags.iter().any(|e: &String| e.eq_ignore_ascii_case(t)) {
                    tags.push(t.to_string());
                }
            }

            let media_url = build_plex_url(public_url, machine_id, &item.rating_key);

            MediaServerMovieState {
                imdb_id,
                tmdb_id,
                item_id: item.rating_key,
                media_source: "plex".to_string(),
                media_url,
                watched,
                play_count,
                favorite,
                tags,
            }
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct PlexRootResponse {
    #[serde(rename = "MediaContainer")]
    media_container: PlexRootContainer,
}

#[derive(Debug, Deserialize)]
struct PlexRootContainer {
    #[serde(rename = "friendlyName")]
    friendly_name: Option<String>,
    version: Option<String>,
    #[serde(rename = "machineIdentifier")]
    machine_identifier: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PlexSectionsResponse {
    #[serde(rename = "MediaContainer")]
    media_container: PlexSectionsContainer,
}

#[derive(Debug, Deserialize)]
struct PlexSectionsContainer {
    #[serde(rename = "Directory", default)]
    directory: Vec<PlexDirectory>,
}

#[derive(Debug, Deserialize)]
struct PlexDirectory {
    key: String,
    #[serde(rename = "type")]
    section_type: String,
}

#[derive(Debug, Deserialize)]
struct PlexItemsResponse {
    #[serde(rename = "MediaContainer")]
    media_container: PlexItemsContainer,
}

#[derive(Debug, Deserialize)]
struct PlexItemsContainer {
    #[serde(rename = "Metadata", default)]
    metadata: Vec<PlexMetadataItem>,
}

#[derive(Debug, Deserialize)]
struct PlexMetadataItem {
    #[serde(rename = "ratingKey")]
    rating_key: String,
    guid: Option<String>,
    #[serde(rename = "viewCount")]
    view_count: Option<i64>,
    #[serde(rename = "userRating")]
    user_rating: Option<f64>,
    #[serde(rename = "Guid", default)]
    guids: Vec<PlexGuidEntry>,
    #[serde(rename = "Label", default)]
    labels: Vec<PlexTagEntry>,
    #[serde(rename = "Collection", default)]
    collections: Vec<PlexTagEntry>,
}

#[derive(Debug, Deserialize)]
struct PlexGuidEntry {
    id: String,
}

#[derive(Debug, Deserialize)]
struct PlexTagEntry {
    tag: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_plex_guids_watched_labels_and_playback_url() {
        let raw = r#"{
            "MediaContainer": {
                "Metadata": [
                    {
                        "ratingKey": "4210",
                        "viewCount": 2,
                        "userRating": 9.0,
                        "Guid": [
                            { "id": "imdb://tt0335266" },
                            { "id": "tmdb://153" }
                        ],
                        "Label": [{ "tag": "Vibes" }],
                        "Collection": [{ "tag": "Late Night" }]
                    },
                    {
                        "ratingKey": "4211",
                        "guid": "com.plexapp.agents.imdb://tt0112471?lang=en",
                        "viewCount": 0
                    }
                ]
            }
        }"#;
        let parsed: PlexItemsResponse = serde_json::from_str(raw).unwrap();
        let mapped = map_plex_items(parsed.media_container.metadata, Some("srv-abc123"), None);
        assert_eq!(mapped.len(), 2);
        assert_eq!(mapped[0].imdb_id.as_deref(), Some("tt0335266"));
        assert_eq!(mapped[0].tmdb_id, Some(153));
        assert!(mapped[0].watched);
        assert_eq!(mapped[0].play_count, 2);
        assert!(mapped[0].favorite);
        assert_eq!(mapped[0].tags, vec!["Vibes", "Late Night"]);
        assert_eq!(
            mapped[0].media_url.as_deref(),
            Some(
                "https://app.plex.tv/desktop/#!/server/srv-abc123/details?key=%2Flibrary%2Fmetadata%2F4210"
            )
        );

        assert_eq!(mapped[1].imdb_id.as_deref(), Some("tt0112471"));
        assert!(!mapped[1].watched);
    }
}
