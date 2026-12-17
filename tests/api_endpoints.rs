use std::path::PathBuf;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use reqwest::Client;
use serde_json::{Value, json};
use tempfile::tempdir;
use tower::ServiceExt;

use cinegraph::api::AppState;
use cinegraph::build_app;
use cinegraph::config::AppConfig;
use cinegraph::connectors::{ArrLibraryItem, JellyfinMovieState};
use cinegraph::db::Database;
use cinegraph::db::credits::{CreditInput, KeywordInput, PersonInput, TmdbEnrichmentInput};
use cinegraph::db::critics::{CriticInput, CriticReviewInput};
use cinegraph::db::movies::ImdbMovieInput;
use cinegraph::ingest::{JobHub, JobStatus};

async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let req_body = if let Some(val) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(val.to_string())
    } else {
        Body::empty()
    };
    let resp = app
        .clone()
        .oneshot(builder.body(req_body).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    let parsed: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "_raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, parsed)
}

fn review(critic_id: &str, imdb_id: &str, score: f64) -> CriticReviewInput {
    CriticReviewInput {
        critic_id: critic_id.into(),
        imdb_id: imdb_id.into(),
        score_0_100: score,
        original_grade: Some(format!("{score:.0}")),
        review_url: None,
        published_at: None,
    }
}

fn seed_rich_app() -> (Router, AppState, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let db = Database::open(&dir.path().join("cinegraph.db")).unwrap();
    let cfg = AppConfig::default();

    let movies = vec![
        ImdbMovieInput {
            imdb_id: "tt0103064".into(),
            title: "Terminator 2: Judgment Day".into(),
            original_title: None,
            year: Some(1991),
            runtime_min: Some(137),
            genres: vec!["Action".into(), "Sci-Fi".into()],
            imdb_rating: 8.6,
            imdb_votes: 1_200_000,
        },
        ImdbMovieInput {
            imdb_id: "tt0062622".into(),
            title: "2001: A Space Odyssey".into(),
            original_title: None,
            year: Some(1968),
            runtime_min: Some(149),
            genres: vec!["Sci-Fi".into(), "Adventure".into()],
            imdb_rating: 8.3,
            imdb_votes: 740_000,
        },
        ImdbMovieInput {
            imdb_id: "tt0133093".into(),
            title: "The Matrix".into(),
            original_title: None,
            year: Some(1999),
            runtime_min: Some(136),
            genres: vec!["Action".into(), "Sci-Fi".into()],
            imdb_rating: 8.7,
            imdb_votes: 2_100_000,
        },
        ImdbMovieInput {
            imdb_id: "tt0335266".into(),
            title: "Lost in Translation".into(),
            original_title: None,
            year: Some(2003),
            runtime_min: Some(102),
            genres: vec!["Comedy".into(), "Drama".into()],
            imdb_rating: 7.7,
            imdb_votes: 500_000,
        },
        ImdbMovieInput {
            imdb_id: "tt0112471".into(),
            title: "Before Sunrise".into(),
            original_title: None,
            year: Some(1995),
            runtime_min: Some(101),
            genres: vec!["Drama".into(), "Romance".into()],
            imdb_rating: 8.1,
            imdb_votes: 350_000,
        },
        ImdbMovieInput {
            imdb_id: "tt0381681".into(),
            title: "Before Sunset".into(),
            original_title: None,
            year: Some(2004),
            runtime_min: Some(80),
            genres: vec!["Drama".into(), "Romance".into()],
            imdb_rating: 8.1,
            imdb_votes: 295_000,
        },
        ImdbMovieInput {
            imdb_id: "tt0118694".into(),
            title: "In the Mood for Love".into(),
            original_title: Some("Fa yeung nin wah".into()),
            year: Some(2000),
            runtime_min: Some(98),
            genres: vec!["Drama".into(), "Romance".into()],
            imdb_rating: 8.1,
            imdb_votes: 175_000,
        },
    ];
    db.bulk_upsert_imdb_movies(&movies, &cfg.scoring).unwrap();

    let enrichments = vec![
        TmdbEnrichmentInput {
            imdb_id: "tt0335266".into(),
            tmdb_id: 153,
            title: Some("Lost in Translation".into()),
            original_title: None,
            year: Some(2003),
            overview: Some("A faded movie star and a neglected young woman meet in Tokyo.".into()),
            poster_path: Some("/lit.jpg".into()),
            backdrop_path: Some("/lit_bg.jpg".into()),
            tagline: Some("Everyone wants to be found.".into()),
            runtime_min: Some(102),
            original_lang: Some("en".into()),
            countries: vec!["US".into(), "JP".into()],
            genres: vec!["Comedy".into(), "Drama".into()],
            tmdb_rating: Some(7.4),
            tmdb_votes: Some(7200),
            tmdb_collection_id: None,
            tmdb_collection_name: None,
            tmdb_collection_poster: None,
            recommended_tmdb_ids: vec![76, 80, 843],
            credits: vec![
                CreditInput {
                    person: PersonInput {
                        tmdb_person_id: 1769,
                        imdb_nconst: None,
                        name: "Sofia Coppola".into(),
                        profile_path: None,
                    },
                    role: "director".into(),
                    billing_order: 0,
                },
                CreditInput {
                    person: PersonInput {
                        tmdb_person_id: 1532,
                        imdb_nconst: None,
                        name: "Bill Murray".into(),
                        profile_path: None,
                    },
                    role: "cast".into(),
                    billing_order: 0,
                },
            ],
            keywords: vec![
                KeywordInput {
                    keyword_id: 101,
                    keyword_name: "tokyo".into(),
                },
                KeywordInput {
                    keyword_id: 102,
                    keyword_name: "loneliness".into(),
                },
            ],
        },
        TmdbEnrichmentInput {
            imdb_id: "tt0112471".into(),
            tmdb_id: 76,
            title: Some("Before Sunrise".into()),
            original_title: None,
            year: Some(1995),
            overview: Some("Two strangers meet on a train and spend one night in Vienna.".into()),
            poster_path: Some("/bsunrise.jpg".into()),
            backdrop_path: None,
            tagline: None,
            runtime_min: Some(101),
            original_lang: Some("en".into()),
            countries: vec!["US".into(), "AT".into()],
            genres: vec!["Drama".into(), "Romance".into()],
            tmdb_rating: Some(8.0),
            tmdb_votes: Some(4100),
            tmdb_collection_id: Some(123800),
            tmdb_collection_name: Some("Before Collection".into()),
            tmdb_collection_poster: Some("/before.jpg".into()),
            recommended_tmdb_ids: vec![80, 153],
            credits: vec![CreditInput {
                person: PersonInput {
                    tmdb_person_id: 564,
                    imdb_nconst: None,
                    name: "Richard Linklater".into(),
                    profile_path: None,
                },
                role: "director".into(),
                billing_order: 0,
            }],
            keywords: vec![KeywordInput {
                keyword_id: 102,
                keyword_name: "loneliness".into(),
            }],
        },
        TmdbEnrichmentInput {
            imdb_id: "tt0381681".into(),
            tmdb_id: 80,
            title: Some("Before Sunset".into()),
            original_title: None,
            year: Some(2004),
            overview: Some("Nine years later they reunite for an afternoon in Paris.".into()),
            poster_path: Some("/bsunset.jpg".into()),
            backdrop_path: None,
            tagline: None,
            runtime_min: Some(80),
            original_lang: Some("en".into()),
            countries: vec!["US".into()],
            genres: vec!["Drama".into(), "Romance".into()],
            tmdb_rating: Some(7.8),
            tmdb_votes: Some(3400),
            tmdb_collection_id: Some(123800),
            tmdb_collection_name: Some("Before Collection".into()),
            tmdb_collection_poster: Some("/before.jpg".into()),
            recommended_tmdb_ids: vec![76, 153],
            credits: vec![CreditInput {
                person: PersonInput {
                    tmdb_person_id: 564,
                    imdb_nconst: None,
                    name: "Richard Linklater".into(),
                    profile_path: None,
                },
                role: "director".into(),
                billing_order: 0,
            }],
            keywords: vec![KeywordInput {
                keyword_id: 102,
                keyword_name: "loneliness".into(),
            }],
        },
        TmdbEnrichmentInput {
            imdb_id: "tt0118694".into(),
            tmdb_id: 843,
            title: Some("In the Mood for Love".into()),
            original_title: Some("Fa yeung nin wah".into()),
            year: Some(2000),
            overview: Some("Two neighbors form a deep bond in 1962 Hong Kong.".into()),
            poster_path: Some("/itmfl.jpg".into()),
            backdrop_path: None,
            tagline: None,
            runtime_min: Some(98),
            original_lang: Some("cn".into()),
            countries: vec!["HK".into()],
            genres: vec!["Drama".into(), "Romance".into()],
            tmdb_rating: Some(8.1),
            tmdb_votes: Some(2700),
            tmdb_collection_id: None,
            tmdb_collection_name: None,
            tmdb_collection_poster: None,
            recommended_tmdb_ids: vec![153],
            credits: vec![CreditInput {
                person: PersonInput {
                    tmdb_person_id: 12453,
                    imdb_nconst: None,
                    name: "Wong Kar-wai".into(),
                    profile_path: None,
                },
                role: "director".into(),
                billing_order: 0,
            }],
            keywords: vec![KeywordInput {
                keyword_id: 102,
                keyword_name: "loneliness".into(),
            }],
        },
    ];
    for e in &enrichments {
        db.save_tmdb_enrichment(e, &cfg.scoring).unwrap();
    }

    db.sync_arr_library(
        "radarr",
        &[
            ArrLibraryItem {
                imdb_id: Some("tt0103064".into()),
                arr_id: "10".into(),
                monitored: true,
                has_file: true,
                resolution: Some("2160p".into()),
                quality_profile_id: Some("1".into()),
                quality_profile_name: Some("Ultra-HD".into()),
                quality_name: Some("Remux-2160p".into()),
                quality_rank: 100,
                hdr_format: Some("HDR10".into()),
                audio_format: Some("TrueHD".into()),
                audio_languages: vec!["en".into()],
                subtitle_languages: vec!["en".into()],
                size_on_disk_bytes: Some(58_000_000_000),
                ..Default::default()
            },
            ArrLibraryItem {
                imdb_id: Some("tt0062622".into()),
                arr_id: "11".into(),
                monitored: true,
                has_file: true,
                resolution: Some("1080p".into()),
                quality_profile_id: Some("2".into()),
                quality_profile_name: Some("HD-1080p".into()),
                quality_name: Some("Bluray-1080p".into()),
                quality_rank: 60,
                size_on_disk_bytes: Some(14_000_000_000),
                ..Default::default()
            },
            ArrLibraryItem {
                imdb_id: Some("tt0335266".into()),
                arr_id: "12".into(),
                monitored: true,
                has_file: true,
                resolution: Some("1080p".into()),
                quality_profile_id: Some("2".into()),
                quality_profile_name: Some("HD-1080p".into()),
                quality_name: Some("Remux-1080p".into()),
                quality_rank: 65,
                size_on_disk_bytes: Some(24_000_000_000),
                ..Default::default()
            },
            ArrLibraryItem {
                imdb_id: Some("tt0112471".into()),
                arr_id: "13".into(),
                monitored: true,
                has_file: true,
                resolution: Some("720p".into()),
                quality_profile_id: Some("2".into()),
                quality_profile_name: Some("HD-1080p".into()),
                quality_name: Some("Bluray-720p".into()),
                quality_rank: 30,
                size_on_disk_bytes: Some(4_000_000_000),
                ..Default::default()
            },
            ArrLibraryItem {
                imdb_id: Some("tt0118694".into()),
                arr_id: "14".into(),
                monitored: true,
                has_file: true,
                resolution: Some("1080p".into()),
                quality_name: Some("Bluray-1080p".into()),
                quality_rank: 60,
                audio_languages: vec!["en".into()],
                subtitle_languages: vec![],
                size_on_disk_bytes: Some(12_000_000_000),
                ..Default::default()
            },
            ArrLibraryItem {
                imdb_id: Some("tt0133093".into()),
                arr_id: "15".into(),
                monitored: true,
                has_file: false,
                is_available: Some(true),
                release_status: Some("released".into()),
                ..Default::default()
            },
        ],
    )
    .unwrap();

    db.sync_jellyfin_library(&[
        JellyfinMovieState {
            imdb_id: Some("tt0335266".into()),
            tmdb_id: Some(153),
            jellyfin_id: "jf-1".into(),
            watched: true,
            play_count: 2,
            favorite: true,
            tags: vec!["vibes".into()],
        },
        JellyfinMovieState {
            imdb_id: Some("tt0112471".into()),
            tmdb_id: Some(76),
            jellyfin_id: "jf-2".into(),
            watched: true,
            play_count: 1,
            favorite: true,
            tags: vec!["vibes".into()],
        },
        JellyfinMovieState {
            imdb_id: Some("tt0062622".into()),
            tmdb_id: None,
            jellyfin_id: "jf-3".into(),
            watched: false,
            play_count: 0,
            favorite: false,
            tags: vec![],
        },
    ])
    .unwrap();

    let critics = vec![
        CriticInput {
            critic_id: "critic_a".into(),
            name: "Alice Critic".into(),
            publication: Some("Sight & Sound".into()),
            feed_url: None,
        },
        CriticInput {
            critic_id: "critic_b".into(),
            name: "Bob Critic".into(),
            publication: Some("IndieWire".into()),
            feed_url: None,
        },
        CriticInput {
            critic_id: "critic_c".into(),
            name: "Carol Critic".into(),
            publication: Some("Film Comment".into()),
            feed_url: None,
        },
    ];
    let reviews = vec![
        review("critic_a", "tt0335266", 95.0),
        review("critic_b", "tt0335266", 40.0),
        review("critic_c", "tt0335266", 90.0),
        review("critic_a", "tt0112471", 92.0),
        review("critic_b", "tt0112471", 45.0),
        review("critic_c", "tt0112471", 88.0),
        review("critic_a", "tt0381681", 94.0),
        review("critic_b", "tt0381681", 35.0),
        review("critic_c", "tt0381681", 91.0),
        review("critic_a", "tt0103064", 85.0),
        review("critic_b", "tt0103064", 50.0),
        review("critic_c", "tt0103064", 80.0),
    ];
    db.import_critic_corpus(&critics, &reviews).unwrap();

    let state = AppState::new(
        cfg,
        cfg_path,
        db,
        Client::new(),
        Client::new(),
        JobHub::new(),
    );
    let app = build_app(state.clone());
    (app, state, dir)
}

#[tokio::test]
async fn browse_views_thread_people_and_franchises_endpoints_work_end_to_end() {
    let (app, _state, _dir) = seed_rich_app();

    let (st, status_body) = send_json(&app, Method::GET, "/api/v1/status", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(status_body["stats"]["total_movies"], 7);

    let (st, genres) = send_json(&app, Method::GET, "/api/v1/genres", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        genres["genres"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g == "Drama")
    );

    for query in [
        "",
        "?genre=Drama&year_min=1990&year_max=2010&sort_by=year&limit=10",
        "?in_library=true&unwatched=true&sort_by=imdb",
        "?not_in_library=true&min_score=70",
        "?missing_not_downloading=true",
        "?watched=true&search=Translation&serendipity=0.5&balance=0.7",
        "?sort_by=votes&min_votes=100000",
    ] {
        let (st, body) =
            send_json(&app, Method::GET, &format!("/api/v1/movies{query}"), None).await;
        assert_eq!(st, StatusCode::OK, "query {query} failed: {body}");
        assert!(body["items"].is_array());
    }

    let (st, views) = send_json(&app, Method::GET, "/api/v1/views", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        views["built_in"].is_array()
            || views["smart_views"].is_array()
            || views["saved"].is_array()
    );

    let (st, created) = send_json(
        &app,
        Method::POST,
        "/api/v1/views",
        Some(json!({ "name": "90s Gems", "filter": { "genre": "Drama", "year_min": 1990 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let view_id = created["id"].as_i64().unwrap();

    let (st, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/views/{view_id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/views/{view_id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, detail) = send_json(&app, Method::GET, "/api/v1/movies/tt0335266", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail["title"], "Lost in Translation");

    let (st, _) = send_json(&app, Method::GET, "/api/v1/movies/tt9999999", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = send_json(&app, Method::GET, "/api/v1/movies/invalid", None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, thread) = send_json(
        &app,
        Method::GET,
        "/api/v1/thread/tt0335266?limit=10&w_director=1.0&w_dna=1.5&include_two_hop=true",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!thread["recommendations"].as_array().unwrap().is_empty());

    let (st, _) = send_json(
        &app,
        Method::GET,
        "/api/v1/thread/tt0335266?w_director=NaN",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, person) = send_json(&app, Method::GET, "/api/v1/people/564", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(person["name"], "Richard Linklater");
    assert_eq!(person["total_films"], 2);

    let (st, _) = send_json(&app, Method::GET, "/api/v1/people/99999999", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, franchises) =
        send_json(&app, Method::GET, "/api/v1/franchises/incomplete", None).await;
    assert_eq!(st, StatusCode::OK);
    let arr = franchises.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["name"], "Before Collection");
    assert_eq!(arr[0]["owned_count"], 1);
    assert_eq!(arr[0]["missing_count"], 1);
}

#[tokio::test]
async fn genome_tonight_canons_calibrate_following_and_autopull_endpoints_work() {
    let (app, _state, _dir) = seed_rich_app();

    let (st, genome) = send_json(&app, Method::GET, "/api/v1/genome", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(genome["top_features"].is_array());

    let (st, _) = send_json(
        &app,
        Method::PUT,
        "/api/v1/genome/overrides",
        Some(json!({
            "feature_key": "director:564",
            "feature_type": "director",
            "label": "Richard Linklater",
            "multiplier": 1.8,
            "muted": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = send_json(
        &app,
        Method::PUT,
        "/api/v1/genome/overrides",
        Some(json!({
            "feature_key": "",
            "feature_type": "director",
            "label": "Bad",
            "multiplier": 1.0,
            "muted": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &app,
        Method::DELETE,
        "/api/v1/genome/overrides/director:564",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = send_json(
        &app,
        Method::DELETE,
        "/api/v1/genome/overrides/director:564",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, tonight) = send_json(
        &app,
        Method::GET,
        "/api/v1/tonight?max_runtime_min=160&unwatched_only=true&offset=0",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(tonight["picks"].is_array());

    let (st, canons) = send_json(&app, Method::GET, "/api/v1/canons", None).await;
    assert_eq!(st, StatusCode::OK);
    let first_pack_id = canons.as_array().unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, pack) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/canons/{first_pack_id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pack["summary"]["id"], first_pack_id);

    let (st, _) = send_json(&app, Method::GET, "/api/v1/canons/nonexistent_pack", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, next) = send_json(
        &app,
        Method::GET,
        "/api/v1/calibrate/next?pool=all&min_critics=2",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(next["pick"].is_object());

    for (id, score) in [
        ("tt0335266", 92.0),
        ("tt0112471", 90.0),
        ("tt0103064", 82.0),
    ] {
        let (st, _) = send_json(
            &app,
            Method::POST,
            "/api/v1/calibrate/rate",
            Some(json!({ "imdb_id": id, "score_0_100": score, "pool": "all" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/calibrate/rate",
        Some(json!({ "imdb_id": "tt0381681", "score_0_100": 150.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/calibrate/skip",
        Some(json!({ "imdb_id": "tt0381681", "pool": "all" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, matched) = send_json(&app, Method::GET, "/api/v1/calibrate/critics", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(matched["critics"].as_array().unwrap().len() >= 2);

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/calibrate/critics/critic_b/mute",
        Some(json!({ "muted": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, outliers) = send_json(
        &app,
        Method::GET,
        "/api/v1/calibrate/outliers?min_critics=2&limit=10",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!outliers["items"].as_array().unwrap().is_empty());

    let (st, following) = send_json(
        &app,
        Method::GET,
        "/api/v1/following?min_critic_score=70&unwatched=true&limit=10",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(following["items"].is_array());

    let (st, jf_imp) = send_json(
        &app,
        Method::POST,
        "/api/v1/calibrate/import-jellyfin",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(jf_imp["imported"].as_u64().is_some());

    let (st, registry) = send_json(&app, Method::GET, "/api/v1/critics/registry", None).await;
    assert_eq!(st, StatusCode::OK);
    let first_cid = registry["builtin"].as_array().unwrap()[0]["critic_id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/critics/registry/toggle",
        Some(json!({ "critic_id": first_cid, "enabled": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, imp_res) = send_json(
        &app,
        Method::POST,
        "/api/v1/critics/import",
        Some(json!({
            "content": r#"{"critics":[{"critic_id":"ext_1","name":"External Critic"}],"reviews":[{"critic_id":"ext_1","imdb_id":"tt0133093","score_0_100":95}]}"#
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(imp_res["reviews_upserted"], 1);

    let (st, rule_res) = send_json(
        &app,
        Method::POST,
        "/api/v1/autopull/rules",
        Some(json!({
            "name": "High Confidence Picks",
            "enabled": true,
            "rule": { "min_predicted_score": 80.0, "min_endorsing_critics": 1, "min_critic_score": 80.0 }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let rule_id = rule_res["id"].as_i64().unwrap();

    let (st, rules) = send_json(&app, Method::GET, "/api/v1/autopull/rules", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rules.as_array().unwrap().len(), 1);

    let (st, run_res) = send_json(
        &app,
        Method::POST,
        "/api/v1/autopull/run",
        Some(json!({ "dry_run": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(run_res["dry_run"], true);

    let (st, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/autopull/rules/{rule_id}"),
        None,
    )
    .await;
    assert!(st == StatusCode::OK || st == StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn library_browse_transfers_export_sse_and_middleware_endpoints_work() {
    let (app, state, _dir) = seed_rich_app();

    for query in [
        "",
        "?status=on_disk&sort=quality&dir=desc",
        "?status=truly_missing&sort=title&dir=asc",
        "?watch=watched&tag=vibes",
        "?resolution=2160p&source=remux&hdr=hdr10&min_size_gb=10",
        "?audit_flag=botched_4k",
        "?audit_flag=below_hd",
        "?audit_flag=original_audio_missing&missing_subtitles=true",
        "?genre=Action&exclude_genre=true&year_min=1990&year_max=2010&score_min=70&letter=L",
        "?sort=size&dir=desc&limit=20&offset=0",
    ] {
        let (st, body) = send_json(
            &app,
            Method::GET,
            &format!("/api/v1/library/browse{query}"),
            None,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::OK,
            "library browse query {query} failed: {body}"
        );
        assert!(body["items"].is_array());
        assert!(body["letter_counts"].is_object());
    }

    let (st, transfers) = send_json(
        &app,
        Method::GET,
        "/api/v1/transfers?in_library=true&search=Terminator",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!transfers.as_array().unwrap().is_empty());

    let (st, single) = send_json(&app, Method::GET, "/api/v1/transfers/tt0103064", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(single["video_tier"], "4k_botched_stay_1080p");

    let (st, _) = send_json(&app, Method::GET, "/api/v1/transfers/tt9999999", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, audit) = send_json(&app, Method::GET, "/api/v1/transfers/audit", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(audit["botched_4k_count"].as_u64().unwrap() >= 1);
    assert!(audit["below_hd_count"].as_u64().unwrap() >= 1);

    let (st, events) = send_json(&app, Method::GET, "/api/v1/library/events?limit=10", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(events.is_array());

    let (st, backup) = send_json(&app, Method::GET, "/api/v1/export/backup.json", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(backup["schema_version"], 1);

    let csv_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/export/letterboxd.csv")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(csv_resp.status(), StatusCode::OK);
    let csv_bytes = to_bytes(csv_resp.into_body(), 1024 * 1024).await.unwrap();
    let csv_text = String::from_utf8(csv_bytes.to_vec()).unwrap();
    assert!(csv_text.starts_with("imdbID,Title,Year,Rating,WatchedDate\n"));

    state.jobs.progress(
        "job-test",
        "test",
        JobStatus::Completed,
        "done",
        "Test event",
        1,
        Some(1),
    );
    let sse_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/jobs/stream")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let ct = sse_resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ct.contains("text/event-stream"), "got content-type: {ct}");

    let bad_method = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/library")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_method.status(), StatusCode::METHOD_NOT_ALLOWED);

    let bad_origin = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/setup/complete")
                .header(header::ORIGIN, "https://attacker.example")
                .header(header::HOST, "127.0.0.1:7424")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

    let (st, cfg_res) = send_json(
        &app,
        Method::POST,
        "/api/v1/setup/config",
        Some(json!({
            "omdb_api_key": "SECRET_OMDB",
            "omdb_paid": true,
            "tmdb_paid": true,
            "jellyfin": { "enabled": true, "url": "http://jf.local:8096", "api_key": "SECRET_JF", "user_id": "abc123" },
            "plex": { "enabled": true, "url": "http://plex.local:32400", "token": "SECRET_PLEX" },
            "emby": { "enabled": true, "url": "http://emby.local:8096", "api_key": "SECRET_EMBY", "user_id": "usr456" },
            "scryer": { "enabled": true, "url": "http://scryer.local:8080/graphql", "api_key": "SECRET_SCRYER" },
            "transfer_profiles": { "four_k_botched_stay_1080p": "2", "four_k_reference": "1" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "setup config failed: {cfg_res}");
    let dumped = cfg_res.to_string();
    assert!(!dumped.contains("SECRET_OMDB"));
    assert!(!dumped.contains("SECRET_JF"));
    assert!(!dumped.contains("SECRET_PLEX"));
    assert!(!dumped.contains("SECRET_EMBY"));
    assert!(!dumped.contains("SECRET_SCRYER"));

    let (st, mcp_res) = send_json(
        &app,
        Method::POST,
        "/mcp",
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(mcp_res["result"]["tools"].as_array().unwrap().len() >= 10);

    // Additional library_browse sort & filter paths + transfer browse filters + validation errors
    for query in [
        "?status=downloading&sort=imdb&dir=desc",
        "?status=unmonitored&sort=year&dir=asc",
        "?status=below_4k&sort=runtime&dir=desc",
        "?status=upcoming&sort=added&dir=desc",
        "?watch=unwatched&sort=composite&dir=desc",
        "?watch=favorites&source=bluray&atmos=true",
        "?audit_flag=no_official_4k",
        "?audit_flag=wrong_profile",
        "?audit_flag=edition_mismatch",
        "?audit_flag=upgrade_worthy",
        "?audit_flag=audio_or_hdr_note",
        "?resolution=1080p&source=webdl&hdr=dv",
        "?resolution=720p&source=webrip",
        "?search=Matrix&letter=M",
    ] {
        let (st, _) = send_json(
            &app,
            Method::GET,
            &format!("/api/v1/library/browse{query}"),
            None,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::OK,
            "library browse extra query failed: {query}"
        );
    }

    for tq in [
        "?video_tier=4k_reference",
        "?video_tier=no_official_4k_stay_1080p",
        "?hdr_verdict=dv_reference",
        "?audio_verdict=atmos_reference",
        "?aspect_ratio_verdict=imax_switching",
        "?three_d_verdict=native_3d_reference",
        "?has_edition_trap=true",
    ] {
        let (st, body) =
            send_json(&app, Method::GET, &format!("/api/v1/transfers{tq}"), None).await;
        assert_eq!(st, StatusCode::OK, "transfer filter failed: {tq}: {body}");
        assert!(body.is_array());
    }

    // Transfer sync rejects private/loopback SSRF URL and supports local reload
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/transfers/sync",
        Some(json!({ "remote_url": "http://127.0.0.1:9999/transfers.json" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/transfers/sync",
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Calibration pool tabs + invalid critic import + SSRF rss_url + invalid Letterboxd username
    for pool in ["watched", "library", "all"] {
        let (st, _) = send_json(
            &app,
            Method::GET,
            &format!("/api/v1/calibrate/next?pool={pool}&min_critics=2"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/critics/import",
        Some(json!({ "rss_url": "http://127.0.0.1:8080/feed.xml", "critic_id": "bad", "critic_name": "Bad" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/critics/import",
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/calibrate/import-letterboxd",
        Some(json!({ "username": "../../evil" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Setup validation error paths: bad URL scheme, bad Jellyfin/Plex/Emby URL swaps
    for bad_cfg in [
        json!({ "jellyfin": { "enabled": true, "url": "http://attacker.example:8096" } }),
        json!({ "plex": { "enabled": true, "url": "http://attacker.example:32400" } }),
        json!({ "emby": { "enabled": true, "url": "http://attacker.example:8096" } }),
        json!({ "scryer": { "enabled": true, "url": "http://attacker.example:8080" } }),
        json!({ "radarr": { "enabled": true, "url": "ftp://bad-scheme.local" } }),
    ] {
        let (st, _) = send_json(&app, Method::POST, "/api/v1/setup/config", Some(bad_cfg)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Unconfigured Jellyfin collections paths return clean non-error / validation responses
    let uncfg_dir = tempdir().unwrap();
    let uncfg_db = Database::open(&uncfg_dir.path().join("u.db")).unwrap();
    let uncfg_app = build_app(AppState::new(
        AppConfig::default(),
        uncfg_dir.path().join("config.toml"),
        uncfg_db,
        Client::new(),
        Client::new(),
        JobHub::new(),
    ));
    let (st, remote_uncfg) = send_json(
        &uncfg_app,
        Method::GET,
        "/api/v1/collections/jellyfin/remote",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(remote_uncfg["jellyfin_configured"], false);

    let (st, _) = send_json(
        &uncfg_app,
        Method::POST,
        "/api/v1/collections/jellyfin/add-items",
        Some(json!({ "collection_name": "", "imdb_ids": ["tt0103064"] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &uncfg_app,
        Method::DELETE,
        "/api/v1/collections/jellyfin/99999",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    assert!(state.config().omdb.paid);
    assert_eq!(
        cinegraph::api::transfers::local_override_path(&PathBuf::from("/app/config/config.toml")),
        PathBuf::from("/app/config/transfers.local.json")
    );
}
