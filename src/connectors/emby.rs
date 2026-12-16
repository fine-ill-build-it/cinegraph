use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::Client;
use serde::Deserialize;

use crate::config::{EmbyConfig, is_valid_http_url};
use crate::connectors::{ConnectorHealth, MediaServerMovieState};
use crate::db::library::parse_valid_imdb_id;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(25);

pub struct EmbyClient {
    http: Client,
    base_url: String,
    public_url: Option<String>,
    api_key: String,
    configured_user_id: Option<String>,
}

fn validate_user_id(raw: &str) -> Result<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        bail!("invalid Emby user_id length");
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!("invalid characters in Emby user_id");
    }
    Ok(trimmed)
}

impl EmbyClient {
    pub fn new(http: Client, cfg: &EmbyConfig) -> Self {
        let user_id = cfg.user_id.trim();
        Self {
            http,
            base_url: cfg.url.trim().trim_end_matches('/').to_string(),
            public_url: cfg.effective_public_url(),
            api_key: cfg.api_key.expose().trim().to_string(),
            configured_user_id: if user_id.is_empty() {
                None
            } else {
                Some(user_id.to_string())
            },
        }
    }

    async fn fetch_public_info(&self) -> Result<EmbyPublicInfo> {
        let url = format!("{}/System/Info/Public", self.base_url);
        self.http
            .get(&url)
            .header("X-Emby-Token", &self.api_key)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to reach Emby")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Emby /System/Info/Public returned error status")?
            .json()
            .await
            .context("failed to decode Emby system info")
    }

    pub async fn health_check(&self) -> Result<ConnectorHealth> {
        let info = self.fetch_public_info().await?;
        let _user_id = self.resolve_user_id().await?;
        Ok(ConnectorHealth {
            source: "emby".to_string(),
            ok: true,
            version: info.version,
            message: format!(
                "Connected to {}",
                info.server_name.unwrap_or_else(|| "Emby".into()),
            ),
        })
    }

    pub async fn resolve_user_id(&self) -> Result<String> {
        if let Some(id) = &self.configured_user_id {
            return Ok(validate_user_id(id)?.to_string());
        }

        let url = format!("{}/Users", self.base_url);
        let users: Vec<EmbyUser> = self
            .http
            .get(&url)
            .header("X-Emby-Token", &self.api_key)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to list Emby users")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Emby /Users returned error status")?
            .json()
            .await
            .context("failed to decode Emby users")?;

        let chosen = users
            .iter()
            .find(|u| {
                u.policy
                    .as_ref()
                    .map(|p| !p.is_disabled && p.is_administrator)
                    .unwrap_or(false)
            })
            .or_else(|| {
                users
                    .iter()
                    .find(|u| u.policy.as_ref().map(|p| !p.is_disabled).unwrap_or(true))
            })
            .or_else(|| users.first());

        match chosen {
            Some(u) => Ok(validate_user_id(&u.id)?.to_string()),
            None => bail!("no Emby users found; configure emby.user_id explicitly"),
        }
    }

    pub async fn fetch_movies(&self) -> Result<Vec<MediaServerMovieState>> {
        let info = self.fetch_public_info().await.ok();
        let server_id = info.as_ref().and_then(|i| i.id.as_deref());
        let user_id = self.resolve_user_id().await?;
        let url = format!("{}/Users/{user_id}/Items", self.base_url);

        let resp: EmbyItemsResponse = self
            .http
            .get(&url)
            .query(&[
                ("IncludeItemTypes", "Movie"),
                ("Recursive", "true"),
                ("Fields", "ProviderIds,Tags,UserData"),
            ])
            .header("X-Emby-Token", &self.api_key)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to fetch Emby movies")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Emby Items endpoint returned error status")?
            .json()
            .await
            .context("failed to decode Emby Items JSON")?;

        Ok(map_emby_items(
            resp.items,
            self.public_url.as_deref(),
            server_id,
        ))
    }
}

pub fn build_emby_url(
    public_url: Option<&str>,
    item_id: &str,
    server_id: Option<&str>,
) -> Option<String> {
    let base = public_url?.trim().trim_end_matches('/');
    if !is_valid_http_url(base) || item_id.trim().is_empty() {
        return None;
    }
    let enc_id = encode_uri_component(item_id.trim());
    if let Some(sid) = server_id.map(str::trim).filter(|s| !s.is_empty()) {
        let enc_sid = encode_uri_component(sid);
        Some(format!(
            "{base}/web/index.html#!/item?id={enc_id}&serverId={enc_sid}"
        ))
    } else {
        Some(format!("{base}/web/index.html#!/item?id={enc_id}"))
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

fn map_emby_items(
    items: Vec<EmbyMovieItem>,
    public_url: Option<&str>,
    server_id: Option<&str>,
) -> Vec<MediaServerMovieState> {
    items
        .into_iter()
        .map(|item| {
            let imdb_id = item
                .provider_ids
                .get("Imdb")
                .or_else(|| item.provider_ids.get("imdb"))
                .and_then(|s| parse_valid_imdb_id(s));

            let tmdb_id = item
                .provider_ids
                .get("Tmdb")
                .or_else(|| item.provider_ids.get("tmdb"))
                .and_then(|s| s.trim().parse::<i64>().ok())
                .filter(|&id| id > 0);

            let user_data = item.user_data.unwrap_or_default();
            let media_url = build_emby_url(public_url, &item.id, server_id);

            MediaServerMovieState {
                imdb_id,
                tmdb_id,
                item_id: item.id,
                media_source: "emby".to_string(),
                media_url,
                watched: user_data.played,
                play_count: user_data.play_count,
                favorite: user_data.is_favorite,
                tags: item.tags,
            }
        })
        .collect()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EmbyPublicInfo {
    id: Option<String>,
    server_name: Option<String>,
    version: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EmbyUser {
    id: String,
    policy: Option<EmbyUserPolicy>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EmbyUserPolicy {
    #[serde(default)]
    is_administrator: bool,
    #[serde(default)]
    is_disabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EmbyItemsResponse {
    #[serde(default)]
    items: Vec<EmbyMovieItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EmbyMovieItem {
    id: String,
    #[serde(default)]
    provider_ids: HashMap<String, String>,
    #[serde(default)]
    tags: Vec<String>,
    user_data: Option<EmbyUserData>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EmbyUserData {
    #[serde(default)]
    played: bool,
    #[serde(default)]
    play_count: i64,
    #[serde(default)]
    is_favorite: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_emby_items_and_builds_playback_url() {
        let raw = r#"{
            "Items": [
                {
                    "Id": "9901",
                    "ProviderIds": { "Imdb": "tt0068646", "Tmdb": "238" },
                    "Tags": ["Classic", "Vibes"],
                    "UserData": { "Played": true, "PlayCount": 3, "IsFavorite": true }
                }
            ]
        }"#;
        let parsed: EmbyItemsResponse = serde_json::from_str(raw).unwrap();
        let mapped = map_emby_items(
            parsed.items,
            Some("https://emby.local"),
            Some("srv-emby-77"),
        );
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[0].imdb_id.as_deref(), Some("tt0068646"));
        assert_eq!(mapped[0].tmdb_id, Some(238));
        assert!(mapped[0].watched);
        assert_eq!(mapped[0].play_count, 3);
        assert!(mapped[0].favorite);
        assert_eq!(
            mapped[0].media_url.as_deref(),
            Some("https://emby.local/web/index.html#!/item?id=9901&serverId=srv-emby-77")
        );
    }

    #[test]
    fn validate_emby_user_id_blocks_traversal() {
        assert!(validate_user_id("abc-123_DEF").is_ok());
        assert!(validate_user_id("../admin").is_err());
        assert!(validate_user_id("id?token=x").is_err());
    }
}
