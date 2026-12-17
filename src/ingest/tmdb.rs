// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::{Client, Response, StatusCode};
use serde::Deserialize;
use tokio::sync::Semaphore;
use tracing::{debug, warn};

use crate::config::TmdbConfig;
use crate::db::Database;
use crate::db::credits::{CreditInput, KeywordInput, PersonInput, TmdbEnrichmentInput};
use crate::db::library::parse_valid_imdb_id;
use crate::engine::scoring::ScoringConfig;
use crate::ingest::{JobHub, JobStatus};

const TMDB_API_BASE: &str = "https://api.themoviedb.org/3";
const MAX_RETRY_ATTEMPTS: usize = 3;

#[derive(Debug, Clone)]
pub struct TmdbBatchStats {
    pub attempted: usize,
    pub enriched: usize,
    pub failed: usize,
}

pub struct TmdbClient {
    http: Client,
    base_url: String,
    api_key: String,
    rate_limit: Duration,
    paid: bool,
}

impl TmdbClient {
    pub fn new(http: Client, cfg: &TmdbConfig) -> Self {
        Self::with_base_url(http, cfg, TMDB_API_BASE)
    }

    /// Creates a TMDB client targeting a custom base URL (used in offline mock-server tests).
    pub fn with_base_url(http: Client, cfg: &TmdbConfig, base_url: impl Into<String>) -> Self {
        let raw = cfg.api_key.expose().trim();
        let cleaned = raw
            .strip_prefix("Bearer ")
            .or_else(|| raw.strip_prefix("bearer "))
            .unwrap_or(raw)
            .trim();
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: cleaned.to_string(),
            rate_limit: Duration::from_millis(if cfg.paid {
                cfg.rate_limit_ms.clamp(20, 100)
            } else {
                cfg.rate_limit_ms.max(50)
            }),
            paid: cfg.paid,
        }
    }

    pub fn is_configured(&self) -> bool {
        !self.api_key.is_empty()
    }

    fn is_bearer_token(&self) -> bool {
        self.api_key.contains('.') || self.api_key.len() > 64
    }

    /// Sends a TMDB GET request supporting both v3 API keys (`?api_key=`) and v4 Read Access
    /// Tokens (`Authorization: Bearer`), returning `Ok(None)` on HTTP 404 and stripping URLs
    /// from all errors so credentials never leak.
    async fn send_get_optional(
        &self,
        path: &str,
        extra_query: &[(&str, &str)],
    ) -> Result<Option<Response>> {
        let endpoint = format!("{}{path}", self.base_url);
        let mut backoff = Duration::from_millis(500);

        for attempt in 0..MAX_RETRY_ATTEMPTS {
            let mut req = self.http.get(&endpoint).timeout(Duration::from_secs(20));
            if self.is_bearer_token() {
                req = req.bearer_auth(&self.api_key);
                if !extra_query.is_empty() {
                    req = req.query(extra_query);
                }
            } else {
                let mut query: Vec<(&str, &str)> = Vec::with_capacity(extra_query.len() + 1);
                query.extend_from_slice(extra_query);
                query.push(("api_key", &self.api_key));
                req = req.query(&query);
            }

            let resp_res = req.send().await.map_err(|e| e.without_url());

            match resp_res {
                Ok(resp) => {
                    let status = resp.status();
                    if status == StatusCode::NOT_FOUND {
                        return Ok(None);
                    }
                    if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                        if attempt + 1 < MAX_RETRY_ATTEMPTS {
                            let wait = retry_after_delay(&resp).unwrap_or(backoff);
                            tokio::time::sleep(wait.min(Duration::from_secs(10))).await;
                            backoff = backoff.saturating_mul(2);
                            continue;
                        }
                        bail!("TMDB API returned HTTP {}", status.as_u16());
                    }
                    if !status.is_success() {
                        bail!("TMDB API returned HTTP {}", status.as_u16());
                    }
                    return Ok(Some(resp));
                }
                Err(err) => {
                    if attempt + 1 < MAX_RETRY_ATTEMPTS {
                        tokio::time::sleep(backoff).await;
                        backoff = backoff.saturating_mul(2);
                        continue;
                    }
                    return Err(anyhow::Error::new(err).context("TMDB network request failed"));
                }
            }
        }

        bail!("TMDB request exhausted retry attempts")
    }

    async fn send_get(&self, path: &str, extra_query: &[(&str, &str)]) -> Result<Response> {
        self.send_get_optional(path, extra_query)
            .await?
            .ok_or_else(|| anyhow::anyhow!("TMDB API returned HTTP 404"))
    }

    /// Verifies that the configured TMDB API key or Read Access Token authenticates cleanly.
    pub async fn health_check(&self) -> Result<crate::connectors::ConnectorHealth> {
        if !self.is_configured() {
            return Ok(crate::connectors::ConnectorHealth {
                source: "tmdb".to_string(),
                ok: false,
                version: None,
                message: "Not configured".to_string(),
            });
        }
        self.send_get("/configuration", &[]).await?;
        let auth_kind = if self.is_bearer_token() {
            "v4 Bearer token"
        } else {
            "v3 API key"
        };
        Ok(crate::connectors::ConnectorHealth {
            source: "tmdb".to_string(),
            ok: true,
            version: Some(auth_kind.to_string()),
            message: format!("Connected ({auth_kind})"),
        })
    }

    /// Resolves a validated IMDb ID (`tt...`) to a TMDB movie ID via `/find/{imdb_id}`.
    pub async fn find_tmdb_id(&self, raw_imdb_id: &str) -> Result<Option<i64>> {
        if !self.is_configured() {
            bail!("TMDB api_key is not configured in config.toml");
        }
        let Some(imdb_id) = parse_valid_imdb_id(raw_imdb_id) else {
            bail!("invalid IMDb ID format");
        };

        let Some(resp) = self
            .send_get_optional(
                &format!("/find/{imdb_id}"),
                &[("external_source", "imdb_id")],
            )
            .await?
        else {
            return Ok(None);
        };

        let parsed: TmdbFindResponse = resp
            .json()
            .await
            .map_err(|e| e.without_url())
            .context("failed to decode TMDB /find response")?;

        Ok(parsed
            .movie_results
            .first()
            .map(|m| m.id)
            .filter(|&id| id > 0))
    }

    /// Fetches full TMDB movie metadata + credits + keywords in a single API call.
    pub async fn fetch_movie_enrichment(
        &self,
        raw_imdb_id: &str,
        known_tmdb_id: Option<i64>,
    ) -> Result<Option<TmdbEnrichmentInput>> {
        let Some(imdb_id) = parse_valid_imdb_id(raw_imdb_id) else {
            bail!("invalid IMDb ID format");
        };

        let mut resolved_from_find = false;
        let tmdb_id = match known_tmdb_id.filter(|&id| id > 0) {
            Some(id) => id,
            None => {
                resolved_from_find = true;
                let found = self.find_tmdb_id(&imdb_id).await?;
                tokio::time::sleep(self.rate_limit).await;
                match found {
                    Some(id) => id,
                    None => return Ok(None),
                }
            }
        };

        let mut resp_opt = self
            .send_get_optional(
                &format!("/movie/{tmdb_id}"),
                &[("append_to_response", "credits,keywords,recommendations")],
            )
            .await?;

        // If a stored TMDB ID (e.g. from Radarr) returned HTTP 404 because TMDB deleted/merged it,
        // fall back once to `/find/{imdb_id}` before marking the title not-found.
        if resp_opt.is_none() && !resolved_from_find {
            tokio::time::sleep(self.rate_limit).await;
            if let Some(new_id) = self.find_tmdb_id(&imdb_id).await?
                && new_id != tmdb_id
            {
                tokio::time::sleep(self.rate_limit).await;
                resp_opt = self
                    .send_get_optional(
                        &format!("/movie/{new_id}"),
                        &[("append_to_response", "credits,keywords,recommendations")],
                    )
                    .await?;
            }
        }

        let Some(resp) = resp_opt else {
            return Ok(None);
        };

        let details: TmdbMovieDetails = resp
            .json()
            .await
            .map_err(|e| e.without_url())
            .context("failed to decode TMDB movie details JSON")?;

        Ok(Some(map_tmdb_details(&imdb_id, details)))
    }

    /// Enriches a single movie on demand and persists it to SQLite (stamping not-found to avoid starvation).
    pub async fn enrich_one(
        &self,
        db: &Database,
        scoring: &ScoringConfig,
        imdb_id: &str,
        known_tmdb_id: Option<i64>,
    ) -> Result<bool> {
        let Some(enrichment) = self.fetch_movie_enrichment(imdb_id, known_tmdb_id).await? else {
            let db_stamp = db.clone();
            let id_owned = imdb_id.to_string();
            let _ =
                tokio::task::spawn_blocking(move || db_stamp.stamp_tmdb_not_found(&id_owned)).await;
            return Ok(false);
        };
        let db_clone = db.clone();
        let scoring_clone = scoring.clone();
        tokio::task::spawn_blocking(move || {
            db_clone.save_tmdb_enrichment(&enrichment, &scoring_clone)
        })
        .await
        .context("tmdb save task panicked")??;
        Ok(true)
    }

    /// Concurrent polite TMDB enricher (~15–20 req/s, well within TMDB free limits).
    /// When `library_only` is true, enriches all owned/monitored library films (up to `limit`, max 10k).
    pub async fn enrich_batch_scoped(
        &self,
        db: &Database,
        scoring: &ScoringConfig,
        library_only: bool,
        limit: usize,
        hub: &JobHub,
        job_id: &str,
    ) -> Result<TmdbBatchStats> {
        if !self.is_configured() {
            bail!("TMDB api_key is not configured in config.toml");
        }

        let db_clone = db.clone();
        let candidates = tokio::task::spawn_blocking(move || {
            if library_only {
                db_clone.list_library_movies_needing_tmdb(limit)
            } else {
                db_clone.list_movies_needing_tmdb(limit)
            }
        })
        .await
        .context("tmdb queue query panicked")??;

        let total = candidates.len();
        if total == 0 {
            return Ok(TmdbBatchStats {
                attempted: 0,
                enriched: 0,
                failed: 0,
            });
        }

        let scope_label = if library_only { "library" } else { "catalog" };
        hub.progress(
            job_id,
            "tmdb_enrich",
            JobStatus::Running,
            "enriching",
            format!("Enriching {total} {scope_label} film(s) from TMDB (credits, keywords & recommendations)…"),
            0,
            Some(total as u64),
        );

        let concurrency = if self.paid {
            16
        } else if library_only {
            8
        } else {
            4
        };
        let sem = Arc::new(Semaphore::new(concurrency));
        let auth_failed = Arc::new(AtomicBool::new(false));
        let circuit_open = Arc::new(AtomicBool::new(false));
        let consecutive_errors = Arc::new(AtomicUsize::new(0));
        let enriched = Arc::new(AtomicUsize::new(0));
        let failed = Arc::new(AtomicUsize::new(0));
        let processed = Arc::new(AtomicUsize::new(0));
        let pace = if self.paid {
            Duration::from_millis(20)
        } else {
            self.rate_limit.max(Duration::from_millis(50))
        };

        let client_http = self.http.clone();
        let client_key = self.api_key.clone();
        let client_rl = self.rate_limit;
        let client_paid = self.paid;

        let mut handles = Vec::with_capacity(total);
        for (idx, (imdb_id, known_tmdb_id)) in candidates.into_iter().enumerate() {
            if auth_failed.load(Ordering::Relaxed) || circuit_open.load(Ordering::Relaxed) {
                break;
            }
            let permit = sem.clone().acquire_owned().await?;
            if auth_failed.load(Ordering::Relaxed) || circuit_open.load(Ordering::Relaxed) {
                drop(permit);
                break;
            }
            if idx > 0 {
                tokio::time::sleep(pace).await;
            }

            let worker_client = TmdbClient {
                http: client_http.clone(),
                base_url: self.base_url.clone(),
                api_key: client_key.clone(),
                rate_limit: client_rl,
                paid: client_paid,
            };
            let db_w = db.clone();
            let scoring_w = scoring.clone();
            let hub_w = hub.clone();
            let job_id_w = job_id.to_string();
            let auth_flag = Arc::clone(&auth_failed);
            let cb_flag = Arc::clone(&circuit_open);
            let consec_c = Arc::clone(&consecutive_errors);
            let enr_c = Arc::clone(&enriched);
            let fail_c = Arc::clone(&failed);
            let proc_c = Arc::clone(&processed);

            handles.push(tokio::spawn(async move {
                let _permit = permit;
                if auth_flag.load(Ordering::Relaxed) || cb_flag.load(Ordering::Relaxed) {
                    return;
                }
                match worker_client
                    .enrich_one(&db_w, &scoring_w, &imdb_id, known_tmdb_id)
                    .await
                {
                    Ok(true) => {
                        consec_c.store(0, Ordering::Relaxed);
                        enr_c.fetch_add(1, Ordering::Relaxed);
                        debug!(imdb_id, "TMDB enriched movie");
                    }
                    Ok(false) => {
                        consec_c.store(0, Ordering::Relaxed);
                        debug!(imdb_id, "TMDB match not found (stamped)");
                    }
                    Err(err) => {
                        fail_c.fetch_add(1, Ordering::Relaxed);
                        warn!(imdb_id, error = %err, "TMDB enrichment failed");
                        if err.to_string().contains("HTTP 401") {
                            auth_flag.store(true, Ordering::Relaxed);
                        } else if consec_c.fetch_add(1, Ordering::Relaxed) + 1 >= 8 {
                            warn!("TMDB circuit breaker opened after 8 consecutive errors");
                            cb_flag.store(true, Ordering::Relaxed);
                        }
                    }
                }
                let done = proc_c.fetch_add(1, Ordering::Relaxed) + 1;
                if done.is_multiple_of(10) || done == total {
                    let e = enr_c.load(Ordering::Relaxed);
                    let f = fail_c.load(Ordering::Relaxed);
                    hub_w.progress(
                        &job_id_w,
                        "tmdb_enrich",
                        JobStatus::Running,
                        "enriching",
                        format!("TMDB enriched {e}/{total} (failed: {f})…"),
                        done as u64,
                        Some(total as u64),
                    );
                }
            }));
        }

        for h in handles {
            let _ = h.await;
        }

        if auth_failed.load(Ordering::Relaxed) {
            bail!(
                "TMDB returned HTTP 401 Unauthorized — check API key or Read Access Token in Settings"
            );
        }

        Ok(TmdbBatchStats {
            attempted: total,
            enriched: enriched.load(Ordering::Relaxed),
            failed: failed.load(Ordering::Relaxed),
        })
    }
}

fn retry_after_delay(resp: &Response) -> Option<Duration> {
    resp.headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

pub fn map_tmdb_crew_job(job: &str) -> Option<&'static str> {
    match job.trim() {
        "Director" => Some("director"),
        "Director of Photography" | "Cinematography" => Some("cinematographer"),
        "Original Music Composer" | "Composer" => Some("composer"),
        "Screenplay" | "Writer" | "Story" | "Teleplay" => Some("writer"),
        "Editor" => Some("editor"),
        _ => None,
    }
}

fn map_tmdb_details(imdb_id: &str, details: TmdbMovieDetails) -> TmdbEnrichmentInput {
    let year = details
        .release_date
        .as_deref()
        .and_then(|d| d.get(..4))
        .and_then(|y| y.parse::<i32>().ok());

    let genres = details.genres.into_iter().map(|g| g.name).collect();
    let countries = details
        .production_countries
        .into_iter()
        .map(|c| c.iso_3166_1)
        .collect();

    let mut credits = Vec::new();
    let mut seen_role_person: HashSet<(i64, &'static str)> = HashSet::new();

    if let Some(c) = details.credits {
        let mut has_explicit_composer = false;
        let mut music_fallback: Vec<(usize, TmdbCrewMember)> = Vec::new();

        for (idx, crew) in c.crew.into_iter().enumerate() {
            if let Some(role) = map_tmdb_crew_job(&crew.job) {
                if role == "composer" {
                    has_explicit_composer = true;
                }
                if seen_role_person.insert((crew.id, role)) {
                    credits.push(CreditInput {
                        person: PersonInput {
                            tmdb_person_id: crew.id,
                            imdb_nconst: None,
                            name: crew.name,
                            profile_path: crew.profile_path,
                        },
                        role: role.to_string(),
                        billing_order: idx as i32,
                    });
                }
            } else if crew.job.trim() == "Music" {
                music_fallback.push((idx, crew));
            }
        }

        // Only treat generic TMDB "Music" credits as score composer when a film has no
        // explicit "Original Music Composer"/"Composer" AND at most 2 "Music" entries
        // (avoids pulling licensed soundtrack songwriters into the composer edge).
        if !has_explicit_composer && music_fallback.len() <= 2 {
            for (idx, crew) in music_fallback {
                if seen_role_person.insert((crew.id, "composer")) {
                    credits.push(CreditInput {
                        person: PersonInput {
                            tmdb_person_id: crew.id,
                            imdb_nconst: None,
                            name: crew.name,
                            profile_path: crew.profile_path,
                        },
                        role: "composer".to_string(),
                        billing_order: idx as i32,
                    });
                }
            }
        }

        for (idx, member) in c.cast.into_iter().take(8).enumerate() {
            if seen_role_person.insert((member.id, "cast")) {
                credits.push(CreditInput {
                    person: PersonInput {
                        tmdb_person_id: member.id,
                        imdb_nconst: None,
                        name: member.name,
                        profile_path: member.profile_path,
                    },
                    role: "cast".to_string(),
                    billing_order: member.order.unwrap_or(idx as i32),
                });
            }
        }
    }

    let keywords = details
        .keywords
        .map(|k| {
            k.keywords
                .into_iter()
                .map(|kw| KeywordInput {
                    keyword_id: kw.id,
                    keyword_name: kw.name,
                })
                .collect()
        })
        .unwrap_or_default();

    let recommended_tmdb_ids: Vec<i64> = details
        .recommendations
        .map(|r| {
            let mut seen = HashSet::new();
            r.results
                .into_iter()
                .map(|m| m.id)
                .filter(|&id| id > 0 && id != details.id && seen.insert(id))
                .take(20)
                .collect()
        })
        .unwrap_or_default();

    TmdbEnrichmentInput {
        imdb_id: imdb_id.to_string(),
        tmdb_id: details.id,
        title: details.title,
        original_title: details.original_title,
        year,
        runtime_min: details.runtime.filter(|&r| (1..=10_000).contains(&r)),
        genres,
        countries,
        original_lang: details.original_language,
        poster_path: details.poster_path,
        backdrop_path: details.backdrop_path,
        overview: details.overview.filter(|s| !s.trim().is_empty()),
        tagline: details.tagline.filter(|s| !s.trim().is_empty()),
        tmdb_collection_id: details
            .belongs_to_collection
            .as_ref()
            .map(|c| c.id)
            .filter(|&id| id > 0),
        tmdb_collection_name: details
            .belongs_to_collection
            .as_ref()
            .map(|c| c.name.trim().to_string())
            .filter(|s| !s.is_empty()),
        tmdb_collection_poster: details
            .belongs_to_collection
            .and_then(|c| c.poster_path)
            .filter(|s| !s.trim().is_empty()),
        tmdb_rating: details
            .vote_average
            .filter(|&v| v.is_finite() && v > 0.0)
            .map(|v| v.clamp(0.0, 10.0)),
        tmdb_votes: details.vote_count.filter(|&v| v > 0),
        credits,
        keywords,
        recommended_tmdb_ids,
    }
}

#[derive(Debug, Deserialize)]
struct TmdbFindResponse {
    #[serde(default)]
    movie_results: Vec<TmdbFindMovie>,
}

#[derive(Debug, Deserialize)]
struct TmdbFindMovie {
    id: i64,
}

#[derive(Debug, Deserialize)]
struct TmdbMovieDetails {
    id: i64,
    title: Option<String>,
    original_title: Option<String>,
    release_date: Option<String>,
    runtime: Option<i32>,
    original_language: Option<String>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    overview: Option<String>,
    tagline: Option<String>,
    belongs_to_collection: Option<TmdbCollectionInfo>,
    vote_average: Option<f64>,
    vote_count: Option<i64>,
    #[serde(default)]
    genres: Vec<TmdbNamedItem>,
    #[serde(default)]
    production_countries: Vec<TmdbCountry>,
    credits: Option<TmdbCredits>,
    keywords: Option<TmdbKeywordsWrapper>,
    recommendations: Option<TmdbRecommendationsWrapper>,
}

#[derive(Debug, Deserialize)]
struct TmdbRecommendationsWrapper {
    #[serde(default)]
    results: Vec<TmdbFindMovie>,
}

#[derive(Debug, Deserialize)]
struct TmdbCollectionInfo {
    id: i64,
    name: String,
    poster_path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TmdbNamedItem {
    name: String,
}

#[derive(Debug, Deserialize)]
struct TmdbCountry {
    iso_3166_1: String,
}

#[derive(Debug, Deserialize)]
struct TmdbCredits {
    #[serde(default)]
    cast: Vec<TmdbCastMember>,
    #[serde(default)]
    crew: Vec<TmdbCrewMember>,
}

#[derive(Debug, Deserialize)]
struct TmdbCastMember {
    id: i64,
    name: String,
    order: Option<i32>,
    profile_path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TmdbCrewMember {
    id: i64,
    name: String,
    job: String,
    profile_path: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TmdbKeywordsWrapper {
    #[serde(default)]
    keywords: Vec<TmdbKeyword>,
}

#[derive(Debug, Deserialize)]
struct TmdbKeyword {
    id: i64,
    name: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SecretString;

    #[test]
    fn maps_tmdb_crew_roles_including_dp_and_composer() {
        assert_eq!(map_tmdb_crew_job("Director"), Some("director"));
        assert_eq!(
            map_tmdb_crew_job("Director of Photography"),
            Some("cinematographer")
        );
        assert_eq!(
            map_tmdb_crew_job("Original Music Composer"),
            Some("composer")
        );
        assert_eq!(map_tmdb_crew_job("Screenplay"), Some("writer"));
        assert_eq!(map_tmdb_crew_job("Editor"), Some("editor"));
        assert_eq!(map_tmdb_crew_job("Best Boy Grip"), None);
    }

    #[tokio::test]
    async fn tmdb_rejects_invalid_imdb_id_and_never_leaks_api_key() {
        let cfg = TmdbConfig {
            api_key: SecretString::new("TMDB_SENTINEL_SECRET_999"),
            rate_limit_ms: 50,
            paid: false,
        };
        let client = TmdbClient::new(Client::new(), &cfg);
        let err = client.find_tmdb_id("../account").await.unwrap_err();
        let msg = format!("{err:#}");
        assert!(!msg.contains("TMDB_SENTINEL_SECRET_999"));
    }
}
