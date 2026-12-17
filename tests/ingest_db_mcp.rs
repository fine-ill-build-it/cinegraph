// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::collections::HashMap;
use std::io::Write;

use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use flate2::Compression;
use flate2::write::GzEncoder;
use reqwest::Client;
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::net::TcpListener;

use cinegraph::api::AppState;
use cinegraph::config::{AppConfig, ImdbConfig, OmdbConfig, SecretString, TmdbConfig};
use cinegraph::connectors::ArrLibraryItem;
use cinegraph::db::Database;
use cinegraph::db::movies::ImdbMovieInput;
use cinegraph::ingest::JobHub;
use cinegraph::ingest::imdb::sync_imdb_datasets;
use cinegraph::ingest::omdb::{OmdbClient, OmdbLookupOutcome, omdb_daily_usage};
use cinegraph::ingest::tmdb::TmdbClient;

fn gzip_bytes(text: &str) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(text.as_bytes()).unwrap();
    enc.finish().unwrap()
}

async fn start_mock_ingest_server() -> String {
    let router = Router::new()
        // --- IMDb .tsv.gz endpoints ---
        .route(
            "/imdb/title.ratings.tsv.gz",
            get(|| async {
                let tsv = "tconst\taverageRating\tnumVotes\n\
                           tt0111161\t9.3\t2900000\n\
                           tt0133093\t8.7\t2100000\n\
                           tt0000001\t5.0\t10\n";
                gzip_bytes(tsv)
            }),
        )
        .route(
            "/imdb/title.basics.tsv.gz",
            get(|| async {
                let tsv = "tconst\ttitleType\tprimaryTitle\toriginalTitle\tisAdult\tstartYear\tendYear\truntimeMinutes\tgenres\n\
                           tt0111161\tmovie\tThe Shawshank Redemption\tThe Shawshank Redemption\t0\t1994\t\\N\t142\tDrama\n\
                           tt0133093\tmovie\tThe Matrix\tThe Matrix\t0\t1999\t\\N\t136\tAction,Sci-Fi\n";
                gzip_bytes(tsv)
            }),
        )
        // --- TMDB v3 mock ---
        .route(
            "/tmdb/configuration",
            get(|| async { Json(json!({ "images": { "base_url": "https://image.tmdb.org/t/p/" } })) }),
        )
        .route(
            "/tmdb/find/{imdb_id}",
            get(|Path(imdb_id): Path<String>| async move {
                match imdb_id.as_str() {
                    "tt0111161" => Json(json!({ "movie_results": [{ "id": 278 }] })),
                    "tt0133093" => Json(json!({ "movie_results": [{ "id": 603 }] })),
                    _ => Json(json!({ "movie_results": [] })),
                }
            }),
        )
        .route(
            "/tmdb/movie/{tmdb_id}",
            get(|Path(tmdb_id): Path<i64>| async move {
                match tmdb_id {
                    278 => (
                        StatusCode::OK,
                        Json(json!({
                            "id": 278,
                            "imdb_id": "tt0111161",
                            "title": "The Shawshank Redemption",
                            "original_title": "The Shawshank Redemption",
                            "release_date": "1994-09-23",
                            "runtime": 142,
                            "original_language": "en",
                            "overview": "Two imprisoned men bond over a number of years.",
                            "tagline": "Fear can hold you prisoner. Hope can set you free.",
                            "poster_path": "/shawshank.jpg",
                            "backdrop_path": "/shawshank_bg.jpg",
                            "vote_average": 8.7,
                            "vote_count": 26000,
                            "genres": [{ "id": 18, "name": "Drama" }],
                            "production_countries": [{ "iso_3166_1": "US", "name": "United States" }],
                            "credits": {
                                "crew": [
                                    { "id": 4027, "name": "Frank Darabont", "job": "Director", "department": "Directing" },
                                    { "id": 151, "name": "Roger Deakins", "job": "Director of Photography", "department": "Camera" },
                                    { "id": 153, "name": "Thomas Newman", "job": "Original Music Composer", "department": "Sound" }
                                ],
                                "cast": [
                                    { "id": 504, "name": "Tim Robbins", "order": 0 },
                                    { "id": 192, "name": "Morgan Freeman", "order": 1 }
                                ]
                            },
                            "keywords": {
                                "keywords": [{ "id": 378, "name": "prison" }]
                            },
                            "recommendations": {
                                "results": [{ "id": 603 }]
                            }
                        })),
                    ),
                    603 => (
                        StatusCode::OK,
                        Json(json!({
                            "id": 603,
                            "imdb_id": "tt0133093",
                            "title": "The Matrix",
                            "release_date": "1999-03-31",
                            "runtime": 136,
                            "original_language": "en",
                            "overview": "A hacker learns the truth about his reality.",
                            "poster_path": "/matrix.jpg",
                            "vote_average": 8.2,
                            "vote_count": 25000,
                            "belongs_to_collection": { "id": 2344, "name": "The Matrix Collection", "poster_path": "/mcol.jpg" },
                            "genres": [{ "id": 28, "name": "Action" }, { "id": 878, "name": "Science Fiction" }],
                            "production_countries": [{ "iso_3166_1": "US", "name": "United States" }],
                            "credits": { "crew": [], "cast": [] },
                            "keywords": { "keywords": [] },
                            "recommendations": { "results": [] }
                        })),
                    ),
                    _ => (StatusCode::NOT_FOUND, Json(json!({ "status_code": 34, "status_message": "Not found" }))),
                }
            }),
        )
        // --- OMDb mock ---
        .route(
            "/omdb",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                match q.get("i").map(String::as_str) {
                    Some("tt9999997") => (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "Response": "False", "Error": "Upstream error" })),
                    ),
                    Some("tt9999996") => (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "Response": "False", "Error": "Invalid API key!" })),
                    ),
                    Some("tt9999998") => (
                        StatusCode::OK,
                        Json(json!({
                            "Response": "False",
                            "Error": "Request limit reached!"
                        })),
                    ),
                    Some("tt0111161") => (
                        StatusCode::OK,
                        Json(json!({
                            "Response": "True",
                            "Rated": "R",
                            "Awards": "Nominated for 7 Oscars.",
                            "BoxOffice": "$28,767,189",
                            "Metascore": "82",
                            "Ratings": [
                                { "Source": "Rotten Tomatoes", "Value": "89%" },
                                { "Source": "Metacritic", "Value": "82/100" }
                            ],
                            "tomatoUserMeter": "98"
                        })),
                    ),
                    _ => (
                        StatusCode::OK,
                        Json(json!({
                            "Response": "False",
                            "Error": "Movie not found!"
                        })),
                    ),
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn imdb_tmdb_and_omdb_ingest_pipelines_work_offline_against_mock_server() {
    let base = start_mock_ingest_server().await;
    let dir = tempdir().unwrap();
    let db = Database::open(&dir.path().join("ingest.db")).unwrap();
    let cfg = AppConfig::default();
    let http = Client::new();
    let jobs = JobHub::new();

    // 1. Streaming IMDb .tsv.gz sync
    let imdb_cfg = ImdbConfig {
        base_url: format!("{base}/imdb"),
        min_votes: 500,
        include_adult: false,
    };
    let imdb_stats = sync_imdb_datasets(&http, &db, &imdb_cfg, &cfg.scoring, &jobs, "job-imdb")
        .await
        .unwrap();
    assert_eq!(imdb_stats.ratings_matched, 2);
    assert_eq!(imdb_stats.movies_imported, 2);

    // Seed a third movie with a stale Radarr TMDB ID (999999 -> 404) so fallback-to-find & stamp_not_found run
    db.bulk_upsert_imdb_movies(
        &[ImdbMovieInput {
            imdb_id: "tt5218270".into(),
            title: "Riddick: Furya".into(),
            original_title: None,
            year: Some(2026),
            runtime_min: None,
            genres: vec!["Sci-Fi".into()],
            imdb_rating: 6.5,
            imdb_votes: 1000,
        }],
        &cfg.scoring,
    )
    .unwrap();
    db.sync_arr_library(
        "radarr",
        &[ArrLibraryItem {
            imdb_id: Some("tt5218270".into()),
            tmdb_id: Some(999_999),
            arr_id: "77".into(),
            monitored: true,
            has_file: false,
            ..Default::default()
        }],
    )
    .unwrap();

    // 2. TMDB client: health_check (v3 key & v4 Bearer), single enrich, and batch enrich
    let tmdb_cfg = TmdbConfig {
        api_key: SecretString::new("test-tmdb-v3-key"),
        rate_limit_ms: 20,
        paid: true,
    };
    let tmdb = TmdbClient::with_base_url(http.clone(), &tmdb_cfg, format!("{base}/tmdb"));
    let hc = tmdb.health_check().await.unwrap();
    assert!(hc.ok);

    let bearer_cfg = TmdbConfig {
        api_key: SecretString::new("Bearer header.payload.signature"),
        rate_limit_ms: 20,
        paid: false,
    };
    let tmdb_bearer = TmdbClient::with_base_url(http.clone(), &bearer_cfg, format!("{base}/tmdb"));
    assert!(tmdb_bearer.health_check().await.unwrap().ok);

    let stats = tmdb
        .enrich_batch_scoped(&db, &cfg.scoring, false, 10, &jobs, "job-tmdb")
        .await
        .unwrap();
    assert_eq!(stats.enriched, 2);
    // Stale TMDB ID 999999 must be stamped as not-found and NOT re-queued
    assert!(db.list_library_movies_needing_tmdb(10).unwrap().is_empty());

    // 3. OMDb client: health_check, Found, NotFound, RateLimited, and enrich_batch_scoped
    let omdb_cfg = OmdbConfig {
        api_key: SecretString::new("test-omdb-key"),
        rate_limit_ms: 25,
        recent_refresh_days: 30,
        paid: false,
    };
    let omdb = OmdbClient::with_base_url(http.clone(), &omdb_cfg, format!("{base}/omdb"));
    assert!(omdb.health_check().await.unwrap().ok);
    assert!(matches!(
        omdb.fetch_scores("tt0111161").await.unwrap(),
        OmdbLookupOutcome::Found(_)
    ));
    assert_eq!(
        omdb.fetch_scores("tt9999998").await.unwrap(),
        OmdbLookupOutcome::RateLimited
    );
    assert_eq!(
        omdb.fetch_scores("tt0000002").await.unwrap(),
        OmdbLookupOutcome::NotFound
    );

    let omdb_stats = omdb
        .enrich_batch_scoped(&db, &cfg.scoring, false, 10, &jobs, "job-omdb")
        .await
        .unwrap();
    assert!(omdb_stats.attempted >= 1);
    let (used, limit) = omdb_daily_usage(&db);
    assert!(used > 0 && limit > 0);
}

#[tokio::test]
async fn config_persistence_cache_invalidation_and_mcp_tools_work_cleanly() {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");

    // 1. Config save + reload + validation
    let mut cfg = AppConfig::default();
    cfg.server.port = 7499;
    cfg.server.cors_allowed_origins = vec!["https://cinegraph.example.com".into()];
    cfg.tmdb.api_key = SecretString::new("SECRET_KEY");
    cfg.save_to_file(&cfg_path).unwrap();

    let reloaded = AppConfig::load(Some(&cfg_path)).unwrap();
    assert_eq!(reloaded.server.port, 7499);
    assert_eq!(reloaded.tmdb.api_key.expose(), "SECRET_KEY");

    // 2. Database cache invalidation & credits/detail lookups
    let db = Database::open(&dir.path().join("mcp.db")).unwrap();
    db.bulk_upsert_imdb_movies(
        &[ImdbMovieInput {
            imdb_id: "tt0103064".into(),
            title: "Terminator 2: Judgment Day".into(),
            original_title: None,
            year: Some(1991),
            runtime_min: Some(137),
            genres: vec!["Action".into(), "Sci-Fi".into()],
            imdb_rating: 8.6,
            imdb_votes: 1_200_000,
        }],
        &cfg.scoring,
    )
    .unwrap();
    assert_eq!(db.get_stats().unwrap().total_movies, 1);
    db.bump_library();
    db.bump_critics();
    db.bump_genome();

    // 3. Exercise MCP JSON-RPC dispatch across tools & error paths
    let state = AppState::new(
        cfg,
        cfg_path,
        db,
        Client::new(),
        Client::new(),
        JobHub::new(),
    );
    // Verify MCP initialize, tools/list, ping, notifications, all valid tools, and error handling
    let init_req: cinegraph::mcp::JsonRpcRequest = serde_json::from_value(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {}
    }))
    .unwrap();
    let init_val: Value =
        serde_json::to_value(cinegraph::mcp::handle_rpc(&state, init_req).await.unwrap()).unwrap();
    assert!(init_val["error"].is_null());
    assert_eq!(init_val["result"]["serverInfo"]["name"], "cinegraph");

    let list_req: cinegraph::mcp::JsonRpcRequest = serde_json::from_value(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    }))
    .unwrap();
    let list_val: Value =
        serde_json::to_value(cinegraph::mcp::handle_rpc(&state, list_req).await.unwrap()).unwrap();
    assert!(list_val["error"].is_null());
    assert!(list_val["result"]["tools"].as_array().unwrap().len() >= 10);

    // Notification (id: None) returns None
    let notif: cinegraph::mcp::JsonRpcRequest = serde_json::from_value(json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized",
        "params": {}
    }))
    .unwrap();
    assert!(cinegraph::mcp::handle_rpc(&state, notif).await.is_none());

    // Valid read-only MCP tool calls must succeed with structured JSON payloads
    for (name, args) in [
        ("discover_movies", json!({ "q": "Matrix", "limit": 5 })),
        (
            "discover_movies",
            json!({ "balance": 0.8, "min_score": 60.0, "year_min": 1990, "year_max": 2020, "genre": "Sci-Fi" }),
        ),
        ("calibration_status", json!({ "min_critics": 2 })),
        (
            "following_feed",
            json!({ "min_critic_score": 70.0, "not_in_library": false, "unwatched": false, "limit": 10 }),
        ),
        ("library_diff", json!({ "limit": 10 })),
        ("taste_genome", json!({ "serendipity": 0.4, "limit": 10 })),
        (
            "tonight_picker",
            json!({ "scope": "discover", "tone": "tense_bleak", "max_runtime_min": 150, "serendipity": 0.3, "offset": 0 }),
        ),
        (
            "tonight_picker",
            json!({ "scope": "library_unwatched", "tone": "hypnotic_vibes" }),
        ),
        (
            "tonight_picker",
            json!({ "scope": "discover", "tone": "kinetic_fun" }),
        ),
        (
            "tonight_picker",
            json!({ "scope": "discover", "tone": "any" }),
        ),
        ("canon_progress", json!({})),
        ("canon_progress", json!({ "pack_id": "sight-and-sound" })),
        ("get_transfer_guide", json!({ "imdb_id": "tt0103064" })),
        (
            "get_transfer_guide",
            json!({ "video_tier": "4k_botched_stay_1080p", "has_edition_trap": false, "in_library": false, "search": "Terminator" }),
        ),
        ("audit_library_transfers", json!({})),
        ("audit_library_transfers", json!({ "flag": "botched_4k" })),
    ] {
        let req: cinegraph::mcp::JsonRpcRequest = serde_json::from_value(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        }))
        .unwrap();
        let val: Value =
            serde_json::to_value(cinegraph::mcp::handle_rpc(&state, req).await.unwrap()).unwrap();
        assert!(
            val["error"].is_null(),
            "tool {name} returned rpc error: {val}"
        );
        assert!(
            val["result"]["isError"].is_null(),
            "tool {name} returned isError=true: {val}"
        );
        let text = val["result"]["content"][0]["text"]
            .as_str()
            .expect("expected text content");
        let parsed: Value = serde_json::from_str(text)
            .unwrap_or_else(|e| panic!("tool {name} did not return valid JSON: {e}"));
        assert!(parsed.is_object() || parsed.is_array());
    }

    // Invalid tool arguments / unknown tools must surface result.isError == true
    for (name, args) in [
        ("canon_progress", json!({ "pack_id": "missing-pack" })),
        ("pull_the_thread", json!({ "imdb_id": "tt9999999" })),
        ("pull_the_thread", json!({ "imdb_id": "invalid-id" })),
        ("unknown_tool_name", json!({})),
    ] {
        let req: cinegraph::mcp::JsonRpcRequest = serde_json::from_value(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        }))
        .unwrap();
        let val: Value =
            serde_json::to_value(cinegraph::mcp::handle_rpc(&state, req).await.unwrap()).unwrap();
        assert_eq!(
            val["result"]["isError"], true,
            "expected isError=true for {name}({args}), got {val}"
        );
    }

    // ping succeeds; unknown RPC method returns JSON-RPC -32601
    let ping_req: cinegraph::mcp::JsonRpcRequest = serde_json::from_value(json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "ping",
        "params": {}
    }))
    .unwrap();
    let ping_val: Value =
        serde_json::to_value(cinegraph::mcp::handle_rpc(&state, ping_req).await.unwrap()).unwrap();
    assert!(ping_val["error"].is_null());

    let unknown_method_req: cinegraph::mcp::JsonRpcRequest = serde_json::from_value(json!({
        "jsonrpc": "2.0",
        "id": 8,
        "method": "resources/list",
        "params": {}
    }))
    .unwrap();
    let unk_val: Value = serde_json::to_value(
        cinegraph::mcp::handle_rpc(&state, unknown_method_req)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(unk_val["error"]["code"], -32601);

    // Exercise OMDb HTTP 500, invalid API key error, and free-tier daily budget exhaustion
    let base = start_mock_ingest_server().await;
    let omdb_err_cfg = OmdbConfig {
        api_key: SecretString::new("test-key"),
        rate_limit_ms: 10,
        recent_refresh_days: 30,
        paid: false,
    };
    let omdb_err = OmdbClient::with_base_url(Client::new(), &omdb_err_cfg, format!("{base}/omdb"));
    assert!(omdb_err.fetch_scores("tt9999997").await.is_err());
    assert!(omdb_err.fetch_scores("tt9999996").await.is_err());

    // Exhaust free-tier OMDb daily budget -> enrich_batch_scoped short-circuits with budget_exhausted = true
    let today = jiff::Timestamp::now().strftime("%Y-%m-%d").to_string();
    state.db.set_meta("omdb_daily_date", &today).unwrap();
    state.db.set_meta("omdb_daily_count", "900").unwrap();
    let exhausted = omdb_err
        .enrich_batch_scoped(
            &state.db,
            &state.config().scoring,
            false,
            10,
            &state.jobs,
            "job-omdb-cap",
        )
        .await
        .unwrap();
    assert!(exhausted.budget_exhausted);
    assert_eq!(exhausted.attempted, 0);

    // Paid OMDb ignores free-tier daily cap and enriches via enrich_one_cached (miss then cache hit)
    let omdb_paid_cfg = OmdbConfig {
        api_key: SecretString::new("paid-key"),
        rate_limit_ms: 10,
        recent_refresh_days: 30,
        paid: true,
    };
    let omdb_paid =
        OmdbClient::with_base_url(Client::new(), &omdb_paid_cfg, format!("{base}/omdb"));
    state
        .db
        .bulk_upsert_imdb_movies(
            &[ImdbMovieInput {
                imdb_id: "tt0111161".into(),
                title: "The Shawshank Redemption".into(),
                original_title: None,
                year: Some(1994),
                runtime_min: Some(142),
                genres: vec!["Drama".into()],
                imdb_rating: 9.3,
                imdb_votes: 2_900_000,
            }],
            &state.config().scoring,
        )
        .unwrap();
    assert!(
        omdb_paid
            .enrich_one_cached(&state.db, &state.config().scoring, "tt0111161")
            .await
            .unwrap()
    );
    // Second call hits local SQLite cache and skips HTTP fetch
    assert!(
        !omdb_paid
            .enrich_one_cached(&state.db, &state.config().scoring, "tt0111161")
            .await
            .unwrap()
    );
    // Paid library-only batch on empty pending returns cleanly
    let lib_stats = omdb_paid
        .enrich_batch_scoped(
            &state.db,
            &state.config().scoring,
            true,
            10,
            &state.jobs,
            "job-omdb-paid",
        )
        .await
        .unwrap();
    assert!(!lib_stats.budget_exhausted);

    // TMDB enrich_one on unknown IMDb ID returns Ok(false) cleanly
    let tmdb_ok_cfg = TmdbConfig {
        api_key: SecretString::new("test-tmdb-key"),
        rate_limit_ms: 10,
        paid: true,
    };
    let tmdb_client =
        TmdbClient::with_base_url(Client::new(), &tmdb_ok_cfg, format!("{base}/tmdb"));
    assert!(
        !tmdb_client
            .enrich_one(&state.db, &state.config().scoring, "tt9999991", None)
            .await
            .unwrap()
    );

    // Unconfigured TMDB & OMDb clients return clean ok=false health checks
    let uncfg_tmdb = TmdbClient::with_base_url(
        Client::new(),
        &TmdbConfig::default(),
        format!("{base}/tmdb"),
    );
    assert!(!uncfg_tmdb.is_configured());
    assert!(!uncfg_tmdb.health_check().await.unwrap().ok);
    let uncfg_omdb = OmdbClient::with_base_url(
        Client::new(),
        &OmdbConfig::default(),
        format!("{base}/omdb"),
    );
    assert!(!uncfg_omdb.is_configured());
    assert!(!uncfg_omdb.health_check().await.unwrap().ok);

    // Exercise critic Atom (<entry>) CDATA parser
    let atom_xml = r#"
    <feed>
      <entry>
        <title><![CDATA[The Godfather (1972) — ★★★★½]]></title>
        <link>https://example.com/review/godfather</link>
        <published>2026-01-15T12:00:00Z</published>
      </entry>
    </feed>"#;
    let atom_items = cinegraph::ingest::critics::parse_rss_items(atom_xml);
    assert_eq!(atom_items.len(), 1);
    let (t1, y1, _, s1) = atom_items[0].extract_scored_film().unwrap();
    assert_eq!(t1, "The Godfather");
    assert_eq!(y1, Some(1972));
    assert!((s1 - 90.0).abs() < 1e-6);
}
