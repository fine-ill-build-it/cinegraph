// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

#![forbid(unsafe_code)]

use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use reqwest::Client;
use reqwest::redirect::Policy;
use serde_json::json;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use cinegraph::api::AppState;
use cinegraph::api::actions::{run_enrich_sync_scoped, run_library_sync};
use cinegraph::config::AppConfig;
use cinegraph::db::Database;
use cinegraph::ingest::JobHub;
use cinegraph::ingest::critics::{parse_critic_corpus, sync_builtin_critics};
use cinegraph::ingest::imdb::sync_imdb_datasets;
use cinegraph::{
    api, build_app, build_http_clients, mcp, resolve_healthcheck_url, spawn_background_scheduler,
};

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

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    // Fast-path native healthcheck before opening SQLite or initializing tracing
    if let Some(Commands::Healthcheck { port }) = cli.command {
        let cfg = AppConfig::load(cli.config.as_deref()).unwrap_or_default();
        let target_port = port.unwrap_or(cfg.server.port);
        let url = resolve_healthcheck_url(&cfg.server.host, target_port);
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .redirect(Policy::none())
            .build()
            .context("failed to build healthcheck client")?;
        let resp = client
            .get(&url)
            .send()
            .await
            .context("healthcheck failed")?;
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
    let (http, connector_http) = build_http_clients()?;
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
                    let eff_limit = if library_only && limit == 50 {
                        5000
                    } else {
                        limit
                    };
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
                        let summary = sync_builtin_critics(&state.db, &state.jobs, &job_id).await?;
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
