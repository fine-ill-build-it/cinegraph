// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use tokio::sync::Semaphore;
use tracing::{debug, warn};

use crate::config::OmdbConfig;
use crate::db::Database;
use crate::db::credits::OmdbEnrichmentInput;
use crate::db::library::parse_valid_imdb_id;
use crate::engine::scoring::ScoringConfig;
use crate::ingest::{JobHub, JobStatus};

const OMDB_API_BASE: &str = "https://www.omdbapi.com/";
const MAX_RETRY_ATTEMPTS: usize = 3;
/// Safe free-tier daily budget for automated OMDb enrichment (free key limit is 1,000/day;
/// reserving 100/day for interactive on-demand movie detail lookups).
pub const OMDB_FREE_TIER_DAILY_BUDGET: usize = 900;

/// Returns `(used_today, daily_budget)` for OMDb requests on the current UTC date.
pub fn omdb_daily_usage(db: &Database) -> (usize, usize) {
    let today = jiff::tz::Offset::UTC
        .to_datetime(jiff::Timestamp::now())
        .date()
        .to_string();
    let saved_date = db.get_meta("omdb_daily_date").ok().flatten();
    if saved_date.as_deref() != Some(today.as_str()) {
        return (0, OMDB_FREE_TIER_DAILY_BUDGET);
    }
    let used = db
        .get_meta("omdb_daily_count")
        .ok()
        .flatten()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    (used, OMDB_FREE_TIER_DAILY_BUDGET)
}

fn record_omdb_daily_usage(db: &Database, delta: usize, mark_exhausted: bool) {
    let today = jiff::tz::Offset::UTC
        .to_datetime(jiff::Timestamp::now())
        .date()
        .to_string();
    let (cur, limit) = omdb_daily_usage(db);
    let next = if mark_exhausted {
        limit
    } else {
        cur.saturating_add(delta)
    };
    let _ = db.set_meta("omdb_daily_date", &today);
    let _ = db.set_meta("omdb_daily_count", &next.to_string());
}

#[derive(Debug, Clone)]
pub struct OmdbBatchStats {
    pub attempted: usize,
    pub enriched: usize,
    pub failed: usize,
    pub budget_exhausted: bool,
}

#[derive(Debug, PartialEq)]
pub enum OmdbLookupOutcome {
    Found(OmdbEnrichmentInput),
    NotFound,
    RateLimited,
}

pub struct OmdbClient {
    http: Client,
    base_url: String,
    api_key: String,
    rate_limit: Duration,
    recent_refresh_days: i64,
    paid: bool,
}

impl OmdbClient {
    pub fn new(http: Client, cfg: &OmdbConfig) -> Self {
        Self::with_base_url(http, cfg, OMDB_API_BASE)
    }

    /// Creates an OMDb client targeting a custom base URL (used in offline mock-server tests).
    pub fn with_base_url(http: Client, cfg: &OmdbConfig, base_url: impl Into<String>) -> Self {
        Self {
            http,
            base_url: base_url.into(),
            api_key: cfg.api_key.expose().to_string(),
            rate_limit: Duration::from_millis(if cfg.paid {
                cfg.rate_limit_ms.clamp(25, 100)
            } else {
                cfg.rate_limit_ms.max(50)
            }),
            recent_refresh_days: cfg.recent_refresh_days.clamp(1, 3650),
            paid: cfg.paid,
        }
    }

    pub fn is_configured(&self) -> bool {
        !self.api_key.is_empty()
    }

    /// Verifies that the configured OMDb API key is active and accepted by omdbapi.com.
    pub async fn health_check(&self) -> Result<crate::connectors::ConnectorHealth> {
        if !self.is_configured() {
            return Ok(crate::connectors::ConnectorHealth {
                source: "omdb".to_string(),
                ok: false,
                version: None,
                message: "Not configured".to_string(),
            });
        }
        match self.fetch_scores("tt0111161").await? {
            OmdbLookupOutcome::Found(_) | OmdbLookupOutcome::NotFound => {
                Ok(crate::connectors::ConnectorHealth {
                    source: "omdb".to_string(),
                    ok: true,
                    version: None,
                    message: if self.paid {
                        "Connected (Paid / Unlimited key active)".to_string()
                    } else {
                        "Connected (API key active)".to_string()
                    },
                })
            }
            OmdbLookupOutcome::RateLimited => Ok(crate::connectors::ConnectorHealth {
                source: "omdb".to_string(),
                ok: false,
                version: None,
                message: "Daily limit reached (resets tomorrow UTC)".to_string(),
            }),
        }
    }

    /// Fetches RT/Metacritic scores & awards/certification using `.query(...)` and strips URLs
    /// from all `reqwest::Error`s so `apikey` never leaks into logs, HTTP responses, or SSE events.
    pub async fn fetch_scores(&self, raw_imdb_id: &str) -> Result<OmdbLookupOutcome> {
        if !self.is_configured() {
            bail!("OMDb api_key is not configured in config.toml");
        }
        let Some(imdb_id) = parse_valid_imdb_id(raw_imdb_id) else {
            bail!("invalid IMDb ID format");
        };

        let mut backoff = Duration::from_millis(500);
        for attempt in 0..MAX_RETRY_ATTEMPTS {
            let resp_res = self
                .http
                .get(&self.base_url)
                .query(&[
                    ("i", imdb_id.as_str()),
                    ("apikey", self.api_key.as_str()),
                    ("tomatoes", "true"),
                ])
                .timeout(Duration::from_secs(20))
                .send()
                .await
                .map_err(|e| e.without_url());

            match resp_res {
                Ok(resp) => {
                    let status = resp.status();
                    if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                        if attempt + 1 < MAX_RETRY_ATTEMPTS {
                            let delay = resp
                                .headers()
                                .get(reqwest::header::RETRY_AFTER)
                                .and_then(|v| v.to_str().ok())
                                .and_then(|s| s.trim().parse::<u64>().ok())
                                .map(Duration::from_secs)
                                .unwrap_or(backoff)
                                .min(Duration::from_secs(15));
                            tokio::time::sleep(delay).await;
                            backoff = backoff.saturating_mul(2);
                            continue;
                        }
                        bail!("OMDb API returned HTTP {}", status.as_u16());
                    }
                    if !status.is_success() {
                        bail!("OMDb API returned HTTP {}", status.as_u16());
                    }

                    let parsed: OmdbResponse = resp
                        .json()
                        .await
                        .map_err(|e| e.without_url())
                        .context("failed to decode OMDb JSON")?;

                    return Ok(classify_omdb_response(&imdb_id, &parsed));
                }
                Err(err) => {
                    if attempt + 1 < MAX_RETRY_ATTEMPTS {
                        tokio::time::sleep(backoff).await;
                        backoff = backoff.saturating_mul(2);
                        continue;
                    }
                    return Err(anyhow::Error::new(err).context("OMDb network request failed"));
                }
            }
        }

        bail!("OMDb request exhausted retry attempts")
    }

    /// Enriches a single movie only if missing from cache or stale (<2 yr old release).
    pub async fn enrich_one_cached(
        &self,
        db: &Database,
        scoring: &ScoringConfig,
        imdb_id: &str,
    ) -> Result<bool> {
        let db_check = db.clone();
        let id_owned = imdb_id.to_string();
        let days = self.recent_refresh_days;
        let needed =
            tokio::task::spawn_blocking(move || db_check.needs_omdb_enrichment(&id_owned, days))
                .await
                .context("omdb cache check panicked")??;

        if !needed {
            return Ok(false);
        }

        match self.fetch_scores(imdb_id).await? {
            OmdbLookupOutcome::Found(parsed) => {
                let db_save = db.clone();
                let scoring_clone = scoring.clone();
                tokio::task::spawn_blocking(move || {
                    record_omdb_daily_usage(&db_save, 1, false);
                    db_save.save_omdb_enrichment(&parsed, &scoring_clone)
                })
                .await
                .context("omdb save task panicked")??;
                Ok(true)
            }
            OmdbLookupOutcome::NotFound => {
                let db_stamp = db.clone();
                let id_stamp = imdb_id.to_string();
                let _ = tokio::task::spawn_blocking(move || {
                    record_omdb_daily_usage(&db_stamp, 1, false);
                    db_stamp.stamp_omdb_not_found(&id_stamp)
                })
                .await;
                Ok(false)
            }
            OmdbLookupOutcome::RateLimited => {
                bail!("OMDb daily request limit reached");
            }
        }
    }

    pub async fn enrich_batch_scoped(
        &self,
        db: &Database,
        scoring: &ScoringConfig,
        library_only: bool,
        limit: usize,
        hub: &JobHub,
        job_id: &str,
    ) -> Result<OmdbBatchStats> {
        if !self.is_configured() {
            bail!("OMDb api_key is not configured in config.toml");
        }

        let effective_limit = if self.paid {
            limit.clamp(1, 10_000)
        } else {
            let db_budget = db.clone();
            let (used_today, daily_limit) =
                tokio::task::spawn_blocking(move || omdb_daily_usage(&db_budget))
                    .await
                    .context("omdb budget check panicked")?;
            let remaining_budget = daily_limit.saturating_sub(used_today);
            if remaining_budget == 0 {
                return Ok(OmdbBatchStats {
                    attempted: 0,
                    enriched: 0,
                    failed: 0,
                    budget_exhausted: true,
                });
            }
            limit.min(remaining_budget)
        };

        let db_clone = db.clone();
        let days = self.recent_refresh_days;
        let candidates = tokio::task::spawn_blocking(move || {
            if library_only {
                db_clone.list_library_movies_needing_omdb(effective_limit, days)
            } else {
                db_clone.list_movies_needing_omdb(effective_limit, days)
            }
        })
        .await
        .context("omdb queue query panicked")??;

        let total = candidates.len();
        if total == 0 {
            return Ok(OmdbBatchStats {
                attempted: 0,
                enriched: 0,
                failed: 0,
                budget_exhausted: false,
            });
        }

        let scope_label = if library_only { "library" } else { "catalog" };
        hub.progress(
            job_id,
            "omdb_enrich",
            JobStatus::Running,
            "enriching",
            format!("Fetching OMDb (RT, Metacritic & Awards) for {total} {scope_label} film(s)…"),
            0,
            Some(total as u64),
        );

        let concurrency = if self.paid { 8 } else { 1 };
        let pace = if self.paid {
            Duration::from_millis(40)
        } else {
            self.rate_limit
        };
        let sem = Arc::new(Semaphore::new(concurrency));
        let auth_failed = Arc::new(AtomicBool::new(false));
        let rate_limited = Arc::new(AtomicBool::new(false));
        let circuit_open = Arc::new(AtomicBool::new(false));
        let consecutive_errors = Arc::new(AtomicUsize::new(0));
        let enriched = Arc::new(AtomicUsize::new(0));
        let failed = Arc::new(AtomicUsize::new(0));
        let processed = Arc::new(AtomicUsize::new(0));

        let client_http = self.http.clone();
        let client_key = self.api_key.clone();
        let client_rl = self.rate_limit;
        let client_days = self.recent_refresh_days;
        let client_paid = self.paid;

        let mut handles = Vec::with_capacity(total);
        for (idx, imdb_id) in candidates.into_iter().enumerate() {
            if auth_failed.load(Ordering::Relaxed)
                || rate_limited.load(Ordering::Relaxed)
                || circuit_open.load(Ordering::Relaxed)
            {
                break;
            }
            let permit = sem.clone().acquire_owned().await?;
            if auth_failed.load(Ordering::Relaxed)
                || rate_limited.load(Ordering::Relaxed)
                || circuit_open.load(Ordering::Relaxed)
            {
                drop(permit);
                break;
            }
            if idx > 0 {
                tokio::time::sleep(pace).await;
            }

            let worker = OmdbClient {
                http: client_http.clone(),
                base_url: self.base_url.clone(),
                api_key: client_key.clone(),
                rate_limit: client_rl,
                recent_refresh_days: client_days,
                paid: client_paid,
            };
            let db_w = db.clone();
            let scoring_w = scoring.clone();
            let hub_w = hub.clone();
            let job_id_w = job_id.to_string();
            let auth_flag = Arc::clone(&auth_failed);
            let rl_flag = Arc::clone(&rate_limited);
            let cb_flag = Arc::clone(&circuit_open);
            let consec_c = Arc::clone(&consecutive_errors);
            let enr_c = Arc::clone(&enriched);
            let fail_c = Arc::clone(&failed);
            let proc_c = Arc::clone(&processed);

            handles.push(tokio::spawn(async move {
                let _permit = permit;
                if auth_flag.load(Ordering::Relaxed)
                    || rl_flag.load(Ordering::Relaxed)
                    || cb_flag.load(Ordering::Relaxed)
                {
                    return;
                }
                match worker.fetch_scores(&imdb_id).await {
                    Ok(OmdbLookupOutcome::Found(parsed)) => {
                        consec_c.store(0, Ordering::Relaxed);
                        let db_save = db_w.clone();
                        let scoring_clone = scoring_w.clone();
                        match tokio::task::spawn_blocking(move || {
                            record_omdb_daily_usage(&db_save, 1, false);
                            db_save.save_omdb_enrichment(&parsed, &scoring_clone)
                        })
                        .await
                        {
                            Ok(Ok(())) => {
                                enr_c.fetch_add(1, Ordering::Relaxed);
                            }
                            Ok(Err(err)) => {
                                fail_c.fetch_add(1, Ordering::Relaxed);
                                warn!(imdb_id, error = %err, "failed to save OMDb scores");
                            }
                            Err(err) => {
                                fail_c.fetch_add(1, Ordering::Relaxed);
                                warn!(imdb_id, error = %err, "omdb save task panicked");
                            }
                        }
                    }
                    Ok(OmdbLookupOutcome::NotFound) => {
                        consec_c.store(0, Ordering::Relaxed);
                        debug!(imdb_id, "OMDb movie not found (stamped)");
                        let db_stamp = db_w.clone();
                        let id_stamp = imdb_id.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            record_omdb_daily_usage(&db_stamp, 1, false);
                            db_stamp.stamp_omdb_not_found(&id_stamp)
                        })
                        .await;
                    }
                    Ok(OmdbLookupOutcome::RateLimited) => {
                        warn!("OMDb daily request limit reached; stopping batch early");
                        rl_flag.store(true, Ordering::Relaxed);
                        if !client_paid {
                            let db_cap = db_w.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                record_omdb_daily_usage(&db_cap, 0, true);
                            })
                            .await;
                        }
                    }
                    Err(err) => {
                        fail_c.fetch_add(1, Ordering::Relaxed);
                        warn!(imdb_id, error = %err, "OMDb fetch failed");
                        if err.to_string().contains("HTTP 401") {
                            auth_flag.store(true, Ordering::Relaxed);
                        } else if consec_c.fetch_add(1, Ordering::Relaxed) + 1 >= 8 {
                            warn!("OMDb circuit breaker opened after 8 consecutive errors");
                            cb_flag.store(true, Ordering::Relaxed);
                        }
                    }
                }

                let done = proc_c.fetch_add(1, Ordering::Relaxed) + 1;
                let step = if total >= 100 { 10 } else { 5 };
                if done.is_multiple_of(step) || done == total {
                    let e = enr_c.load(Ordering::Relaxed);
                    let f = fail_c.load(Ordering::Relaxed);
                    hub_w.progress(
                        &job_id_w,
                        "omdb_enrich",
                        JobStatus::Running,
                        "enriching",
                        format!("OMDb enriched {e}/{total} (failed: {f})…"),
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
                "OMDb returned HTTP 401 Unauthorized — verify API key is activated in your email"
            );
        }

        Ok(OmdbBatchStats {
            attempted: total,
            enriched: enriched.load(Ordering::Relaxed),
            failed: failed.load(Ordering::Relaxed),
            budget_exhausted: rate_limited.load(Ordering::Relaxed),
        })
    }
}

fn classify_omdb_response(imdb_id: &str, resp: &OmdbResponse) -> OmdbLookupOutcome {
    if resp.response.as_deref() == Some("False") {
        let err_lower = resp.error.as_deref().unwrap_or("").to_ascii_lowercase();
        if err_lower.contains("limit") || err_lower.contains("quota") {
            return OmdbLookupOutcome::RateLimited;
        }
        return OmdbLookupOutcome::NotFound;
    }
    OmdbLookupOutcome::Found(parse_omdb_scores(imdb_id, resp))
}

fn clean_omdb_text(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("N/A") {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn parse_omdb_scores(imdb_id: &str, resp: &OmdbResponse) -> OmdbEnrichmentInput {
    let mut rt_critic = resp.tomato_meter.as_deref().and_then(parse_int_score);
    let rt_audience = resp.tomato_user_meter.as_deref().and_then(parse_int_score);
    let mut metacritic = resp.metascore.as_deref().and_then(parse_int_score);

    for rating in &resp.ratings {
        let src = rating.source.to_ascii_lowercase();
        if src.contains("rotten tomatoes") && rt_critic.is_none() {
            rt_critic = parse_int_score(&rating.value);
        } else if src.contains("metacritic") && metacritic.is_none() {
            metacritic = parse_int_score(&rating.value);
        }
    }

    OmdbEnrichmentInput {
        imdb_id: imdb_id.to_string(),
        rt_critic,
        rt_audience,
        metacritic,
        certification: clean_omdb_text(resp.rated.as_deref()),
        awards: clean_omdb_text(resp.awards.as_deref()),
        box_office: clean_omdb_text(resp.box_office.as_deref()),
        plot: clean_omdb_text(resp.plot.as_deref()),
    }
}

fn parse_int_score(raw: &str) -> Option<i32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("N/A") {
        return None;
    }
    let prefix = trimmed.split(['%', '/']).next().unwrap_or("").trim();
    prefix.parse::<i32>().ok().map(|v| v.clamp(0, 100))
}

#[derive(Debug, Deserialize)]
struct OmdbResponse {
    #[serde(rename = "Response")]
    response: Option<String>,
    #[serde(rename = "Error")]
    error: Option<String>,
    #[serde(rename = "Rated")]
    rated: Option<String>,
    #[serde(rename = "Awards")]
    awards: Option<String>,
    #[serde(rename = "BoxOffice")]
    box_office: Option<String>,
    #[serde(rename = "Plot")]
    plot: Option<String>,
    #[serde(rename = "Metascore")]
    metascore: Option<String>,
    #[serde(rename = "tomatoMeter")]
    tomato_meter: Option<String>,
    #[serde(rename = "tomatoUserMeter")]
    tomato_user_meter: Option<String>,
    #[serde(rename = "Ratings", default)]
    ratings: Vec<OmdbRatingItem>,
}

#[derive(Debug, Deserialize)]
struct OmdbRatingItem {
    #[serde(rename = "Source")]
    source: String,
    #[serde(rename = "Value")]
    value: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SecretString;

    #[test]
    fn parses_rt_and_metacritic_scores_from_omdb_payload() {
        let json = r#"{
            "Response": "True",
            "Rated": "R",
            "Awards": "Won 2 Oscars. 100 wins & 164 nominations total",
            "BoxOffice": "$92,054,159",
            "Plot": "Young Blade Runner K's discovery of a long-buried secret...",
            "Metascore": "81",
            "tomatoMeter": "88",
            "tomatoUserMeter": "85",
            "Ratings": [
                { "Source": "Internet Movie Database", "Value": "8.0/10" },
                { "Source": "Rotten Tomatoes", "Value": "88%" },
                { "Source": "Metacritic", "Value": "81/100" }
            ]
        }"#;
        let resp: OmdbResponse = serde_json::from_str(json).unwrap();
        let parsed = parse_omdb_scores("tt1856101", &resp);
        assert_eq!(parsed.rt_critic, Some(88));
        assert_eq!(parsed.rt_audience, Some(85));
        assert_eq!(parsed.metacritic, Some(81));
        assert_eq!(parsed.certification.as_deref(), Some("R"));
        assert_eq!(
            parsed.awards.as_deref(),
            Some("Won 2 Oscars. 100 wins & 164 nominations total")
        );
        assert_eq!(parsed.box_office.as_deref(), Some("$92,054,159"));
    }

    #[test]
    fn classifies_omdb_rate_limit_vs_not_found() {
        let limit_resp: OmdbResponse =
            serde_json::from_str(r#"{"Response":"False","Error":"Request limit reached!"}"#)
                .unwrap();
        assert_eq!(
            classify_omdb_response("tt0133093", &limit_resp),
            OmdbLookupOutcome::RateLimited
        );

        let nf_resp: OmdbResponse =
            serde_json::from_str(r#"{"Response":"False","Error":"Movie not found!"}"#).unwrap();
        assert_eq!(
            classify_omdb_response("tt0133093", &nf_resp),
            OmdbLookupOutcome::NotFound
        );
    }

    #[tokio::test]
    async fn omdb_rejects_invalid_imdb_id_and_never_leaks_api_key() {
        let cfg = OmdbConfig {
            api_key: SecretString::new("OMDB_SENTINEL_SECRET_999"),
            rate_limit_ms: 50,
            recent_refresh_days: 30,
            paid: false,
        };
        let client = OmdbClient::new(Client::new(), &cfg);
        let err = client.fetch_scores("tt123&s=hack").await.unwrap_err();
        assert!(!format!("{err:#}").contains("OMDB_SENTINEL_SECRET_999"));
    }
}
