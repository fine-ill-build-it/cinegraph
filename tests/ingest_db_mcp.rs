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
                    Some("tt0111161") => Json(json!({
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
                    Some("tt9999998") => Json(json!({
                        "Response": "False",
                        "Error": "Request limit reached!"
                    })),
                    _ => Json(json!({
                        "Response": "False",
                        "Error": "Movie not found!"
                    })),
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
    for (method, params) in [
        ("initialize", json!({})),
        ("tools/list", json!({})),
        (
            "tools/call",
            json!({ "name": "search_movies", "arguments": { "search": "Terminator" } }),
        ),
        (
            "tools/call",
            json!({ "name": "get_movie_detail", "arguments": { "imdb_id": "tt0103064" } }),
        ),
        (
            "tools/call",
            json!({ "name": "get_transfer_guide", "arguments": { "imdb_id": "tt0103064" } }),
        ),
        (
            "tools/call",
            json!({ "name": "audit_library_transfers", "arguments": {} }),
        ),
        (
            "tools/call",
            json!({ "name": "list_canons", "arguments": {} }),
        ),
        (
            "tools/call",
            json!({ "name": "get_canon_gaps", "arguments": { "pack_id": "cannes-palme-dor" } }),
        ),
        (
            "tools/call",
            json!({ "name": "get_library_gaps", "arguments": {} }),
        ),
        (
            "tools/call",
            json!({ "name": "get_matched_critics", "arguments": {} }),
        ),
        (
            "tools/call",
            json!({ "name": "get_following_picks", "arguments": {} }),
        ),
        (
            "tools/call",
            json!({ "name": "get_taste_genome", "arguments": {} }),
        ),
        (
            "tools/call",
            json!({ "name": "pick_tonight", "arguments": { "max_runtime_min": 150 } }),
        ),
        (
            "tools/call",
            json!({ "name": "pull_the_thread", "arguments": { "imdb_id": "tt0103064" } }),
        ),
        (
            "tools/call",
            json!({ "name": "unknown_tool", "arguments": {} }),
        ),
        ("unknown/method", json!({})),
    ] {
        let req: cinegraph::mcp::JsonRpcRequest = serde_json::from_value(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params
        }))
        .unwrap();
        let resp = cinegraph::mcp::handle_rpc(&state, req).await.unwrap();
        let resp_val: Value = serde_json::to_value(resp).unwrap();
        assert_eq!(resp_val["jsonrpc"], "2.0");
    }

    // Test MCP notification (id: None -> returns None) and additional tool argument combinations
    let notif: cinegraph::mcp::JsonRpcRequest = serde_json::from_value(json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized",
        "params": {}
    }))
    .unwrap();
    assert!(cinegraph::mcp::handle_rpc(&state, notif).await.is_none());

    for (name, args) in [
        (
            "pick_tonight",
            json!({ "tone": "comfort", "scope": "all", "max_runtime_min": 140 }),
        ),
        (
            "pick_tonight",
            json!({ "tone": "prestige", "scope": "unwatched" }),
        ),
        ("pick_tonight", json!({ "tone": "wild" })),
        (
            "get_transfer_guide",
            json!({ "video_tier": "4k_botched_stay_1080p" }),
        ),
        ("get_movie_detail", json!({ "imdb_id": "invalid-id" })),
        ("pull_the_thread", json!({ "imdb_id": "tt9999999" })),
        ("get_canon_gaps", json!({ "pack_id": "missing-pack" })),
    ] {
        let req: cinegraph::mcp::JsonRpcRequest = serde_json::from_value(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        }))
        .unwrap();
        let resp = cinegraph::mcp::handle_rpc(&state, req).await.unwrap();
        let val: Value = serde_json::to_value(resp).unwrap();
        assert_eq!(val["jsonrpc"], "2.0");
    }

    // Exercise critic Atom (<entry>) and RSS/Letterboxd (<item>) XML/CDATA/entity parsers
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

    let rss_xml = r#"
    <rss>
      <channel>
        <item>
          <title>Dune: Part Two &amp; Friends</title>
          <letterboxd:filmTitle>Dune: Part Two &amp; Friends</letterboxd:filmTitle>
          <letterboxd:filmYear>2024</letterboxd:filmYear>
          <letterboxd:memberRating>4.5</letterboxd:memberRating>
          <tmdb:movieId>693134</tmdb:movieId>
          <link>https://letterboxd.com/critic/film/dune-part-two/</link>
          <pubDate>Mon, 01 Mar 2026 00:00:00 +0000</pubDate>
        </item>
      </channel>
    </rss>"#;
    let rss_items = cinegraph::ingest::critics::parse_rss_items(rss_xml);
    assert_eq!(rss_items.len(), 1);
    let (t2, y2, _, s2) = rss_items[0].extract_scored_film().unwrap();
    assert_eq!(t2, "Dune: Part Two & Friends");
    assert_eq!(y2, Some(2024));
    assert!((s2 - 90.0).abs() < 1e-6);
}
