// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use reqwest::redirect::Policy;
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::config::{is_valid_http_url, validate_http_url};
use crate::db::Database;
use crate::db::critics::{CriticImportSummary, CriticInput, CriticReviewInput};
use crate::db::library::parse_valid_imdb_id;
use crate::ingest::{JobHub, JobStatus};

const MAX_RSS_BYTES: usize = 5 * 1024 * 1024; // 5 MiB cap
const BUNDLED_CRITICS_REGISTRY_JSON: &str = include_str!("../../data/critics_registry.json");

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BuiltinCriticEntry {
    pub critic_id: String,
    pub name: String,
    pub publication: Option<String>,
    pub feed_url: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_kind() -> String {
    "letterboxd".to_string()
}

fn default_enabled() -> bool {
    true
}

/// Loads the embedded curated registry of verified prominent film critics.
pub fn load_builtin_critics_registry() -> Vec<BuiltinCriticEntry> {
    serde_json::from_str::<Vec<BuiltinCriticEntry>>(BUNDLED_CRITICS_REGISTRY_JSON)
        .unwrap_or_default()
}

#[derive(Debug, Clone, Deserialize)]
pub struct CriticCorpusPayload {
    #[serde(default)]
    pub critics: Vec<CriticInput>,
    #[serde(default)]
    pub reviews: Vec<CriticReviewRaw>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CriticReviewRaw {
    pub critic_id: String,
    pub imdb_id: String,
    pub score_0_100: Option<f64>,
    pub grade: Option<String>,
    pub review_url: Option<String>,
    pub published_at: Option<String>,
}

fn sanitize_optional_http_url(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_string())
        .filter(|s| is_valid_http_url(s))
}

/// Normalizes letter grades, star ratings, fractions, and percentages onto 0..=100,
/// rejecting any non-finite (`NaN` / `Inf`) inputs.
pub fn normalize_grade_to_0_100(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Star unicode ratings e.g. 4 stars + half
    if trimmed.contains('\u{2605}') {
        let full = trimmed.chars().filter(|&c| c == '\u{2605}').count() as f64;
        let half = if trimmed.contains('\u{00BD}') {
            0.5
        } else {
            0.0
        };
        let stars = full + half;
        let total_star_chars = trimmed
            .chars()
            .filter(|&c| c == '\u{2605}' || c == '\u{2606}')
            .count();
        let denom = if stars > 4.0 || (trimmed.contains('\u{2606}') && total_star_chars == 5) {
            5.0
        } else {
            4.0
        };
        return Some(((stars / denom) * 100.0).clamp(0.0, 100.0));
    }

    // Percentage: "88%"
    if let Some(pct) = trimmed.strip_suffix('%')
        && let Ok(v) = pct.trim().parse::<f64>()
        && v.is_finite()
    {
        return Some(v.clamp(0.0, 100.0));
    }

    // Fraction: "3.5/4", "4/5", "8/10", "85/100"
    if let Some((num_s, den_s)) = trimmed.split_once('/')
        && let (Ok(num), Ok(den)) = (num_s.trim().parse::<f64>(), den_s.trim().parse::<f64>())
        && num.is_finite()
        && den.is_finite()
        && den > 0.0
    {
        return Some(((num / den) * 100.0).clamp(0.0, 100.0));
    }

    // Letter grades: A+, A, A-, B+, ..., F
    let upper = trimmed.to_ascii_uppercase();
    let letter = match upper.as_str() {
        "A+" => Some(100.0),
        "A" => Some(95.0),
        "A-" => Some(90.0),
        "B+" => Some(85.0),
        "B" => Some(80.0),
        "B-" => Some(75.0),
        "C+" => Some(68.0),
        "C" => Some(60.0),
        "C-" => Some(52.0),
        "D+" => Some(45.0),
        "D" => Some(38.0),
        "D-" => Some(30.0),
        "F" => Some(15.0),
        _ => None,
    };
    if letter.is_some() {
        return letter;
    }

    // Raw finite number 0..100
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, 100.0))
}

/// Parses a JSON or simple YAML critic corpus document into validated `(critics, reviews)`.
pub fn parse_critic_corpus(raw: &str) -> Result<(Vec<CriticInput>, Vec<CriticReviewInput>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("critic corpus payload is empty");
    }

    let payload = if trimmed.starts_with('{') {
        serde_json::from_str::<CriticCorpusPayload>(trimmed)
            .context("failed to parse JSON critic corpus")?
    } else {
        parse_simple_yaml_corpus(trimmed).context("failed to parse YAML critic corpus")?
    };

    let critics = payload
        .critics
        .into_iter()
        .filter(|c| !c.critic_id.trim().is_empty() && !c.name.trim().is_empty())
        .map(|c| CriticInput {
            critic_id: c.critic_id.trim().to_string(),
            name: c.name.trim().to_string(),
            publication: c.publication,
            feed_url: sanitize_optional_http_url(c.feed_url),
        })
        .collect();

    let mut reviews = Vec::with_capacity(payload.reviews.len());
    for r in payload.reviews {
        let score = r
            .score_0_100
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 100.0))
            .or_else(|| r.grade.as_deref().and_then(normalize_grade_to_0_100));
        let Some(score_0_100) = score else {
            continue;
        };
        let Some(imdb_id) = parse_valid_imdb_id(&r.imdb_id) else {
            continue;
        };
        if r.critic_id.trim().is_empty() {
            continue;
        }
        reviews.push(CriticReviewInput {
            critic_id: r.critic_id.trim().to_string(),
            imdb_id,
            score_0_100,
            original_grade: r.grade,
            review_url: sanitize_optional_http_url(r.review_url),
            published_at: r.published_at,
        });
    }

    Ok((critics, reviews))
}

/// Strips YAML `#` comments only when at start of line or preceded by whitespace outside quotes.
fn strip_yaml_comment(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'#' if !in_single && !in_double && (i == 0 || bytes[i - 1].is_ascii_whitespace()) => {
                return &raw[..i];
            }
            _ => {}
        }
    }
    raw
}

/// Lightweight deterministic parser for CineGraph YAML critic corpus files (`critics:` + `reviews:`).
fn parse_simple_yaml_corpus(text: &str) -> Result<CriticCorpusPayload> {
    enum Section {
        None,
        Critics,
        Reviews,
    }

    let mut section = Section::None;
    let mut critics: Vec<CriticInput> = Vec::new();
    let mut reviews: Vec<CriticReviewRaw> = Vec::new();
    let mut cur_map: Vec<(String, String)> = Vec::new();

    let flush = |sec: &Section,
                 map: &mut Vec<(String, String)>,
                 critics: &mut Vec<CriticInput>,
                 reviews: &mut Vec<CriticReviewRaw>| {
        if map.is_empty() {
            return;
        }
        let get = |k: &str| map.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
        match sec {
            Section::Critics => {
                if let (Some(critic_id), Some(name)) = (get("critic_id"), get("name")) {
                    critics.push(CriticInput {
                        critic_id,
                        name,
                        publication: get("publication"),
                        feed_url: get("feed_url"),
                    });
                }
            }
            Section::Reviews => {
                if let (Some(critic_id), Some(imdb_id)) = (get("critic_id"), get("imdb_id")) {
                    let score_0_100 = get("score_0_100")
                        .and_then(|s| s.parse::<f64>().ok())
                        .filter(|v| v.is_finite());
                    reviews.push(CriticReviewRaw {
                        critic_id,
                        imdb_id,
                        score_0_100,
                        grade: get("grade").or_else(|| get("original_grade")),
                        review_url: get("review_url"),
                        published_at: get("published_at"),
                    });
                }
            }
            Section::None => {}
        }
        map.clear();
    };

    for raw_line in text.lines() {
        let line = strip_yaml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line == "critics:" {
            flush(&section, &mut cur_map, &mut critics, &mut reviews);
            section = Section::Critics;
            continue;
        }
        if line == "reviews:" {
            flush(&section, &mut cur_map, &mut critics, &mut reviews);
            section = Section::Reviews;
            continue;
        }

        let kv = if let Some(rest) = line.strip_prefix("- ") {
            flush(&section, &mut cur_map, &mut critics, &mut reviews);
            rest.trim()
        } else {
            line
        };

        if let Some((k, v)) = kv.split_once(':') {
            let key = k.trim().to_string();
            let val = v.trim().trim_matches(['"', '\'']).to_string();
            if !val.is_empty() && val != "null" && val != "~" {
                cur_map.push((key, val));
            }
        }
    }
    flush(&section, &mut cur_map, &mut critics, &mut reviews);

    Ok(CriticCorpusPayload { critics, reviews })
}

fn is_disallowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let oct = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                // 0.0.0.0/8
                || oct[0] == 0
                // CGNAT 100.64.0.0/10
                || (oct[0] == 100 && (oct[1] & 0xC0) == 64)
                // IETF Protocol Assignments 192.0.0.0/24
                || (oct[0] == 192 && oct[1] == 0 && oct[2] == 0)
                // Benchmarking 198.18.0.0/15
                || (oct[0] == 198 && (oct[1] == 18 || oct[1] == 19))
                // Reserved 240.0.0.0/4
                || oct[0] >= 240
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                // Unique local fc00::/7 or link-local fe80::/10
                || (seg[0] & 0xfe00) == 0xfc00
                || (seg[0] & 0xffc0) == 0xfe80
                // NAT64 64:ff9b::/96
                || (seg[0] == 0x0064
                    && seg[1] == 0xff9b
                    && seg[2] == 0
                    && seg[3] == 0
                    && seg[4] == 0
                    && seg[5] == 0)
                || v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| is_disallowed_ip(IpAddr::V4(v4)))
                || v6
                    .to_ipv4()
                    .is_some_and(|v4| is_disallowed_ip(IpAddr::V4(v4)))
        }
    }
}

/// Validates a public RSS feed URL against SSRF and returns pinned `SocketAddr`s to prevent DNS-rebinding TOCTOU.
pub async fn validate_public_rss_url(raw: &str) -> Result<(Url, Vec<SocketAddr>)> {
    let url = validate_http_url("rss_url", raw, true)?;
    let host = url.host_str().context("rss_url missing hostname")?;
    let host_lower = host.to_ascii_lowercase();
    if host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
    {
        bail!("rss_url must not target localhost or local network hosts");
    }
    let port = url.port_or_known_default().unwrap_or(80);
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        if is_disallowed_ip(ip) {
            bail!("rss_url must not target private, loopback, or link-local IP addresses");
        }
        return Ok((url, vec![SocketAddr::new(ip, port)]));
    }

    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .context("failed to resolve rss_url hostname")?
        .collect();
    if addrs.is_empty() {
        bail!("rss_url hostname did not resolve to any address");
    }
    for addr in &addrs {
        if is_disallowed_ip(addr.ip()) {
            bail!("rss_url resolved to a disallowed private/loopback/link-local IP address");
        }
    }
    Ok((url, addrs))
}

/// Fetches a public UTF-8 text payload (RSS XML or remote transfers JSON) with strict SSRF checks,
/// DNS-pinned `SocketAddr` resolution, no redirects, 15s timeout, and a strict streaming byte cap.
pub(crate) async fn fetch_public_text_bounded(
    raw_url: &str,
    max_bytes: usize,
) -> Result<(Url, String)> {
    let (validated_url, pinned_addrs) = validate_public_rss_url(raw_url).await?;
    let host = validated_url.host_str().context("url missing host")?;

    let mut builder = Client::builder()
        .user_agent(format!("CineGraph/{}", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .redirect(Policy::none());
    if host.trim_matches(['[', ']']).parse::<IpAddr>().is_err() {
        builder = builder.resolve_to_addrs(host, &pinned_addrs);
    }
    let pinned_client = builder
        .build()
        .context("failed to build pinned public HTTP client")?;

    let resp = pinned_client
        .get(validated_url.clone())
        .send()
        .await
        .map_err(|e| e.without_url())
        .context("failed to fetch remote URL")?;

    if resp.status().is_redirection() {
        bail!("redirects are disabled for SSRF safety");
    }
    if !resp.status().is_success() {
        bail!("remote URL returned HTTP {}", resp.status().as_u16());
    }

    let mut body = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk
            .map_err(|e| e.without_url())
            .context("failed to read response body")?;
        if body.len().saturating_add(bytes.len()) > max_bytes {
            bail!("remote payload exceeded maximum allowed size ({max_bytes} bytes)");
        }
        body.extend_from_slice(&bytes);
    }

    Ok((validated_url, String::from_utf8_lossy(&body).into_owned()))
}

/// Fetches a public RSS/Atom XML payload with strict SSRF checks, pinned DNS resolution,
/// no redirects, 15s timeout, and a 5 MiB response cap.
async fn fetch_public_rss_xml(feed_url: &str) -> Result<(Url, String)> {
    fetch_public_text_bounded(feed_url, MAX_RSS_BYTES).await
}

/// Resolves parsed RSS items against local `movies` via TMDB ID first, then normalized title + year.
fn resolve_rss_items_to_reviews(
    db: &Database,
    critic_id: &str,
    items: Vec<RssItem>,
) -> Result<Vec<CriticReviewInput>> {
    let mut dedup: HashMap<String, CriticReviewInput> = HashMap::new();
    for item in items {
        let Some((title, year, grade_str, score)) = item.extract_scored_film() else {
            continue;
        };
        let imdb_id = if let Some(tid) = item.tmdb_id {
            match db.find_movie_by_tmdb_id(tid)? {
                Some(id) => Some(id),
                None => db.find_movie_by_title(&title, year)?,
            }
        } else {
            db.find_movie_by_title(&title, year)?
        };
        let Some(imdb_id) = imdb_id else {
            continue;
        };
        // RSS feeds list newest entries first; keep the newest rating per movie.
        dedup.entry(imdb_id.clone()).or_insert(CriticReviewInput {
            critic_id: critic_id.to_string(),
            imdb_id,
            score_0_100: score,
            original_grade: Some(grade_str),
            review_url: sanitize_optional_http_url(item.link),
            published_at: item.pub_date,
        });
    }
    Ok(dedup.into_values().collect())
}

/// Fetches a public critic RSS/Atom XML feed (Letterboxd or general scored RSS) with SSRF checks.
pub async fn import_rss_critic_feed(
    db: &Database,
    critic: &CriticInput,
    feed_url: &str,
) -> Result<CriticImportSummary> {
    let (validated_url, xml) = fetch_public_rss_xml(feed_url).await?;
    let parsed_items = parse_rss_items(&xml);

    let db_save = db.clone();
    let mut critic_clean = critic.clone();
    critic_clean.feed_url = Some(validated_url.to_string());

    tokio::task::spawn_blocking(move || {
        let reviews =
            resolve_rss_items_to_reviews(&db_save, &critic_clean.critic_id, parsed_items)?;
        db_save.import_critic_corpus(&[critic_clean], &reviews)
    })
    .await
    .context("rss critic import panicked")?
}

/// Summary returned after syncing all enabled built-in and custom RSS critic feeds.
#[derive(Debug, Clone, Serialize)]
pub struct CriticsSyncSummary {
    pub feeds_attempted: usize,
    pub feeds_succeeded: usize,
    pub feeds_failed: usize,
    pub critics_upserted: usize,
    pub reviews_upserted: usize,
    pub movies_stats_updated: usize,
}

/// Syncs all enabled built-in prominent critics (plus any custom DB critics with a `feed_url`)
/// concurrently with polite rate-limiting, deduplication, SSE progress, and automatic polarization updates.
pub async fn sync_builtin_critics(
    db: &Database,
    hub: &JobHub,
    job_id: &str,
) -> Result<CriticsSyncSummary> {
    let db_read = db.clone();
    let (disabled_ids, custom_critics): (HashSet<String>, Vec<CriticInput>) =
        tokio::task::spawn_blocking(move || -> Result<_> {
            let disabled = db_read.get_disabled_registry_critics()?;
            let existing = db_read.load_all_critics()?;
            let custom = existing
                .into_iter()
                .filter_map(|c| {
                    let url = c.feed_url?;
                    Some(CriticInput {
                        critic_id: c.critic_id,
                        name: c.name,
                        publication: c.publication,
                        feed_url: Some(url),
                    })
                })
                .collect();
            Ok((disabled, custom))
        })
        .await
        .context("critics registry load panicked")??;

    let mut targets: Vec<CriticInput> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    for entry in load_builtin_critics_registry() {
        if !entry.enabled || disabled_ids.contains(&entry.critic_id) {
            continue;
        }
        if seen_ids.insert(entry.critic_id.clone()) {
            targets.push(CriticInput {
                critic_id: entry.critic_id,
                name: entry.name,
                publication: entry.publication,
                feed_url: Some(entry.feed_url),
            });
        }
    }
    for c in custom_critics {
        if disabled_ids.contains(&c.critic_id) {
            continue;
        }
        if seen_ids.insert(c.critic_id.clone()) {
            targets.push(c);
        }
    }

    let total = targets.len();
    hub.progress(
        job_id,
        "critics_sync",
        JobStatus::Running,
        "fetching",
        format!("Syncing {total} critic feeds…"),
        0,
        Some(total as u64),
    );

    let sem = Arc::new(Semaphore::new(5));
    let mut handles = Vec::with_capacity(total);
    for (idx, critic) in targets.into_iter().enumerate() {
        let sem_c = Arc::clone(&sem);
        handles.push(tokio::spawn(async move {
            let _permit = sem_c.acquire().await.ok();
            // Stagger polite requests so we never burst Letterboxd
            if idx >= 5 {
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            let Some(feed_url) = critic.feed_url.clone() else {
                return (critic, Err(anyhow::anyhow!("missing feed_url")));
            };
            let res = fetch_public_rss_xml(&feed_url)
                .await
                .map(|(url, xml)| (url.to_string(), parse_rss_items(&xml)));
            (critic, res)
        }));
    }

    let mut fetched_ok: Vec<(CriticInput, Vec<RssItem>)> = Vec::new();
    let mut failed = 0usize;
    let mut completed = 0usize;

    for handle in handles {
        completed += 1;
        match handle.await {
            Ok((mut critic, Ok((url, items)))) => {
                critic.feed_url = Some(url);
                fetched_ok.push((critic, items));
            }
            Ok((_, Err(_))) | Err(_) => {
                failed += 1;
            }
        }
        if completed.is_multiple_of(5) || completed == total {
            hub.progress(
                job_id,
                "critics_sync",
                JobStatus::Running,
                "fetching",
                format!("Fetched {completed}/{total} critic feeds…"),
                completed as u64,
                Some(total as u64),
            );
        }
    }

    let succeeded = fetched_ok.len();
    let db_save = db.clone();
    let import_summary = tokio::task::spawn_blocking(move || -> Result<CriticImportSummary> {
        let mut critics_batch = Vec::with_capacity(fetched_ok.len());
        let mut reviews_batch = Vec::new();
        for (critic, items) in fetched_ok {
            let revs = resolve_rss_items_to_reviews(&db_save, &critic.critic_id, items)?;
            if !revs.is_empty() {
                critics_batch.push(critic);
                reviews_batch.extend(revs);
            }
        }
        if critics_batch.is_empty() {
            return Ok(CriticImportSummary {
                critics_upserted: 0,
                reviews_upserted: 0,
                reviews_skipped_unknown_movie: 0,
                reviews_skipped_unknown_critic: 0,
                movies_stats_updated: 0,
            });
        }
        let summary = db_save.import_critic_corpus(&critics_batch, &reviews_batch)?;
        let _ = db_save.set_meta("last_critics_sync_at", &jiff::Timestamp::now().to_string());
        Ok(summary)
    })
    .await
    .context("critics bulk import panicked")??;

    let summary = CriticsSyncSummary {
        feeds_attempted: total,
        feeds_succeeded: succeeded,
        feeds_failed: failed,
        critics_upserted: import_summary.critics_upserted,
        reviews_upserted: import_summary.reviews_upserted,
        movies_stats_updated: import_summary.movies_stats_updated,
    };

    hub.progress(
        job_id,
        "critics_sync",
        JobStatus::Completed,
        "done",
        format!(
            "Synced {} critics ({} reviews across {} films)",
            summary.critics_upserted, summary.reviews_upserted, summary.movies_stats_updated
        ),
        total as u64,
        Some(total as u64),
    );

    Ok(summary)
}

/// Imports a user's own public Letterboxd RSS feed ratings into `user_ratings` for instant calibration.
pub async fn import_user_letterboxd_ratings(db: &Database, raw_username: &str) -> Result<usize> {
    let username = raw_username.trim().trim_start_matches('@');
    if username.is_empty()
        || username.len() > 40
        || !username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        bail!("Letterboxd username must be 1–40 letters, numbers, or underscores");
    }
    let feed_url = format!("https://letterboxd.com/{username}/rss/");
    let (_url, xml) = fetch_public_rss_xml(&feed_url).await?;
    let parsed_items = parse_rss_items(&xml);

    let db_save = db.clone();
    tokio::task::spawn_blocking(move || -> Result<usize> {
        let mut imported = 0usize;
        let mut seen: HashSet<String> = HashSet::new();
        for item in parsed_items {
            let Some((title, year, _grade, score)) = item.extract_scored_film() else {
                continue;
            };
            let imdb_id = if let Some(tid) = item.tmdb_id {
                match db_save.find_movie_by_tmdb_id(tid)? {
                    Some(id) => Some(id),
                    None => db_save.find_movie_by_title(&title, year)?,
                }
            } else {
                db_save.find_movie_by_title(&title, year)?
            };
            let Some(imdb_id) = imdb_id else {
                continue;
            };
            if seen.insert(imdb_id.clone()) {
                db_save.save_user_rating(&imdb_id, score, "letterboxd")?;
                imported += 1;
            }
        }
        Ok(imported)
    })
    .await
    .context("letterboxd user import panicked")?
}

/// Parsed RSS/Atom feed item with optional Letterboxd XML namespace fields.
#[derive(Debug, Clone)]
pub struct RssItem {
    pub title: String,
    pub link: Option<String>,
    pub pub_date: Option<String>,
    pub film_title: Option<String>,
    pub film_year: Option<i32>,
    pub member_rating: Option<f64>,
    pub tmdb_id: Option<i64>,
}

impl RssItem {
    /// Extracts `(film_title, film_year, raw_grade, normalized_0_100)` from Letterboxd XML tags or RSS title.
    pub fn extract_scored_film(&self) -> Option<(String, Option<i32>, String, f64)> {
        // First-class Letterboxd XML namespace extraction
        if let (Some(ft), Some(rating)) = (&self.film_title, self.member_rating)
            && rating.is_finite()
            && rating > 0.0
            && rating <= 5.0
        {
            let score = (rating * 20.0).clamp(0.0, 100.0);
            let grade = format!("{rating:.1}/5");
            return Some((ft.clone(), self.film_year, grade, score));
        }

        // General RSS title fallback ("Film (2021) - ★★★★½" or "Film (2021) - 3.5/4")
        extract_review_from_rss_title(&self.title)
    }
}

fn unescape_xml_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&apos;", "'")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

/// Parses `<item>` and `<entry>` elements from an untrusted RSS/Atom XML feed.
pub fn parse_rss_items(xml: &str) -> Vec<RssItem> {
    let mut items = Vec::new();
    let mut rest = xml;

    while let Some(start) = rest.find("<item").or_else(|| rest.find("<entry")) {
        let after_start = &rest[start..];
        let end_tag = if after_start.starts_with("<item") {
            "</item>"
        } else {
            "</entry>"
        };
        let Some(end) = after_start.find(end_tag) else {
            break;
        };
        let block = &after_start[..end];
        let title = extract_xml_tag(block, "title").unwrap_or_default();
        let film_title = extract_xml_tag(block, "letterboxd:filmTitle");
        if !title.is_empty() || film_title.is_some() {
            items.push(RssItem {
                title,
                link: extract_xml_tag(block, "link"),
                pub_date: extract_xml_tag(block, "pubDate")
                    .or_else(|| extract_xml_tag(block, "published")),
                film_title,
                film_year: extract_xml_tag(block, "letterboxd:filmYear")
                    .and_then(|s| s.parse::<i32>().ok()),
                member_rating: extract_xml_tag(block, "letterboxd:memberRating")
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|v| v.is_finite()),
                tmdb_id: extract_xml_tag(block, "tmdb:movieId").and_then(|s| s.parse::<i64>().ok()),
            });
        }
        rest = &after_start[end + end_tag.len()..];
    }

    items
}

fn extract_xml_tag(block: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut search_from = 0usize;
    while let Some(rel) = block[search_from..].find(&open) {
        let s = search_from + rel;
        let after_open = &block[s + open.len()..];
        let next_ch = after_open.chars().next()?;
        // Avoid matching `<titleFoo>` when searching for `<title>`
        if next_ch != '>' && !next_ch.is_ascii_whitespace() {
            search_from = s + open.len();
            continue;
        }
        let gt = after_open.find('>')?;
        let inner = &after_open[gt + 1..];
        let e = inner.find(&close)?;
        let content = inner[..e]
            .trim()
            .trim_start_matches("<![CDATA[")
            .trim_end_matches("]]>")
            .trim();
        if content.is_empty() {
            return None;
        }
        return Some(unescape_xml_entities(content));
    }
    None
}

/// Parses RSS titles like `"Dune (2021) - 4/4"` or `"Blade Runner 2049 (2017) - 3.5/4"`.
pub fn extract_review_from_rss_title(raw: &str) -> Option<(String, Option<i32>, String, f64)> {
    let (left, right) = raw
        .rsplit_once(" - ")
        .or_else(|| raw.rsplit_once(" \u{2014} "))?;
    let score = normalize_grade_to_0_100(right)?;
    let grade = right.trim().to_string();

    let left = left.trim();
    if let Some(open) = left.rfind('(')
        && let Some(close) = left.rfind(')')
        && close > open + 1
        && let Ok(year) = left[open + 1..close].trim().parse::<i32>()
    {
        return Some((left[..open].trim().to_string(), Some(year), grade, score));
    }

    Some((left.to_string(), None, grade, score))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_grades_and_rejects_non_finite_values() {
        assert_eq!(normalize_grade_to_0_100("A+"), Some(100.0));
        assert_eq!(normalize_grade_to_0_100("B+"), Some(85.0));
        assert_eq!(normalize_grade_to_0_100("3.5/4"), Some(87.5));
        assert_eq!(normalize_grade_to_0_100("82%"), Some(82.0));
        assert_eq!(
            normalize_grade_to_0_100("\u{2605}\u{2605}\u{2605}\u{00BD}"),
            Some(87.5)
        );
        assert_eq!(normalize_grade_to_0_100("NaN"), None);
        assert_eq!(normalize_grade_to_0_100("NaN%"), None);
        assert_eq!(normalize_grade_to_0_100("NaN/5"), None);
        assert_eq!(normalize_grade_to_0_100("inf/inf"), None);
        assert_eq!(normalize_grade_to_0_100("5/NaN"), None);
        assert_eq!(normalize_grade_to_0_100("invalid"), None);
    }

    #[test]
    fn parses_yaml_preserving_hash_anchors_and_filtering_unsafe_urls() {
        let yaml = r#"
critics:
  - critic_id: kermode
    name: "Critic #1" # inline comment
    publication: BBC
    feed_url: "javascript:alert(1)"
reviews:
  - critic_id: kermode
    imdb_id: tt1856101
    grade: 4/5
    review_url: "https://example.com/review#top"
  - critic_id: kermode
    imdb_id: tt0133093
    score_0_100: NaN
    review_url: "javascript:alert(2)"
"#;
        let (critics, reviews) = parse_critic_corpus(yaml).unwrap();
        assert_eq!(critics.len(), 1);
        assert_eq!(critics[0].name, "Critic #1");
        assert_eq!(critics[0].feed_url, None);
        assert_eq!(reviews.len(), 1);
        assert_eq!(reviews[0].score_0_100, 80.0);
        assert_eq!(
            reviews[0].review_url.as_deref(),
            Some("https://example.com/review#top")
        );
    }

    #[tokio::test]
    async fn validate_public_rss_url_blocks_ssrf_and_untangled() {
        assert!(validate_public_rss_url("file:///etc/passwd").await.is_err());
        assert!(
            validate_public_rss_url("http://127.0.0.1:7424/api/v1/status")
                .await
                .is_err()
        );
        assert!(
            validate_public_rss_url("http://169.254.169.254/latest/meta-data/")
                .await
                .is_err()
        );
        assert!(
            validate_public_rss_url("http://10.0.0.5/feed.xml")
                .await
                .is_err()
        );
        assert!(
            validate_public_rss_url("https://movies.slidebean.com/rss")
                .await
                .is_err()
        );
    }

    #[test]
    fn parses_rss_review_titles_with_stars_and_years() {
        let xml = "<rss><channel><item><title>Blade Runner 2049 (2017) - \u{2605}\u{2605}\u{2605}\u{2605}</title><link>https://example.com/br2049</link><pubDate>2024-01-01</pubDate></item></channel></rss>";
        let items = parse_rss_items(xml);
        assert_eq!(items.len(), 1);
        let (title, year, _grade, score) = extract_review_from_rss_title(&items[0].title).unwrap();
        assert_eq!(title, "Blade Runner 2049");
        assert_eq!(year, Some(2017));
        assert_eq!(score, 100.0);
    }

    #[test]
    fn parses_letterboxd_xml_namespaces_and_loads_builtin_registry() {
        let xml = r#"<rss><channel><item>
            <title>Beau Is Afraid, 2023 - ★★★★½</title>
            <link>https://letterboxd.com/davidehrlich/film/beau-is-afraid/</link>
            <pubDate>Wed, 16 Dec 2026 12:05:11 +1300</pubDate>
            <letterboxd:filmTitle>Beau Is Afraid &amp; Friends</letterboxd:filmTitle>
            <letterboxd:filmYear>2023</letterboxd:filmYear>
            <letterboxd:memberRating>4.5</letterboxd:memberRating>
            <tmdb:movieId>798286</tmdb:movieId>
        </item></channel></rss>"#;
        let items = parse_rss_items(xml);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].tmdb_id, Some(798286));
        let (title, year, grade, score) = items[0].extract_scored_film().unwrap();
        assert_eq!(title, "Beau Is Afraid & Friends");
        assert_eq!(year, Some(2023));
        assert_eq!(grade, "4.5/5");
        assert_eq!(score, 90.0);

        let registry = load_builtin_critics_registry();
        assert!(
            registry.len() >= 25,
            "expected at least 25 verified critics"
        );
        for c in &registry {
            assert!(c.feed_url.starts_with("https://"));
            assert!(!c.critic_id.is_empty() && !c.name.is_empty());
        }
    }

    #[test]
    fn disallowed_ip_blocks_all_private_special_ipv4_and_ipv6_ranges() {
        let blocked = [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "255.255.255.255",
            "192.0.2.1",
            "0.0.0.0",
            "0.1.2.3",
            "224.0.0.1",
            "100.64.0.1",
            "192.0.0.1",
            "198.18.0.1",
            "240.0.0.1",
            "::1",
            "::",
            "ff02::1",
            "fc00::1",
            "fe80::1",
            "64:ff9b::102:304",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.5",
        ];
        for ip_str in blocked {
            let ip: IpAddr = ip_str.parse().unwrap();
            assert!(is_disallowed_ip(ip), "expected {ip_str} to be blocked");
        }
        let allowed = [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "2606:4700:4700::1111",
        ];
        for ip_str in allowed {
            let ip: IpAddr = ip_str.parse().unwrap();
            assert!(!is_disallowed_ip(ip), "expected {ip_str} to be allowed");
        }
    }

    #[tokio::test]
    async fn validate_rss_and_user_letterboxd_reject_bad_inputs_and_offline_sync_runs() {
        assert!(
            validate_public_rss_url("https://sub.localhost/rss")
                .await
                .is_err()
        );
        assert!(
            validate_public_rss_url("https://nas.local/rss")
                .await
                .is_err()
        );
        assert!(validate_public_rss_url("https://[::1]/rss").await.is_err());
        let (ok_url, addrs) = validate_public_rss_url("https://1.1.1.1/feed.xml")
            .await
            .unwrap();
        assert_eq!(ok_url.as_str(), "https://1.1.1.1/feed.xml");
        assert_eq!(addrs.len(), 1);

        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("critics.db")).unwrap();

        // Username validation rejects empty, >40 chars, and traversal/punctuation
        assert!(import_user_letterboxd_ratings(&db, "").await.is_err());
        assert!(
            import_user_letterboxd_ratings(&db, "../admin")
                .await
                .is_err()
        );
        assert!(
            import_user_letterboxd_ratings(&db, &"a".repeat(41))
                .await
                .is_err()
        );

        // Seed catalog + TMDB ID to test resolve_rss_items_to_reviews
        db.bulk_upsert_imdb_movies(
            &[
                crate::db::movies::ImdbMovieInput {
                    imdb_id: "tt0133093".into(),
                    title: "The Matrix".into(),
                    original_title: None,
                    year: Some(1999),
                    runtime_min: Some(136),
                    genres: vec!["Sci-Fi".into()],
                    imdb_rating: 8.7,
                    imdb_votes: 2_000_000,
                },
                crate::db::movies::ImdbMovieInput {
                    imdb_id: "tt0110912".into(),
                    title: "Pulp Fiction".into(),
                    original_title: None,
                    year: Some(1994),
                    runtime_min: Some(154),
                    genres: vec!["Crime".into()],
                    imdb_rating: 8.9,
                    imdb_votes: 2_100_000,
                },
            ],
            &crate::engine::scoring::ScoringConfig::default(),
        )
        .unwrap();
        db.conn()
            .unwrap()
            .execute(
                "UPDATE movies SET tmdb_id = 603 WHERE imdb_id = 'tt0133093'",
                [],
            )
            .unwrap();

        let items = vec![
            // Matches via TMDB ID and keeps newest rating (90.0 over 70.0)
            RssItem {
                title: "The Matrix, 1999 - ★★★★½".into(),
                link: Some("https://letterboxd.com/c1/film/the-matrix/".into()),
                pub_date: Some("2026-01-02".into()),
                film_title: Some("The Matrix".into()),
                film_year: Some(1999),
                member_rating: Some(4.5),
                tmdb_id: Some(603),
            },
            RssItem {
                title: "The Matrix, 1999 - ★★★½".into(),
                link: Some("javascript:alert(1)".into()),
                pub_date: Some("2026-01-01".into()),
                film_title: Some("The Matrix".into()),
                film_year: Some(1999),
                member_rating: Some(3.5),
                tmdb_id: Some(603),
            },
            // TMDB miss falls back to title+year; unsafe link stripped
            RssItem {
                title: "Pulp Fiction (1994) - 4/4".into(),
                link: Some("javascript:evil()".into()),
                pub_date: None,
                film_title: None,
                film_year: None,
                member_rating: None,
                tmdb_id: Some(999_999),
            },
            // Unknown movie skipped
            RssItem {
                title: "Nonexistent Indie (2025) - 3/5".into(),
                link: None,
                pub_date: None,
                film_title: None,
                film_year: None,
                member_rating: None,
                tmdb_id: None,
            },
            // Unrated item skipped
            RssItem {
                title: "No Rating Here".into(),
                link: None,
                pub_date: None,
                film_title: None,
                film_year: None,
                member_rating: None,
                tmdb_id: None,
            },
        ];

        let resolved = resolve_rss_items_to_reviews(&db, "c1", items).unwrap();
        assert_eq!(resolved.len(), 2);
        let matrix = resolved.iter().find(|r| r.imdb_id == "tt0133093").unwrap();
        assert_eq!(matrix.score_0_100, 90.0);
        assert_eq!(
            matrix.review_url.as_deref(),
            Some("https://letterboxd.com/c1/film/the-matrix/")
        );
        let pulp = resolved.iter().find(|r| r.imdb_id == "tt0110912").unwrap();
        assert_eq!(pulp.score_0_100, 100.0);
        assert!(pulp.review_url.is_none());

        // Offline sync_builtin_critics: disable all built-in registry critics and add 1 custom
        // critic pointing at a blocked private IP so it exercises the concurrent loop with zero network.
        for c in load_builtin_critics_registry() {
            db.set_registry_critic_enabled(&c.critic_id, false).unwrap();
        }
        db.import_critic_corpus(
            &[CriticInput {
                critic_id: "custom_ssrf".into(),
                name: "Blocked Feed".into(),
                publication: Some("Local".into()),
                feed_url: Some("http://127.0.0.1:9/rss.xml".into()),
            }],
            &[],
        )
        .unwrap();
        let hub = JobHub::new();
        let summary = sync_builtin_critics(&db, &hub, "j-critics").await.unwrap();
        assert_eq!(summary.feeds_attempted, 1);
        assert_eq!(summary.feeds_succeeded, 0);
        assert_eq!(summary.feeds_failed, 1);
        assert_eq!(summary.critics_upserted, 0);

        // Additional grade parsing coverage (letters, /10, /4, half-stars, entities)
        assert_eq!(normalize_grade_to_0_100("A+"), Some(100.0));
        assert_eq!(normalize_grade_to_0_100("A"), Some(95.0));
        assert_eq!(normalize_grade_to_0_100("A-"), Some(90.0));
        assert_eq!(normalize_grade_to_0_100("B+"), Some(85.0));
        assert_eq!(normalize_grade_to_0_100("B"), Some(80.0));
        assert_eq!(normalize_grade_to_0_100("B-"), Some(75.0));
        assert_eq!(normalize_grade_to_0_100("C+"), Some(68.0));
        assert_eq!(normalize_grade_to_0_100("C"), Some(60.0));
        assert_eq!(normalize_grade_to_0_100("C-"), Some(52.0));
        assert_eq!(normalize_grade_to_0_100("D+"), Some(45.0));
        assert_eq!(normalize_grade_to_0_100("D"), Some(38.0));
        assert_eq!(normalize_grade_to_0_100("D-"), Some(30.0));
        assert_eq!(normalize_grade_to_0_100("F"), Some(15.0));
        assert_eq!(normalize_grade_to_0_100("8.5/10"), Some(85.0));
        assert_eq!(normalize_grade_to_0_100("3.5/4"), Some(87.5));
        assert_eq!(normalize_grade_to_0_100("★★★★½"), Some(90.0));
        assert_eq!(normalize_grade_to_0_100("88%"), Some(88.0));
        assert_eq!(normalize_grade_to_0_100("bogus"), None);
    }
}
