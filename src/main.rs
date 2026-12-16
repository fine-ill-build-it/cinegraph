mod api;
mod canons;
mod config;
mod connectors;
mod db;
mod engine;
mod ingest;
mod mcp;

use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use clap::{Parser, Subcommand};
use reqwest::redirect::Policy;
use reqwest::{Client, Url};
use rust_embed::RustEmbed;
use serde_json::json;
use tower_http::compression::CompressionLayer;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::trace::TraceLayer;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::api::AppState;
use crate::api::actions::{
    run_enrich_sync_scoped, run_library_sync, spawn_auto_enrich_if_configured,
    spawn_critics_sync_if_idle,
};
use crate::config::{AppConfig, is_forbidden_untangled_host};
use crate::db::Database;
use crate::ingest::JobHub;
use crate::ingest::critics::{parse_critic_corpus, sync_builtin_critics};
use crate::ingest::imdb::sync_imdb_datasets;

#[derive(RustEmbed)]
#[folder = "frontend/dist"]
struct FrontendAssets;

#[derive(Debug, Parser)]
#[command(
    name = "cinegraph",
    version,
    about = "Personal-first movie discovery, critic calibration & library companion"
)]
struct Cli {
    /// Optional path to config.toml
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Start the HTTP API + MCP (/mcp) + embedded Vue 3 web UI server
    Serve {
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        port: Option<u16>,
    },
    /// Run a one-shot ingestion, enrichment, or connector sync from the CLI
    Sync {
        #[command(subcommand)]
        target: SyncTarget,
    },
    /// Run the built-in MCP server over stdio (JSON-RPC 2.0)
    Mcp,
    /// Probe the local HTTP server health endpoint (used by Docker HEALTHCHECK)
    Healthcheck {
        #[arg(long)]
        port: Option<u16>,
    },
}

#[derive(Debug, Subcommand)]
enum SyncTarget {
    /// Stream official IMDb datasets (title.ratings.tsv.gz + title.basics.tsv.gz)
    Imdb {
        #[arg(long)]
        min_votes: Option<i64>,
    },
    /// Sync configured Radarr, Scryer, and Jellyfin libraries
    Library {
        #[arg(long, default_value = "all")]
        source: String,
    },
    /// Run rate-limited TMDB + cached OMDb enrichment
    Enrich {
        #[arg(long, default_value = "all")]
        source: String,
        #[arg(long, default_value = "catalog")]
        scope: String,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        imdb_id: Option<String>,
    },
    /// Sync built-in verified critic RSS feeds (or import a local JSON/YAML corpus file)
    Critics {
        /// Optional path to a local JSON or YAML critic corpus file
        file: Option<PathBuf>,
    },
    /// Run IMDb sync followed by library sync
    All,
}

fn build_cors_layer(allowed_origins: &[String]) -> Option<CorsLayer> {
    let mut parsed: Vec<HeaderValue> = Vec::new();
    for origin in allowed_origins {
        let trimmed = origin.trim();
        if trimmed.is_empty() {
            continue;
        }
        match HeaderValue::from_str(trimmed) {
            Ok(hv) => parsed.push(hv),
            Err(err) => warn!(origin = trimmed, error = %err, "ignoring invalid CORS origin"),
        }
    }

    #[cfg(debug_assertions)]
    if parsed.is_empty() {
        parsed.push(HeaderValue::from_static("http://127.0.0.1:5173"));
        parsed.push(HeaderValue::from_static("http://localhost:5173"));
    }

    if parsed.is_empty() {
        return None;
    }

    Some(
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(parsed))
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::DELETE,
                Method::OPTIONS,
            ])
            .allow_headers([header::CONTENT_TYPE, header::ACCEPT]),
    )
}

const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; img-src 'self' data: https://image.tmdb.org https://images.metahub.space; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'";

fn is_allowed_origin(origin: &str, host_header: Option<&str>, allowed_origins: &[String]) -> bool {
    let trimmed = origin.trim();
    if trimmed.is_empty() {
        return false;
    }
    if allowed_origins
        .iter()
        .any(|o| o.trim().eq_ignore_ascii_case(trimmed))
    {
        return true;
    }
    #[cfg(debug_assertions)]
    if allowed_origins.is_empty()
        && (trimmed.eq_ignore_ascii_case("http://127.0.0.1:5173")
            || trimmed.eq_ignore_ascii_case("http://localhost:5173"))
    {
        return true;
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let Some(origin_host) = parsed.host_str() else {
        return false;
    };
    let origin_authority = match parsed.port() {
        Some(p) => format!("{origin_host}:{p}"),
        None => origin_host.to_string(),
    };
    if let Some(host) = host_header {
        let host_trimmed = host.trim();
        let default_port_suffix = if parsed.scheme() == "https" {
            ":443"
        } else {
            ":80"
        };
        let normalized_host = host_trimmed
            .strip_suffix(default_port_suffix)
            .unwrap_or(host_trimmed);
        return origin_authority.eq_ignore_ascii_case(host_trimmed)
            || origin_authority.eq_ignore_ascii_case(normalized_host);
    }
    false
}

/// Applies strict HTTP security headers and blocks cross-site browser CSRF / simple POST mutations.
async fn security_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let is_mutation = matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::DELETE | Method::PATCH
    );
    let path = req.uri().path();
    let is_api_or_mcp = path.starts_with("/api/") || path == "/mcp" || path.starts_with("/mcp/");

    if is_mutation && is_api_or_mcp {
        if let Some(raw_sfs) = req.headers().get("sec-fetch-site") {
            let Ok(sec_fetch_site) = raw_sfs.to_str() else {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": "Invalid Sec-Fetch-Site header" })),
                )
                    .into_response();
            };
            if sec_fetch_site.eq_ignore_ascii_case("cross-site") {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": "Cross-site mutation blocked" })),
                )
                    .into_response();
            }
        }

        if let Some(raw_origin) = req.headers().get(header::ORIGIN) {
            let Ok(origin) = raw_origin.to_str() else {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": "Invalid Origin header" })),
                )
                    .into_response();
            };
            let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok());
            let allowed = &state.config().server.cors_allowed_origins;
            if !is_allowed_origin(origin, host, allowed) {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": "Origin not allowed" })),
                )
                    .into_response();
            }
        }
    }

    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    resp
}

pub(crate) fn build_app(state: AppState) -> Router {
    let cors = build_cors_layer(&state.config().server.cors_allowed_origins);
    let mut app = Router::new()
        .nest("/api/v1", api::router(state.clone()))
        .route("/mcp", post(mcp::http_handler).with_state(state.clone()))
        .fallback(serve_embedded_ui)
        .layer(middleware::from_fn_with_state(state, security_middleware))
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http());

    if let Some(cors_layer) = cors {
        app = app.layer(cors_layer);
    }

    app
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    // Fast-path native healthcheck before opening SQLite or initializing tracing
    if let Some(Commands::Healthcheck { port }) = cli.command {
        let cfg = AppConfig::load(cli.config.as_deref()).unwrap_or_default();
        let target_port = port.unwrap_or(cfg.server.port);
        let probe_host = match cfg.server.host.trim() {
            "" | "0.0.0.0" => "127.0.0.1".to_string(),
            "::" | "[::]" => "[::1]".to_string(),
            h if h.contains(':') && !h.starts_with('[') => format!("[{h}]"),
            h => h.to_string(),
        };
        let url = format!("http://{probe_host}:{target_port}/api/v1/health");
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .redirect(Policy::none())
            .build()
            .context("failed to build healthcheck client")?;
        let resp = client.get(&url).send().await.context("healthcheck failed")?;
        if !resp.status().is_success() {
            bail!("healthcheck returned HTTP {}", resp.status());
        }
        let body: serde_json::Value = resp
            .json()
            .await
            .context("healthcheck returned non-JSON body")?;
        if body.get("ok") == Some(&json!(true)) && body.get("name") == Some(&json!("cinegraph")) {
            return Ok(());
        }
        bail!("healthcheck returned unexpected payload");
    }

    let is_mcp_stdio = matches!(cli.command, Some(Commands::Mcp));

    // In stdio MCP mode, write all logs strictly to stderr so stdout stays pure JSON-RPC
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("cinegraph=info,tower_http=info"));
    if is_mcp_stdio {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }

    let config_path = AppConfig::resolve_path(cli.config.as_deref());
    let mut cfg = AppConfig::load(cli.config.as_deref())?;
    let db = Database::open(&cfg.server.db_path)?;
    // Apply optional local override (/config/transfers.local.json) alongside bundled transfer guide
    let local_transfers = api::transfers::local_override_path(&config_path);
    if local_transfers.is_file()
        && let Err(err) = db.sync_bundled_transfers(Some(&local_transfers))
    {
        warn!(error = %err, "failed to load local transfers override");
    }
    let user_agent = format!("CineGraph/{}", env!("CARGO_PKG_VERSION"));
    let http = Client::builder()
        .user_agent(&user_agent)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                return attempt.error("too many redirects");
            }
            let url = attempt.url();
            if !matches!(url.scheme(), "http" | "https") {
                return attempt.error("disallowed redirect scheme");
            }
            if let Some(host) = url.host_str()
                && is_forbidden_untangled_host(host)
            {
                return attempt.error("redirect to forbidden host");
            }
            attempt.follow()
        }))
        .build()
        .context("failed to build streaming HTTP client")?;
    let connector_http = Client::builder()
        .user_agent(&user_agent)
        .connect_timeout(Duration::from_secs(15))
        // Per-request timeouts enforce 25s on fast API calls while allowing up to 120s for
        // slow Radarr interactive indexer searches & FlareSolverr/Prowlarr release grabs.
        .timeout(Duration::from_secs(120))
        .redirect(Policy::none())
        .build()
        .context("failed to build connector HTTP client")?;
    let jobs = JobHub::new();

    match cli.command.unwrap_or(Commands::Serve {
        host: None,
        port: None,
    }) {
        Commands::Serve { host, port } => {
            if let Some(h) = host {
                cfg.server.host = h;
            }
            if let Some(p) = port {
                cfg.server.port = p;
            }

            let addr: SocketAddr = format!("{}:{}", cfg.server.host, cfg.server.port)
                .parse()
                .with_context(|| {
                    format!(
                        "invalid listen address {}:{}",
                        cfg.server.host, cfg.server.port
                    )
                })?;

            let state = AppState::new(cfg, config_path, db, http, connector_http, jobs);
            spawn_background_scheduler(state.clone());
            let app = build_app(state);

            let listener = tokio::net::TcpListener::bind(addr)
                .await
                .with_context(|| format!("failed to bind {addr}"))?;

            info!("CineGraph listening on http://{addr} (API: /api/v1, MCP: /mcp)");
            axum::serve(listener, app).await.context("server error")?;
        }
        Commands::Mcp => {
            let state = AppState::new(cfg, config_path, db, http, connector_http, jobs);
            mcp::run_stdio(state).await?;
        }
        Commands::Sync { target } => {
            let state = AppState::new(cfg, config_path, db, http, connector_http, jobs);
            match target {
                SyncTarget::Imdb { min_votes } => {
                    let cur = state.config();
                    let mut imdb_cfg = cur.imdb.clone();
                    if let Some(v) = min_votes {
                        imdb_cfg.min_votes = v;
                    }
                    let job_id = state.jobs.new_job_id();
                    let stats = sync_imdb_datasets(
                        &state.http,
                        &state.db,
                        &imdb_cfg,
                        &cur.scoring,
                        &state.jobs,
                        &job_id,
                    )
                    .await?;
                    info!(
                        ratings_matched = stats.ratings_matched,
                        movies_imported = stats.movies_imported,
                        "IMDb dataset sync complete"
                    );
                }
                SyncTarget::Library { source } => {
                    let job_id = state.jobs.new_job_id();
                    run_library_sync(&state, &source, &job_id).await?;
                    info!("Library sync complete");
                }
                SyncTarget::Enrich {
                    source,
                    scope,
                    limit,
                    imdb_id,
                } => {
                    let job_id = state.jobs.new_job_id();
                    let library_only = scope.eq_ignore_ascii_case("library");
                    let eff_limit = if library_only && limit == 50 { 5000 } else { limit };
                    run_enrich_sync_scoped(
                        &state,
                        &source,
                        library_only,
                        imdb_id.as_deref(),
                        eff_limit,
                        &job_id,
                    )
                    .await?;
                    info!("Enrichment sync complete");
                }
                SyncTarget::Critics { file } => {
                    if let Some(path) = file {
                        let raw = fs::read_to_string(&path)
                            .with_context(|| format!("failed to read {}", path.display()))?;
                        let (critics, reviews) = parse_critic_corpus(&raw)?;
                        let summary = state.db.import_critic_corpus(&critics, &reviews)?;
                        info!(
                            critics = summary.critics_upserted,
                            reviews = summary.reviews_upserted,
                            skipped = summary.reviews_skipped_unknown_movie,
                            movies_updated = summary.movies_stats_updated,
                            "Critic corpus imported & polarization recomputed"
                        );
                    } else {
                        let job_id = state.jobs.new_job_id();
                        let summary =
                            sync_builtin_critics(&state.db, &state.jobs, &job_id).await?;
                        info!(
                            attempted = summary.feeds_attempted,
                            succeeded = summary.feeds_succeeded,
                            reviews = summary.reviews_upserted,
                            movies_updated = summary.movies_stats_updated,
                            "Built-in critics RSS sync complete"
                        );
                    }
                }
                SyncTarget::All => {
                    let cur = state.config();
                    let imdb_job = state.jobs.new_job_id();
                    let stats = sync_imdb_datasets(
                        &state.http,
                        &state.db,
                        &cur.imdb,
                        &cur.scoring,
                        &state.jobs,
                        &imdb_job,
                    )
                    .await?;
                    info!(
                        movies_imported = stats.movies_imported,
                        "IMDb sync complete"
                    );

                    let lib_job = state.jobs.new_job_id();
                    run_library_sync(&state, "all", &lib_job).await?;

                    let critics_job = state.jobs.new_job_id();
                    let _ = sync_builtin_critics(&state.db, &state.jobs, &critics_job).await;
                    info!("All syncs complete");
                }
            }
        }
        Commands::Healthcheck { .. } => unreachable!("handled before main startup"),
    }

    Ok(())
}

/// Continuous server-side background maintenance (zero browser dependency):
/// - After startup settle (8s), auto-syncs built-in prominent critics if empty (and refreshes every 24h).
/// - Phase 1: Continuously enriches 100% of the user's library (owned/monitored) in concurrent 500-film
///   TMDB batches (~20 req/s) with only a 15s pause between waves until every library film has full
///   posters, backdrops, cast/crew, keywords, and TMDB recommendations.
/// - Phase 2: Once the library is complete, quietly enriches top unowned catalog films (250 every 2 min,
///   up to top 5,000) while keeping OMDb strictly within its safe 900/day free-tier budget.
fn spawn_background_scheduler(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(8)).await;
        loop {
            let cfg = state.config();
            let omdb_days = cfg.omdb.recent_refresh_days;
            let db = state.db.clone();
            let check = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
                let stats = db.get_stats()?;
                let critics_count = db.load_all_critics()?.len();
                let last_critics = db.get_meta("last_critics_sync_at")?;
                let lib_tmdb_pending = !db.list_library_movies_needing_tmdb(1)?.is_empty();
                let lib_omdb_pending = !db.list_library_movies_needing_omdb(1, omdb_days)?.is_empty();
                let (omdb_used, omdb_daily_limit) = crate::ingest::omdb::omdb_daily_usage(&db);
                let total_tmdb_enriched: i64 = db
                    .conn()?
                    .query_row(
                        "SELECT COUNT(*) FROM movies WHERE tmdb_enriched_at IS NOT NULL",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                Ok((
                    stats.total_movies,
                    critics_count,
                    last_critics,
                    lib_tmdb_pending,
                    lib_omdb_pending,
                    total_tmdb_enriched as usize,
                    omdb_used < omdb_daily_limit,
                ))
            })
            .await;

            let mut next_sleep = Duration::from_secs(120);

            if let Ok(Ok((
                total_movies,
                critics_count,
                last_critics,
                has_lib_tmdb_pending,
                has_lib_omdb_pending,
                total_tmdb_enriched,
                omdb_within_free_budget,
            ))) = check
                && total_movies > 0
            {
                let needs_critics_refresh = if critics_count == 0 {
                    true
                } else if let Some(ts) = last_critics {
                    is_timestamp_stale_24h(&ts, jiff::Timestamp::now())
                } else {
                    false
                };

                if needs_critics_refresh {
                    spawn_critics_sync_if_idle(state.clone());
                }

                let has_tmdb = !cfg.tmdb.api_key.is_empty();
                let has_omdb = !cfg.omdb.api_key.is_empty();
                let tmdb_paid = cfg.tmdb.paid;
                let omdb_paid = cfg.omdb.paid;

                // Phase 1: Drain 100% of library (TMDB & OMDb run in independent lanes!)
                if has_tmdb && has_lib_tmdb_pending {
                    let wave = if tmdb_paid { 1000 } else { 500 };
                    spawn_auto_enrich_if_configured(state.clone(), true, wave, 0);
                    next_sleep = Duration::from_secs(15);
                } else if has_tmdb && (tmdb_paid || total_tmdb_enriched < 5000) {
                    let wave = if tmdb_paid { 500 } else { 250 };
                    spawn_auto_enrich_if_configured(state.clone(), false, wave, 0);
                }

                let omdb_can_run = has_omdb && (omdb_paid || omdb_within_free_budget);
                if omdb_can_run && has_lib_omdb_pending {
                    let wave = if omdb_paid { 500 } else { 75 };
                    spawn_auto_enrich_if_configured(state.clone(), true, 0, wave);
                    if omdb_paid {
                        next_sleep = next_sleep.min(Duration::from_secs(15));
                    }
                } else if omdb_can_run {
                    let wave = if omdb_paid { 250 } else { 50 };
                    spawn_auto_enrich_if_configured(state.clone(), false, 0, wave);
                }
            }

            tokio::time::sleep(next_sleep).await;
        }
    });
}

fn is_static_asset_request(path: &str) -> bool {
    if path.starts_with("assets/") {
        return true;
    }
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "js" | "mjs"
            | "css"
            | "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "svg"
            | "ico"
            | "woff"
            | "woff2"
            | "ttf"
            | "map"
            | "json"
            | "txt"
            | "xml"
    )
}

async fn serve_embedded_ui(method: Method, uri: Uri) -> Response {
    let raw_path = uri.path().trim_start_matches('/');

    // Never serve index.html for unknown /api* or /mcp* paths
    if raw_path == "api"
        || raw_path.starts_with("api/")
        || raw_path == "mcp"
        || raw_path.starts_with("mcp/")
    {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Endpoint not found" })),
        )
            .into_response();
    }

    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }

    let candidate = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };

    if let Some(file) = FrontendAssets::get(candidate) {
        return asset_response(candidate, file.data.into_owned());
    }

    // SPA fallback for Vue Router paths (skip missing static assets)
    if !is_static_asset_request(candidate)
        && let Some(index) = FrontendAssets::get("index.html")
    {
        return asset_response("index.html", index.data.into_owned());
    }

    (
        StatusCode::NOT_FOUND,
        "Frontend bundle not found. Run scripts/build.sh or use scripts/dev.sh.",
    )
        .into_response()
}

fn asset_response(path: &str, bytes: Vec<u8>) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };

    let mut resp = Response::new(axum::body::Body::from(bytes));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime.as_ref())
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    resp
}

/// Returns true if an RFC 3339 timestamp (`...Z` or `...+00:00` from earlier builds)
/// is at least 24 hours older than `now`.
fn is_timestamp_stale_24h(ts: &str, now: jiff::Timestamp) -> bool {
    ts.parse::<jiff::Timestamp>()
        .map(|dt| now.duration_since(dt).as_hours() >= 24)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use tempfile::tempdir;
    use tower::ServiceExt;

    use super::*;
    use crate::db::movies::{BrowseFilter, ImdbMovieInput, SortBy};

    fn test_app() -> Router {
        let state = AppState::new(
            AppConfig::default(),
            PathBuf::from("/nonexistent-test-dir/config.toml"),
            Database::open_in_memory().unwrap(),
            Client::new(),
            Client::new(),
            JobHub::new(),
        );
        build_app(state)
    }

    #[tokio::test]
    async fn unknown_api_and_mcp_paths_return_404_json_never_spa_html() {
        let app = test_app();

        for path in ["/api/bad", "/api/v1/does-not-exist", "/mcp/bad"] {
            let resp = app
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "path {path}");
            let ct = resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            assert!(
                ct.contains("application/json"),
                "expected JSON content-type for {path}, got {ct}"
            );
        }
    }

    #[tokio::test]
    async fn cors_rejects_untrusted_origin() {
        let app = test_app();
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/health")
                    .header(header::ORIGIN, "https://evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(
            resp.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none(),
            "untrusted origin must not receive Access-Control-Allow-Origin"
        );
    }

    #[tokio::test]
    async fn api_validation_guards_nan_non_object_view_invalid_grab_and_autopull_dry_run_default() {
        let app = test_app();

        // 1. balance=NaN -> 400
        let nan_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/movies?balance=NaN")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(nan_resp.status(), StatusCode::BAD_REQUEST);

        // 2. POST /api/v1/views with non-object filter -> 400
        let view_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/views")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"Bad","filter":"not-an-object"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(view_resp.status(), StatusCode::BAD_REQUEST);

        // 3. POST /api/v1/actions/grab with invalid imdb_id -> 400
        let grab_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/actions/grab")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"imdb_id":"bad-id","title":"Test"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(grab_resp.status(), StatusCode::BAD_REQUEST);

        // 4. POST /api/v1/autopull/run with {} -> defaults to dry_run: true (fail-safe!)
        let autopull_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/autopull/run")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(autopull_resp.status(), StatusCode::OK);
        let bytes = to_bytes(autopull_resp.into_body(), 1024 * 64).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["dry_run"], json!(true));
    }

    #[tokio::test]
    async fn setup_wizard_endpoints_persist_config_without_leaking_secrets() {
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let state = AppState::new(
            AppConfig::default(),
            cfg_path.clone(),
            Database::open_in_memory().unwrap(),
            Client::new(),
            Client::new(),
            JobHub::new(),
        );
        let app = build_app(state);

        // 1. Initial setup status reports onboarding incomplete & writable config
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/setup/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let status_json: serde_json::Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(status_json["onboarding_completed"], json!(false));
        assert_eq!(status_json["config_writable"], json!(true));

        // 2. Reject Untangled URL cleanly
        let bad_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/setup/config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"radarr":{"enabled":true,"url":"https://movies.slidebean.com","api_key":"k"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

        // 3. Save valid Radarr + TMDB config, assert persisted to disk and secret NOT returned
        let save_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/setup/config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"tmdb_api_key":"SUPER_SECRET_TMDB","radarr":{"enabled":true,"url":"http://radarr.local:7878","api_key":"SUPER_SECRET_RADARR"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(save_resp.status(), StatusCode::OK);
        let save_body = String::from_utf8(
            to_bytes(save_resp.into_body(), 65536)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(!save_body.contains("SUPER_SECRET_TMDB"));
        assert!(!save_body.contains("SUPER_SECRET_RADARR"));
        let save_json: serde_json::Value = serde_json::from_str(&save_body).unwrap();
        assert_eq!(save_json["persisted_to_disk"], json!(true));
        assert_eq!(save_json["config"]["tmdb_configured"], json!(true));
        assert_eq!(save_json["config"]["radarr"]["configured"], json!(true));
        assert!(cfg_path.is_file());

        // 4. Reject URL origin swap without re-entering API key (prevents credential exfiltration!)
        let swap_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/setup/config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"radarr":{"enabled":true,"url":"http://attacker.example:7878"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(swap_resp.status(), StatusCode::BAD_REQUEST);

        // 4b. Reject 2-step URL-clear bypass (clearing URL while keeping API key)
        let clear_url_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/setup/config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"radarr":{"enabled":false,"url":""}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(clear_url_resp.status(), StatusCode::BAD_REQUEST);

        // 4c. Cross-port same-host CSRF Origin must be blocked (strict authority comparison)
        assert!(!is_allowed_origin(
            "http://media.home.lan:8080",
            Some("media.home.lan"),
            &[],
        ));
        assert!(!is_allowed_origin(
            "ftp://media.home.lan",
            Some("media.home.lan"),
            &[],
        ));
        assert!(is_allowed_origin(
            "https://media.home.lan",
            Some("media.home.lan"),
            &[],
        ));
        assert!(is_allowed_origin(
            "https://media.home.lan",
            Some("media.home.lan:443"),
            &[],
        ));

        // 5. Reject cross-site CSRF mutation via Sec-Fetch-Site: cross-site
        let csrf_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/setup/complete")
                    .header("sec-fetch-site", "cross-site")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(csrf_resp.status(), StatusCode::FORBIDDEN);

        // 6. Complete onboarding and verify strict HTTP security headers
        let done_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/setup/complete")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"completed":true}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(done_resp.status(), StatusCode::OK);
        assert_eq!(
            done_resp.headers().get(header::X_CONTENT_TYPE_OPTIONS),
            Some(&HeaderValue::from_static("nosniff"))
        );
        assert_eq!(
            done_resp.headers().get(header::X_FRAME_OPTIONS),
            Some(&HeaderValue::from_static("DENY"))
        );
        assert!(
            done_resp
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .is_some()
        );
    }

    #[test]
    fn perf_cache_and_parallel_serendipity_scale_cleanly_over_5k_catalog() {
        let db = Database::open_in_memory().unwrap();
        let cfg = AppConfig::default();

        let movies: Vec<ImdbMovieInput> = (0..5_000)
            .map(|i| ImdbMovieInput {
                imdb_id: format!("tt{:07}", 1_000_000 + i),
                title: format!("Synthetic Film {i}"),
                original_title: None,
                year: Some(1960 + (i % 65) as i32),
                runtime_min: Some(85 + (i % 70) as i32),
                genres: vec![
                    ["Drama", "Sci-Fi", "Thriller", "Crime", "Comedy"][i % 5].to_string(),
                    ["Mystery", "Action", "Horror", "Romance"][i % 4].to_string(),
                ],
                imdb_rating: 5.5 + ((i % 40) as f64) * 0.1,
                imdb_votes: 1_000 + (i as i64 * 137),
            })
            .collect();

        db.bulk_upsert_imdb_movies(&movies, &cfg.scoring).unwrap();

        // Warm & measure cached list_genres + get_stats
        let cold_start = Instant::now();
        let g1 = db.list_genres().unwrap();
        let s1 = db.get_stats().unwrap();
        let cold_us = cold_start.elapsed().as_micros();

        let hot_start = Instant::now();
        let g2 = db.list_genres().unwrap();
        let s2 = db.get_stats().unwrap();
        let hot_us = hot_start.elapsed().as_micros();

        assert_eq!(g1, g2);
        assert_eq!(s1.total_movies, 5_000);
        assert_eq!(s2.total_movies, 5_000);
        assert!(
            hot_us < cold_us || hot_us < 500,
            "cached stats+genres should be sub-millisecond (cold={cold_us}us, hot={hot_us}us)"
        );

        // Parallel Rayon Serendipity query across 5,000 rows
        let filter = BrowseFilter {
            serendipity: 0.65,
            sort_by: SortBy::Composite,
            limit: 25,
            offset: 0,
            weights: cfg.scoring.default_weights(),
            imdb_prior_votes: cfg.scoring.imdb_prior_votes,
            tmdb_prior_votes: cfg.scoring.tmdb_prior_votes,
            global_mean: cfg.scoring.global_mean,
            ..Default::default()
        };
        let res = db.browse_movies(&filter, None).unwrap();
        assert_eq!(res.total, 5_000);
        assert_eq!(res.items.len(), 25);

        // 1. Default-weights Discover fast-path vs custom-weight dynamic SQL over 5,000 films
        let default_filter = BrowseFilter {
            sort_by: SortBy::Composite,
            limit: 50,
            offset: 0,
            weights: cfg.scoring.default_weights(),
            imdb_prior_votes: cfg.scoring.imdb_prior_votes,
            tmdb_prior_votes: cfg.scoring.tmdb_prior_votes,
            global_mean: cfg.scoring.global_mean,
            ..Default::default()
        };
        let mut custom_weights = cfg.scoring.default_weights();
        custom_weights.imdb = 0.55;
        let dynamic_filter = BrowseFilter {
            weights: custom_weights,
            ..default_filter.clone()
        };

        let dyn_start = Instant::now();
        let dyn_res = db.browse_movies(&dynamic_filter, None).unwrap();
        let dyn_us = dyn_start.elapsed().as_micros();

        let idx_start = Instant::now();
        let idx_res = db.browse_movies(&default_filter, None).unwrap();
        let idx_us = idx_start.elapsed().as_micros();
        assert_eq!(dyn_res.items.len(), 50);
        assert_eq!(idx_res.items.len(), 50);

        // Verify EXPLAIN QUERY PLAN uses idx_movies_composite_votes with ZERO temp B-tree sort
        {
            let conn = db.conn().unwrap();
            let mut stmt = conn
                .prepare(
                    "EXPLAIN QUERY PLAN
                     SELECT m.imdb_id FROM movies m
                     ORDER BY m.composite_score DESC, m.imdb_votes DESC, m.imdb_id ASC
                     LIMIT 50",
                )
                .unwrap();
            let details: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(3))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            let joined = details.join(" | ");
            assert!(
                joined.contains("idx_movies_composite_votes"),
                "expected idx_movies_composite_votes in plan, got: {joined}"
            );
            assert!(
                !joined.to_ascii_uppercase().contains("TEMP B-TREE"),
                "unexpected TEMP B-TREE in plan: {joined}"
            );
        }

        // 2. Seed 2,500 library movies and benchmark cold vs cached library_browse + A-Z jump + quality sort
        let arr_items: Vec<crate::connectors::ArrLibraryItem> = (0..2_500)
            .map(|i| crate::connectors::ArrLibraryItem {
                imdb_id: Some(format!("tt{:07}", 1_000_000 + i)),
                arr_id: format!("{}", i + 1),
                monitored: true,
                has_file: i % 10 != 0,
                resolution: Some(if i % 3 == 0 { "2160p" } else { "1080p" }.into()),
                quality_name: Some(
                    if i % 3 == 0 {
                        "Remux-2160p"
                    } else if i % 3 == 1 {
                        "Bluray-1080p"
                    } else {
                        "WEBDL-1080p"
                    }
                    .into(),
                ),
                quality_rank: if i % 10 == 0 {
                    0
                } else if i % 3 == 0 {
                    100
                } else if i % 3 == 1 {
                    60
                } else {
                    50
                },
                size_on_disk_bytes: Some((12 + (i % 50) as i64) * 1024 * 1024 * 1024),
                ..Default::default()
            })
            .collect();
        db.sync_arr_library("radarr", &arr_items).unwrap();

        let mappings = crate::engine::transfers::TransferProfileMappings::default();
        let profiles = std::collections::HashMap::new();
        let lib_cold_start = Instant::now();
        let lib_cold = crate::api::library_browse::query_library_browse(
            &db,
            &crate::api::library_browse::LibraryBrowseParams {
                sort: Some("quality".into()),
                dir: Some("asc".into()),
                limit: Some(60),
                ..Default::default()
            },
            &mappings,
            &profiles,
            None,
            None,
            None,
        )
        .unwrap();
        let lib_cold_us = lib_cold_start.elapsed().as_micros();

        let lib_warm_start = Instant::now();
        let lib_warm = crate::api::library_browse::query_library_browse(
            &db,
            &crate::api::library_browse::LibraryBrowseParams {
                sort: Some("quality".into()),
                dir: Some("desc".into()),
                letter: Some("S".into()),
                limit: Some(60),
                ..Default::default()
            },
            &mappings,
            &profiles,
            None,
            None,
            None,
        )
        .unwrap();
        let lib_warm_us = lib_warm_start.elapsed().as_micros();

        assert_eq!(lib_cold.total, 2_500);
        assert_eq!(lib_warm.total, 2_500);
        eprintln!(
            "PERF_BENCH_5K: discover_dynamic={dyn_us}us discover_indexed={idx_us}us | library_browse_2.5k_cold={lib_cold_us}us library_browse_2.5k_warm={lib_warm_us}us | stats_cold={cold_us}us stats_warm={hot_us}us"
        );
    }

    #[test]
    fn rfc3339_staleness_check_accepts_both_z_and_offset_timestamps() {
        let now: jiff::Timestamp = "2026-04-16T12:00:00Z".parse().unwrap();

        // New jiff-formatted UTC (`Z`) timestamps
        assert!(is_timestamp_stale_24h("2026-04-15T12:00:00Z", now));
        assert!(is_timestamp_stale_24h("2026-04-14T23:59:59.123456Z", now));
        assert!(!is_timestamp_stale_24h("2026-04-15T12:00:01Z", now));

        // Legacy explicit-offset (`+00:00` and non-UTC offset) RFC 3339 timestamps
        assert!(is_timestamp_stale_24h("2026-04-15T12:00:00+00:00", now));
        assert!(is_timestamp_stale_24h(
            "2026-04-15T11:59:59.987654321+00:00",
            now
        ));
        assert!(!is_timestamp_stale_24h(
            "2026-04-16T10:30:00.500000+00:00",
            now
        ));
        assert!(is_timestamp_stale_24h("2026-04-15T07:00:00-05:00", now));

        // Invalid or empty timestamps safely fail closed
        assert!(!is_timestamp_stale_24h("", now));
        assert!(!is_timestamp_stale_24h("not-a-timestamp", now));
    }
}
