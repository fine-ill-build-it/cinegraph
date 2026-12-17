// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::ScryerConfig;
use crate::connectors::{
    AddMovieRequest, AddMovieResponse, ArrClient, ArrLibraryItem, ArrReleaseCandidate,
    ConnectorHealth,
};
use crate::db::library::parse_valid_imdb_id;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(25);

/// Scryer GraphQL connector implementing the unified `ArrClient` trait.
///
/// Ships a typed GraphQL client ready to test and refine directly against a live Scryer GraphQL endpoint.
pub struct ScryerClient {
    http: Client,
    endpoint: String,
    api_key: String,
    quality_profile_id: String,
    root_folder_path: String,
}

impl ScryerClient {
    pub fn new(http: Client, cfg: &ScryerConfig) -> Self {
        Self {
            http,
            endpoint: cfg.url.trim().to_string(),
            api_key: cfg.api_key.expose().trim().to_string(),
            quality_profile_id: cfg.quality_profile_id.clone(),
            root_folder_path: cfg.root_folder_path.clone(),
        }
    }

    async fn execute_graphql<T: for<'de> Deserialize<'de>>(
        &self,
        query: &str,
        variables: serde_json::Value,
    ) -> Result<T> {
        let mut req = self
            .http
            .post(&self.endpoint)
            .timeout(REQUEST_TIMEOUT)
            .json(&GraphQlRequest { query, variables });

        if !self.api_key.is_empty() {
            req = req.bearer_auth(&self.api_key);
        }

        let envelope: GraphQlResponse<T> = req
            .send()
            .await
            .map_err(|e| e.without_url())
            .context("failed to POST GraphQL request to Scryer")?
            .error_for_status()
            .map_err(|e| e.without_url())
            .context("Scryer GraphQL endpoint returned HTTP error")?
            .json()
            .await
            .context("failed to decode Scryer GraphQL JSON envelope")?;

        if let Some(errors) = envelope.errors
            && !errors.is_empty()
        {
            let msg = errors
                .into_iter()
                .map(|e| e.message)
                .collect::<Vec<_>>()
                .join("; ");
            bail!("Scryer GraphQL error: {msg}");
        }

        envelope
            .data
            .context("Scryer GraphQL response contained neither data nor errors")
    }
}

#[async_trait]
impl ArrClient for ScryerClient {
    fn source_name(&self) -> &'static str {
        "scryer"
    }

    async fn health_check(&self) -> Result<ConnectorHealth> {
        let data: TypenameResponse = self
            .execute_graphql("query CineGraphPing { __typename }", json!({}))
            .await?;

        Ok(ConnectorHealth {
            source: "scryer".to_string(),
            ok: true,
            version: None,
            message: format!("Scryer GraphQL reachable (root: {})", data.typename),
        })
    }

    async fn fetch_library(&self) -> Result<Vec<ArrLibraryItem>> {
        const LIBRARY_QUERY: &str = r#"
            query CineGraphMoviesLibrary {
                movies {
                    id
                    imdbId
                    tmdbId
                    monitored
                    hasFile
                    resolution
                }
                downloadQueue {
                    movieId
                    status
                }
            }
        "#;

        let data: ScryerLibraryData = self.execute_graphql(LIBRARY_QUERY, json!({})).await?;
        Ok(map_scryer_library(data))
    }

    async fn add_movie(&self, req: &AddMovieRequest) -> Result<AddMovieResponse> {
        let imdb_id = match parse_valid_imdb_id(&req.imdb_id) {
            Some(id) => id,
            None => bail!("invalid imdb_id for Scryer add_movie"),
        };

        const ADD_MOVIE_MUTATION: &str = r#"
            mutation CineGraphAddMovie($input: AddMovieInput!) {
                addMovie(input: $input) {
                    id
                    title
                    monitored
                }
            }
        "#;

        let effective_profile_id = req
            .quality_profile_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.quality_profile_id);

        let variables = json!({
            "input": {
                "imdbId": imdb_id,
                "tmdbId": req.tmdb_id,
                "title": req.title,
                "year": req.year,
                "qualityProfileId": effective_profile_id,
                "rootFolderPath": self.root_folder_path,
                "monitored": true,
                "searchNow": req.search_now,
            }
        });

        let data: ScryerAddMovieData = self.execute_graphql(ADD_MOVIE_MUTATION, variables).await?;
        Ok(AddMovieResponse {
            source: "scryer".to_string(),
            arr_id: data.add_movie.id,
            title: data.add_movie.title,
            monitored: data.add_movie.monitored,
            quality_profile_id: (!effective_profile_id.is_empty())
                .then(|| effective_profile_id.to_string()),
            quality_profile_name: None,
            profile_from_transfer_guide: false,
            recommended_edition: None,
        })
    }

    async fn update_quality_profile(&self, arr_id: &str, profile_id: &str) -> Result<()> {
        let movie_id = arr_id.trim();
        let prof_id = profile_id.trim();
        if movie_id.is_empty() || prof_id.is_empty() {
            bail!("Scryer update_quality_profile requires non-empty movie and profile IDs");
        }

        const UPDATE_PROFILE_MUTATION: &str = r#"
            mutation CineGraphUpdateMovieProfile($id: ID!, $qualityProfileId: String!) {
                updateMovie(id: $id, input: { qualityProfileId: $qualityProfileId }) {
                    id
                }
            }
        "#;

        let _: serde_json::Value = self
            .execute_graphql(
                UPDATE_PROFILE_MUTATION,
                json!({ "id": movie_id, "qualityProfileId": prof_id }),
            )
            .await?;
        Ok(())
    }

    async fn set_monitored(&self, arr_id: &str, monitored: bool) -> Result<()> {
        let movie_id = arr_id.trim();
        if movie_id.is_empty() {
            bail!("Scryer set_monitored requires non-empty movie id");
        }
        const UPDATE_MONITORED_MUTATION: &str = r#"
            mutation CineGraphUpdateMovieMonitored($id: ID!, $monitored: Boolean!) {
                updateMovie(id: $id, input: { monitored: $monitored }) {
                    id
                }
            }
        "#;
        let _: serde_json::Value = self
            .execute_graphql(
                UPDATE_MONITORED_MUTATION,
                json!({ "id": movie_id, "monitored": monitored }),
            )
            .await?;
        Ok(())
    }

    async fn trigger_movies_search(&self, arr_ids: &[String]) -> Result<()> {
        if arr_ids.is_empty() {
            return Ok(());
        }
        const SEARCH_MUTATION: &str = r#"
            mutation CineGraphSearchMovie($id: ID!) {
                searchMovie(id: $id) {
                    id
                }
            }
        "#;
        for raw in arr_ids {
            let movie_id = raw.trim();
            if movie_id.is_empty() {
                continue;
            }
            let _: serde_json::Value = self
                .execute_graphql(SEARCH_MUTATION, json!({ "id": movie_id }))
                .await?;
        }
        Ok(())
    }

    async fn delete_movie_file(&self, _arr_id: &str) -> Result<bool> {
        bail!("Removing existing movie files before search is currently supported for Radarr only")
    }

    async fn fetch_releases(&self, _arr_id: &str) -> Result<Vec<ArrReleaseCandidate>> {
        bail!("Interactive release search is currently supported for Radarr only")
    }

    async fn grab_release(&self, _guid: &str, _indexer_id: i64) -> Result<()> {
        bail!("Interactive release grab is currently supported for Radarr only")
    }

    async fn fetch_movies_by_ids(
        &self,
        arr_ids: &[String],
        _profile_names: &HashMap<String, String>,
    ) -> Result<Vec<ArrLibraryItem>> {
        let wanted: HashSet<&str> = arr_ids.iter().map(|s| s.trim()).collect();
        let all = self.fetch_library().await?;
        Ok(all
            .into_iter()
            .filter(|m| wanted.contains(m.arr_id.as_str()))
            .collect())
    }
}

fn is_active_scryer_download(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "downloading" | "queued" | "paused" | "delay" | "importing" | "importpending"
    )
}

fn map_scryer_library(data: ScryerLibraryData) -> Vec<ArrLibraryItem> {
    let downloading: HashSet<String> = data
        .download_queue
        .into_iter()
        .filter(|q| is_active_scryer_download(&q.status))
        .filter_map(|q| q.movie_id)
        .collect();

    data.movies
        .into_iter()
        .map(|m| {
            let is_downloading = downloading.contains(&m.id);
            let quality_rank = if m.has_file {
                crate::connectors::compute_quality_rank(
                    m.quality_name.as_deref(),
                    m.resolution.as_deref(),
                )
            } else {
                0
            };
            let hdr_format = if m.has_file {
                crate::connectors::normalize_hdr_format(
                    m.hdr_format.as_deref(),
                    None,
                    m.relative_path.as_deref(),
                )
            } else {
                None
            };
            let audio_format = if m.has_file {
                crate::connectors::normalize_audio_format(
                    m.audio_format.as_deref(),
                    None,
                    m.relative_path.as_deref(),
                )
            } else {
                None
            };
            ArrLibraryItem {
                imdb_id: m.imdb_id.as_deref().and_then(parse_valid_imdb_id),
                tmdb_id: m.tmdb_id,
                title: None,
                year: None,
                arr_id: m.id,
                monitored: m.monitored,
                has_file: m.has_file,
                is_downloading,
                is_available: None,
                release_status: None,
                home_release_date: None,
                resolution: m.resolution,
                quality_profile_id: m.quality_profile_id,
                quality_profile_name: m.quality_profile_name,
                file_edition: m.edition,
                file_runtime_min: None,
                relative_path: m.relative_path,
                size_on_disk_bytes: m.size_on_disk_bytes,
                quality_name: m.quality_name,
                quality_rank,
                hdr_format,
                audio_format,
                audio_languages: Vec::new(),
                subtitle_languages: Vec::new(),
                date_added: m.date_added,
            }
        })
        .collect()
}

#[derive(Debug, Serialize)]
struct GraphQlRequest<'a> {
    query: &'a str,
    variables: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct GraphQlResponse<T> {
    data: Option<T>,
    errors: Option<Vec<GraphQlError>>,
}

#[derive(Debug, Deserialize)]
struct GraphQlError {
    message: String,
}

#[derive(Debug, Deserialize)]
struct TypenameResponse {
    #[serde(rename = "__typename")]
    typename: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScryerLibraryData {
    #[serde(default)]
    movies: Vec<ScryerMovieNode>,
    #[serde(default)]
    download_queue: Vec<ScryerQueueNode>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScryerMovieNode {
    id: String,
    imdb_id: Option<String>,
    tmdb_id: Option<i64>,
    #[serde(default)]
    monitored: bool,
    #[serde(default)]
    has_file: bool,
    resolution: Option<String>,
    quality_profile_id: Option<String>,
    quality_profile_name: Option<String>,
    edition: Option<String>,
    relative_path: Option<String>,
    size_on_disk_bytes: Option<i64>,
    quality_name: Option<String>,
    hdr_format: Option<String>,
    audio_format: Option<String>,
    date_added: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScryerQueueNode {
    movie_id: Option<String>,
    #[serde(default)]
    status: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScryerAddMovieData {
    add_movie: ScryerAddedMovie,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScryerAddedMovie {
    id: String,
    title: String,
    #[serde(default)]
    monitored: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_scryer_graphql_payload_with_strict_active_download_allowlist() {
        let json_payload = r#"{
            "movies": [
                { "id": "m1", "imdbId": "tt0133093", "tmdbId": 603, "monitored": true, "hasFile": true, "resolution": "2160p" },
                { "id": "m2", "imdbId": "tt1856101", "tmdbId": 335984, "monitored": true, "hasFile": false, "resolution": null },
                { "id": "m3", "imdbId": "tt0068646", "tmdbId": 238, "monitored": true, "hasFile": false, "resolution": null },
                { "id": "m4", "imdbId": "tt0110912", "tmdbId": 680, "monitored": true, "hasFile": false, "resolution": null }
            ],
            "downloadQueue": [
                { "movieId": "m2", "status": "downloading" },
                { "movieId": "m3", "status": "" },
                { "movieId": "m4", "status": "warning" }
            ]
        }"#;

        let parsed: ScryerLibraryData = serde_json::from_str(json_payload).unwrap();
        let items = map_scryer_library(parsed);
        assert_eq!(items.len(), 4);
        assert!(items[0].has_file);
        assert!(!items[0].is_downloading);
        assert!(!items[1].has_file);
        assert!(items[1].is_downloading);
        assert!(
            !items[2].is_downloading,
            "empty status must not be treated as downloading"
        );
        assert!(
            !items[3].is_downloading,
            "warning status must not be treated as downloading"
        );
    }

    #[tokio::test]
    async fn scryer_add_movie_rejects_invalid_imdb_id() {
        let client = ScryerClient::new(Client::new(), &ScryerConfig::default());
        let err = client
            .add_movie(&AddMovieRequest {
                imdb_id: "not-an-id".into(),
                tmdb_id: None,
                title: "Test".into(),
                year: None,
                search_now: false,
                quality_profile_override: None,
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("invalid imdb_id"));
    }
}
