// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use reqwest::Client;
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tower::ServiceExt;

use cinegraph::api::AppState;
use cinegraph::build_app;
use cinegraph::config::{
    AppConfig, EmbyConfig, JellyfinConfig, PlexConfig, RadarrConfig, ScryerConfig, SecretString,
};
use cinegraph::connectors::{AddMovieRequest, ArrClient};
use cinegraph::db::Database;
use cinegraph::db::movies::ImdbMovieInput;
use cinegraph::ingest::JobHub;

#[derive(Clone, Default)]
struct MockState {
    commands_received: Arc<Mutex<Vec<Value>>>,
    deleted_movie_files: Arc<Mutex<Vec<i64>>>,
    grabbed_releases: Arc<Mutex<Vec<Value>>>,
    collection_items: Arc<Mutex<HashMap<String, Vec<String>>>>,
}

async fn start_mock_connectors() -> (String, MockState) {
    let ms = MockState::default();
    ms.collection_items
        .lock()
        .unwrap()
        .insert("col-remote-1".into(), vec!["jf-1".into()]);

    let mock_router = Router::new()
        // --- Radarr v3 ---
        .route(
            "/radarr/api/v3/system/status",
            get(|| async { Json(json!({ "version": "5.14.0" })) }),
        )
        .route(
            "/radarr/api/v3/qualityprofile",
            get(|| async {
                Json(json!([
                    {
                        "id": 1,
                        "name": "Ultra-HD",
                        "cutoff": 31,
                        "upgradeAllowed": true,
                        "items": [
                            { "allowed": true, "quality": { "id": 31, "name": "Remux-2160p", "resolution": 2160 } },
                            { "allowed": true, "quality": { "id": 19, "name": "Bluray-2160p", "resolution": 2160 } }
                        ]
                    },
                    {
                        "id": 2,
                        "name": "HD-1080p",
                        "cutoff": 30,
                        "upgradeAllowed": true,
                        "items": [
                            { "allowed": true, "quality": { "id": 30, "name": "Remux-1080p", "resolution": 1080 } },
                            { "allowed": true, "quality": { "id": 7, "name": "Bluray-1080p", "resolution": 1080 } }
                        ]
                    }
                ]))
            }),
        )
        .route(
            "/radarr/api/v3/rootfolder",
            get(|| async { Json(json!([{ "id": 1, "path": "/movies", "freeSpace": 1000000000 }])) }),
        )
        .route(
            "/radarr/api/v3/movie",
            get(|| async {
                Json(json!([
                    {
                        "id": 101,
                        "title": "Terminator 2: Judgment Day",
                        "year": 1991,
                        "imdbId": "tt0103064",
                        "tmdbId": 280,
                        "monitored": true,
                        "hasFile": true,
                        "isAvailable": true,
                        "status": "released",
                        "qualityProfileId": 1,
                        "added": "2025-01-10T10:00:00Z",
                        "movieFile": {
                            "id": 501,
                            "relativePath": "Terminator 2 (1991) [Remux-2160p].mkv",
                            "size": 58000000000i64,
                            "dateAdded": "2025-01-10T12:00:00Z",
                            "edition": "",
                            "quality": { "quality": { "name": "Remux-2160p", "resolution": 2160 } },
                            "mediaInfo": {
                                "videoDynamicRangeType": "HDR10",
                                "audioCodec": "TrueHD",
                                "audioLanguages": "eng",
                                "subtitles": "eng",
                                "runTime": "2:17:00"
                            }
                        }
                    },
                    {
                        "id": 102,
                        "title": "The Matrix",
                        "year": 1999,
                        "imdbId": "tt0133093",
                        "tmdbId": 603,
                        "monitored": true,
                        "hasFile": false,
                        "isAvailable": true,
                        "status": "released",
                        "digitalRelease": "2000-01-01T00:00:00Z",
                        "qualityProfileId": 1
                    }
                ]))
            })
            .post(|Json(body): Json<Value>| async move {
                Json(json!({
                    "id": 200,
                    "title": body["title"].as_str().unwrap_or("Added Film"),
                    "monitored": body["monitored"].as_bool().unwrap_or(true),
                    "qualityProfileId": body["qualityProfileId"].as_i64().unwrap_or(1)
                }))
            }),
        )
        .route(
            "/radarr/api/v3/movie/lookup/imdb",
            get(|| async {
                Json(json!({
                    "title": "2001: A Space Odyssey",
                    "year": 1968,
                    "tmdbId": 62,
                    "imdbId": "tt0062622",
                    "titleSlug": "2001-a-space-odyssey-62"
                }))
            }),
        )
        .route(
            "/radarr/api/v3/movie/{id}",
            get(|Path(id): Path<i64>| async move {
                Json(json!({
                    "id": id,
                    "title": "Terminator 2: Judgment Day",
                    "year": 1991,
                    "imdbId": "tt0103064",
                    "tmdbId": 280,
                    "monitored": true,
                    "hasFile": true,
                    "isAvailable": true,
                    "status": "released",
                    "qualityProfileId": 1,
                    "path": "/movies/Terminator 2 (1991)",
                    "movieFile": {
                        "id": 501,
                        "relativePath": "Terminator 2 (1991) [Remux-2160p].mkv",
                        "size": 58000000000i64,
                        "quality": { "quality": { "name": "Remux-2160p", "resolution": 2160 } }
                    }
                }))
            })
            .put(|Json(body): Json<Value>| async move { Json(body) }),
        )
        .route(
            "/radarr/api/v3/moviefile/{id}",
            delete(|State(st): State<MockState>, Path(id): Path<i64>| async move {
                st.deleted_movie_files.lock().unwrap().push(id);
                StatusCode::OK
            }),
        )
        .route(
            "/radarr/api/v3/queue",
            get(|| async { Json(json!({ "page": 1, "pageSize": 100, "totalRecords": 0, "records": [] })) }),
        )
        .route(
            "/radarr/api/v3/command",
            post(|State(st): State<MockState>, Json(body): Json<Value>| async move {
                st.commands_received.lock().unwrap().push(body);
                Json(json!({ "id": 999, "status": "queued" }))
            }),
        )
        .route(
            "/radarr/api/v3/release",
            get(|| async {
                Json(json!([
                    {
                        "guid": "guid-se-1080p",
                        "indexerId": 7,
                        "indexer": "MockIndexer",
                        "title": "Terminator.2.1991.Theatrical.1080p.BluRay.REMUX",
                        "quality": { "quality": { "name": "Remux-1080p", "resolution": 1080 } },
                        "size": 31000000000i64,
                        "protocol": "usenet",
                        "seeders": 42,
                        "leechers": 1,
                        "age": 120,
                        "customFormatScore": 500,
                        "rejected": false,
                        "rejections": []
                    },
                    {
                        "guid": "guid-uhd-bad",
                        "indexerId": 7,
                        "indexer": "MockIndexer",
                        "title": "Terminator.2.1991.2160p.UHD.BluRay",
                        "quality": { "quality": { "name": "Bluray-2160p", "resolution": 2160 } },
                        "size": 55000000000i64,
                        "protocol": "usenet",
                        "customFormatScore": 0,
                        "rejected": false,
                        "rejections": []
                    }
                ]))
            })
            .post(|State(st): State<MockState>, Json(body): Json<Value>| async move {
                st.grabbed_releases.lock().unwrap().push(body);
                Json(json!({ "ok": true }))
            }),
        )
        // --- Scryer GraphQL ---
        .route(
            "/scryer/graphql",
            post(|Json(body): Json<Value>| async move {
                let q = body["query"].as_str().unwrap_or("");
                if q.contains("__typename") {
                    Json(json!({ "data": { "__typename": "Query" } }))
                } else if q.contains("CineGraphMoviesLibrary") {
                    Json(json!({
                        "data": {
                            "movies": [
                                { "id": "sc-1", "imdbId": "tt0062622", "tmdbId": 62, "monitored": true, "hasFile": true, "resolution": "2160p" }
                            ],
                            "downloadQueue": []
                        }
                    }))
                } else if q.contains("addMovie") {
                    Json(json!({
                        "data": { "addMovie": { "id": "sc-99", "title": "Added via Scryer", "monitored": true } }
                    }))
                } else {
                    Json(json!({ "data": {} }))
                }
            }),
        )
        // --- Jellyfin REST ---
        .route(
            "/jellyfin/System/Info/Public",
            get(|| async { Json(json!({ "ServerName": "MockJellyfin", "Version": "10.10.3" })) }),
        )
        .route(
            "/jellyfin/Users",
            get(|| async { Json(json!([{ "Id": "user-1", "Name": "Milan" }])) }),
        )
        .route(
            "/jellyfin/Users/{uid}/Items",
            get(
                |State(st): State<MockState>, Query(q): Query<HashMap<String, String>>| async move {
                    if q.get("IncludeItemTypes").map(String::as_str) == Some("BoxSet") {
                        return Json(json!({
                            "Items": [{ "Id": "col-remote-1", "Name": "Remote Classics", "ChildCount": 1 }]
                        }));
                    }
                    if let Some(pid) = q.get("ParentId") {
                        let ids = st
                            .collection_items
                            .lock()
                            .unwrap()
                            .get(pid)
                            .cloned()
                            .unwrap_or_default();
                        let items: Vec<Value> = ids
                            .into_iter()
                            .map(|id| {
                                json!({
                                    "Id": id,
                                    "Name": "Terminator 2",
                                    "ProviderIds": { "Imdb": "tt0103064", "Tmdb": "280" }
                                })
                            })
                            .collect();
                        return Json(json!({ "Items": items }));
                    }
                    Json(json!({
                        "Items": [
                            {
                                "Id": "jf-1",
                                "Name": "Terminator 2: Judgment Day",
                                "ProviderIds": { "Imdb": "tt0103064", "Tmdb": "280" },
                                "Tags": ["vibes", "90s"],
                                "UserData": { "Played": true, "PlayCount": 3, "IsFavorite": true }
                            }
                        ]
                    }))
                },
            ),
        )
        .route(
            "/jellyfin/Collections",
            post(|State(st): State<MockState>, Query(q): Query<HashMap<String, String>>| async move {
                let id = "col-created-1".to_string();
                let ids: Vec<String> = q
                    .get("Ids")
                    .map(|s| s.split(',').filter(|x| !x.is_empty()).map(String::from).collect())
                    .unwrap_or_default();
                st.collection_items.lock().unwrap().insert(id.clone(), ids);
                Json(json!({ "Id": id }))
            }),
        )
        .route(
            "/jellyfin/Collections/{cid}/Items",
            post(
                |State(st): State<MockState>,
                 Path(cid): Path<String>,
                 Query(q): Query<HashMap<String, String>>| async move {
                    if let Some(ids) = q.get("ids") {
                        let entry = st
                            .collection_items
                            .lock()
                            .unwrap()
                            .entry(cid.clone())
                            .or_default()
                            .clone();
                        let mut next = entry;
                        for id in ids.split(',').filter(|x| !x.is_empty()) {
                            if !next.iter().any(|e| e == id) {
                                next.push(id.to_string());
                            }
                        }
                        st.collection_items.lock().unwrap().insert(cid, next);
                    }
                    StatusCode::NO_CONTENT
                },
            )
            .delete(
                |State(st): State<MockState>,
                 Path(cid): Path<String>,
                 Query(q): Query<HashMap<String, String>>| async move {
                    if let Some(ids) = q.get("ids") {
                        let rem: Vec<&str> = ids.split(',').collect();
                        if let Some(list) = st.collection_items.lock().unwrap().get_mut(&cid) {
                            list.retain(|x| !rem.contains(&x.as_str()));
                        }
                    }
                    StatusCode::NO_CONTENT
                },
            ),
        )
        // --- Plex ---
        .route(
            "/plex/",
            get(|| async {
                Json(json!({
                    "MediaContainer": {
                        "friendlyName": "MockPlex",
                        "version": "1.41.0",
                        "machineIdentifier": "plex-machine-1"
                    }
                }))
            }),
        )
        .route(
            "/plex/library/sections",
            get(|| async {
                Json(json!({
                    "MediaContainer": {
                        "Directory": [{ "key": "1", "type": "movie", "title": "Movies" }]
                    }
                }))
            }),
        )
        .route(
            "/plex/library/sections/1/all",
            get(|| async {
                Json(json!({
                    "MediaContainer": {
                        "Metadata": [
                            {
                                "ratingKey": "555",
                                "title": "2001: A Space Odyssey",
                                "viewCount": 1,
                                "userRating": 9.0,
                                "Guid": [{ "id": "imdb://tt0062622" }, { "id": "tmdb://62" }],
                                "Label": [{ "tag": "masterpiece" }]
                            }
                        ]
                    }
                }))
            }),
        )
        // --- Emby ---
        .route(
            "/emby/System/Info/Public",
            get(|| async { Json(json!({ "ServerName": "MockEmby", "Version": "4.8.10" })) }),
        )
        .route(
            "/emby/Users",
            get(|| async { Json(json!([{ "Id": "emby-u1", "Name": "Milan" }])) }),
        )
        .route(
            "/emby/Users/{uid}/Items",
            get(|| async {
                Json(json!({
                    "Items": [
                        {
                            "Id": "emby-1",
                            "Name": "The Matrix",
                            "ProviderIds": { "Imdb": "tt0133093", "Tmdb": "603" },
                            "Tags": ["cyberpunk"],
                            "UserData": { "Played": true, "PlayCount": 1, "IsFavorite": false }
                        }
                    ]
                }))
            }),
        )
        .route(
            "/imdb/title.ratings.tsv.gz",
            get(|| async {
                use flate2::{Compression, write::GzEncoder};
                use std::io::Write;
                let mut enc = GzEncoder::new(Vec::new(), Compression::default());
                enc.write_all(b"tconst\taverageRating\tnumVotes\ntt0103064\t8.6\t1200000\n")
                    .unwrap();
                (StatusCode::OK, enc.finish().unwrap())
            }),
        )
        .route(
            "/imdb/title.basics.tsv.gz",
            get(|| async {
                use flate2::{Compression, write::GzEncoder};
                use std::io::Write;
                let mut enc = GzEncoder::new(Vec::new(), Compression::default());
                enc.write_all(
                    b"tconst\ttitleType\tprimaryTitle\toriginalTitle\tisAdult\tstartYear\tendYear\truntimeMinutes\tgenres\n\
                      tt0103064\tmovie\tTerminator 2: Judgment Day\tTerminator 2: Judgment Day\t0\t1991\t\\N\t137\tAction,Sci-Fi\n",
                )
                .unwrap();
                (StatusCode::OK, enc.finish().unwrap())
            }),
        )
        .fallback(|| async { (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "mock upstream error" }))) })
        .with_state(ms.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });
    (format!("http://{addr}"), ms)
}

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

async fn wait_for_job(
    rx: &mut tokio::sync::broadcast::Receiver<cinegraph::ingest::JobEvent>,
    job_id: &str,
) -> cinegraph::ingest::JobStatus {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Ok(ev)
                    if ev.job_id == job_id
                        && matches!(
                            ev.status,
                            cinegraph::ingest::JobStatus::Completed
                                | cinegraph::ingest::JobStatus::Failed
                        ) =>
                {
                    return ev.status;
                }
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => panic!("job broadcast closed while waiting for {job_id}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for job {job_id}"))
}

#[tokio::test]
async fn connectors_sync_actions_transfers_and_jellyfin_collections_end_to_end() {
    let (base, mock_state) = start_mock_connectors().await;
    let dir = tempdir().unwrap();
    let db = Database::open(&dir.path().join("cinegraph.db")).unwrap();

    let mut cfg = AppConfig {
        radarr: RadarrConfig {
            enabled: true,
            url: format!("{base}/radarr"),
            api_key: SecretString::new("test-radarr-key"),
            quality_profile_id: 1,
            root_folder_path: "/movies".into(),
        },
        scryer: ScryerConfig {
            enabled: true,
            url: format!("{base}/scryer/graphql"),
            api_key: SecretString::new("test-scryer-key"),
            quality_profile_id: "4k".into(),
            root_folder_path: "/movies".into(),
        },
        jellyfin: JellyfinConfig {
            enabled: true,
            url: format!("{base}/jellyfin"),
            public_url: format!("{base}/jellyfin"),
            api_key: SecretString::new("test-jf-key"),
            user_id: "user-1".into(),
        },
        plex: PlexConfig {
            enabled: true,
            url: format!("{base}/plex"),
            public_url: String::new(),
            token: SecretString::new("test-plex-token"),
            section_ids: Vec::new(),
        },
        emby: EmbyConfig {
            enabled: true,
            url: format!("{base}/emby"),
            public_url: String::new(),
            api_key: SecretString::new("test-emby-key"),
            user_id: "emby-u1".into(),
        },
        ..Default::default()
    };
    cfg.transfers.profile_mappings.botched_4k_profile_id = Some("2".into());
    cfg.transfers.profile_mappings.reference_4k_profile_id = Some("1".into());

    db.bulk_upsert_imdb_movies(
        &[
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
                genres: vec!["Sci-Fi".into()],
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
                imdb_id: "tt0112471".into(),
                title: "Before Sunrise".into(),
                original_title: None,
                year: Some(1995),
                runtime_min: Some(101),
                genres: vec!["Drama".into(), "Romance".into()],
                imdb_rating: 8.1,
                imdb_votes: 350_000,
            },
        ],
        &cfg.scoring,
    )
    .unwrap();

    let state = AppState::new(
        cfg.clone(),
        dir.path().join("config.toml"),
        db,
        Client::new(),
        Client::new(),
        JobHub::new(),
    );
    let app = build_app(state.clone());

    // 1. Test all connectors (/api/v1/connectors/test & /api/v1/connectors/radarr/options)
    let (st, healths) = send_json(&app, Method::POST, "/api/v1/connectors/test", None).await;
    assert_eq!(st, StatusCode::OK, "connector test failed: {healths}");
    let results = healths.as_array().unwrap();
    assert!(
        results
            .iter()
            .any(|r| r["source"] == "radarr" && r["ok"] == true)
    );
    assert!(
        results
            .iter()
            .any(|r| r["source"] == "scryer" && r["ok"] == true)
    );
    assert!(
        results
            .iter()
            .any(|r| r["source"] == "jellyfin" && r["ok"] == true)
    );
    assert!(
        results
            .iter()
            .any(|r| r["source"] == "plex" && r["ok"] == true)
    );
    assert!(
        results
            .iter()
            .any(|r| r["source"] == "emby" && r["ok"] == true)
    );

    let (st, opts) = send_json(&app, Method::GET, "/api/v1/connectors/radarr/options", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(opts["quality_profiles"].as_array().unwrap().len(), 2);

    // 2. Run library sync across Radarr + Jellyfin + Plex + Emby + Scryer directly
    let job_id = state.jobs.new_job_id();
    cinegraph::api::actions::run_library_sync(&state, "all", &job_id)
        .await
        .unwrap();

    // 3. Test Scryer add_movie directly
    let scryer = cinegraph::connectors::scryer::ScryerClient::new(Client::new(), &cfg.scryer);
    let sc_added = scryer
        .add_movie(&AddMovieRequest {
            imdb_id: "tt0062622".into(),
            tmdb_id: Some(62),
            title: "2001: A Space Odyssey".into(),
            year: Some(1968),
            search_now: true,
            quality_profile_override: None,
        })
        .await
        .unwrap();
    assert_eq!(sc_added.arr_id, "sc-99");

    // 4. 1-Click Grab & Safe Batch Grab (dry-run preview + live confirm)
    let (st, grab) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/grab",
        Some(json!({
            "imdb_id": "tt0062622",
            "title": "2001: A Space Odyssey",
            "year": 1968,
            "target": "radarr",
            "search_now": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "grab failed: {grab}");
    assert_eq!(grab["quality_profile_id"], "1");

    let (st, batch_preview) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/grab-batch",
        Some(json!({
            "items": [{ "imdb_id": "tt0112471", "title": "Before Sunrise", "year": 1995 }],
            "target": "radarr",
            "confirm": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "batch preview failed: {batch_preview}");
    assert_eq!(batch_preview["dry_run"], true);

    let (st, batch_live) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/grab-batch",
        Some(json!({
            "items": [{ "imdb_id": "tt0112471", "title": "Before Sunrise", "year": 1995 }],
            "target": "radarr",
            "confirm": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "batch live failed: {batch_live}");
    assert_eq!(batch_live["dry_run"], false);

    // 5. Apply Quality Profile (dry-run + confirmed with delete_existing_file & trigger_search)
    let (st, prof_dry) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/apply-profile",
        Some(json!({
            "items": [{ "imdb_id": "tt0103064", "arr_id": "101", "profile_id": "2", "profile_name": "HD-1080p", "target": "radarr" }],
            "confirm": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prof_dry["dry_run"], true);

    let (st, prof_live) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/apply-profile",
        Some(json!({
            "items": [{
                "imdb_id": "tt0103064",
                "arr_id": "101",
                "profile_id": "2",
                "profile_name": "HD-1080p",
                "target": "radarr",
                "delete_existing_file": true
            }],
            "confirm": true,
            "trigger_search": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "apply-profile live failed: {prof_live}");
    assert_eq!(prof_live["updated"], 1);
    assert_eq!(prof_live["files_deleted"], 1);
    assert_eq!(prof_live["search_triggered"], true);
    assert!(
        mock_state
            .deleted_movie_files
            .lock()
            .unwrap()
            .contains(&501)
    );

    // 6. Set Monitored (dry-run + confirmed), Search Missing, Rescan Movies, Interactive Releases & Grab Release
    let (st, mon_dry) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/set-monitored",
        Some(json!({
            "items": [{ "imdb_id": "tt0103064", "arr_id": "101", "target": "radarr" }],
            "monitored": false,
            "confirm": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mon_dry["dry_run"], true);

    let (st, mon_live) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/set-monitored",
        Some(json!({
            "items": [{ "imdb_id": "tt0103064", "arr_id": "101", "target": "radarr" }],
            "monitored": false,
            "confirm": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mon_live["updated"], 1);

    let (st, search_res) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/search-missing",
        Some(json!({ "items": [{ "imdb_id": "tt0133093", "arr_id": "102", "target": "radarr" }] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(search_res["triggered"], 1);

    let (st, rescan_res) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/rescan-movies",
        Some(json!({ "items": [{ "imdb_id": "tt0103064", "arr_id": "101", "target": "radarr" }] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "rescan failed: {rescan_res}");

    let (st, rels) = send_json(
        &app,
        Method::GET,
        "/api/v1/actions/releases?arr_id=101&imdb_id=tt0103064&target=radarr",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "releases failed: {rels}");
    assert_eq!(rels["total"], 2);
    assert_eq!(rels["releases"][0]["guid"], "guid-se-1080p");
    assert_eq!(rels["releases"][0]["edition_match"], "recommended");

    let (st, grab_rel) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/grab-release",
        Some(json!({ "guid": "guid-se-1080p", "indexer_id": 7, "target": "radarr" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(grab_rel["grabbed"], true);
    assert_eq!(mock_state.grabbed_releases.lock().unwrap().len(), 1);

    // 7. Jellyfin Smart Collections: remote list, import, upsert, sync-single, sync-all, add-items (dry + confirm), delete
    let (st, remote_cols) = send_json(
        &app,
        Method::GET,
        "/api/v1/collections/jellyfin/remote",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(remote_cols["items"].as_array().unwrap().len(), 1);

    let (st, imported) = send_json(
        &app,
        Method::POST,
        "/api/v1/collections/jellyfin/import",
        Some(json!({
            "jellyfin_collection_id": "col-remote-1",
            "collection_name": "Remote Classics",
            "sync_mode": "two_way",
            "auto_sync": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "import collection failed: {imported}");

    let (st, imported_pull) = send_json(
        &app,
        Method::POST,
        "/api/v1/collections/jellyfin/import",
        Some(json!({
            "jellyfin_collection_id": "col-remote-pull",
            "collection_name": "Remote Pull Only",
            "sync_mode": "pull_only",
            "auto_sync": true
        })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "pull_only import failed: {imported_pull}"
    );
    let pull_id = imported_pull["id"].as_i64().unwrap();
    let (st, pull_synced) = send_json(
        &app,
        Method::POST,
        &format!("/api/v1/collections/jellyfin/{pull_id}/sync"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "pull_only sync failed: {pull_synced}");

    let (st, upserted) = send_json(
        &app,
        Method::PUT,
        "/api/v1/collections/jellyfin",
        Some(json!({
            "source_kind": "canon",
            "source_key": "cannes-palme-dor",
            "collection_name": "Cannes Winners",
            "sync_mode": "two_way",
            "auto_sync": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "upsert collection failed: {upserted}");
    let col_id = upserted["id"].as_i64().unwrap();

    let (st, listed) = send_json(&app, Method::GET, "/api/v1/collections/jellyfin", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(listed["items"].as_array().unwrap().len() >= 2);

    let (st, synced_one) = send_json(
        &app,
        Method::POST,
        &format!("/api/v1/collections/jellyfin/{col_id}/sync"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "sync single failed: {synced_one}");

    let (st, synced_all) = send_json(
        &app,
        Method::POST,
        "/api/v1/collections/jellyfin/sync-all",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "sync all failed: {synced_all}");

    let (st, add_dry) = send_json(
        &app,
        Method::POST,
        "/api/v1/collections/jellyfin/add-items",
        Some(json!({
            "collection_name": "Sci-Fi Vault",
            "imdb_ids": ["tt0103064"],
            "confirm": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(add_dry["dry_run"], true);

    let (st, add_live) = send_json(
        &app,
        Method::POST,
        "/api/v1/collections/jellyfin/add-items",
        Some(json!({
            "collection_name": "Sci-Fi Vault",
            "imdb_ids": ["tt0103064"],
            "confirm": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "add-items live failed: {add_live}");
    assert_eq!(add_live["dry_run"], false);

    let (st, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/collections/jellyfin/{col_id}"),
        None,
    )
    .await;
    assert!(st == StatusCode::OK || st == StatusCode::NO_CONTENT);

    // 8. Saved view, smart view & following collection sync sources + push_only/pull_only modes
    let (st, sv) = send_json(
        &app,
        Method::POST,
        "/api/v1/views",
        Some(
            json!({ "name": "Sci-Fi Owned", "filter": { "genre": "Sci-Fi", "in_library": true } }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let sv_id = sv["id"].as_i64().unwrap();

    for (kind, key, name, mode) in [
        (
            "saved_view",
            format!("saved:{sv_id}"),
            "Saved View Sync",
            "push_mirror",
        ),
        (
            "saved_view",
            "builtin:hidden-gems".to_string(),
            "Hidden Gems Sync",
            "two_way",
        ),
        (
            "following",
            "following".to_string(),
            "Following Sync",
            "pull_only",
        ),
    ] {
        let (st, up) = send_json(
            &app,
            Method::PUT,
            "/api/v1/collections/jellyfin",
            Some(json!({
                "source_kind": kind,
                "source_key": key,
                "collection_name": name,
                "sync_mode": mode,
                "auto_sync": true
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "upsert {kind} failed: {up}");
        let id = up["id"].as_i64().unwrap();
        let (st, synced) = send_json(
            &app,
            Method::POST,
            &format!("/api/v1/collections/jellyfin/{id}/sync"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "sync {kind} failed: {synced}");
    }

    // 9. Validation & error handling on transfer/action endpoints
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/apply-profile",
        Some(json!({ "items": [], "confirm": false })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/set-monitored",
        Some(json!({ "items": [], "monitored": true, "confirm": false })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/search-missing",
        Some(json!({ "items": [] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/rescan-movies",
        Some(json!({ "items": [] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/grab-release",
        Some(json!({ "guid": "", "indexer_id": 0 })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/grab-batch",
        Some(json!({ "items": [], "confirm": false })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 10. Trigger async sync endpoints (/sync/library) & live auto-pull with mock Radarr
    let mut job_rx = state.jobs.subscribe();
    let (st, lib_trig) = send_json(
        &app,
        Method::POST,
        "/api/v1/sync/library",
        Some(json!({ "target": "radarr" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "sync/library failed: {lib_trig}");
    let lib_job_id = lib_trig["job_id"].as_str().unwrap();
    assert_eq!(
        wait_for_job(&mut job_rx, lib_job_id).await,
        cinegraph::ingest::JobStatus::Completed
    );

    // Seed 3 extra films (Before Sunset unowned + Godfather I/II rated) so critic overlap reaches >= 5
    // and live POST /api/v1/autopull/run (`dry_run: false`) executes add_movie & mark_arr_grabbed.
    state
        .db
        .bulk_upsert_imdb_movies(
            &[
                ImdbMovieInput {
                    imdb_id: "tt0381681".into(),
                    title: "Before Sunset".into(),
                    original_title: None,
                    year: Some(2004),
                    runtime_min: Some(80),
                    genres: vec!["Drama".into(), "Romance".into()],
                    imdb_rating: 8.1,
                    imdb_votes: 290_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0068646".into(),
                    title: "The Godfather".into(),
                    original_title: None,
                    year: Some(1972),
                    runtime_min: Some(175),
                    genres: vec!["Crime".into(), "Drama".into()],
                    imdb_rating: 9.2,
                    imdb_votes: 2_000_000,
                },
                ImdbMovieInput {
                    imdb_id: "tt0071562".into(),
                    title: "The Godfather Part II".into(),
                    original_title: None,
                    year: Some(1974),
                    runtime_min: Some(202),
                    genres: vec!["Crime".into(), "Drama".into()],
                    imdb_rating: 9.0,
                    imdb_votes: 1_400_000,
                },
            ],
            &state.config().scoring,
        )
        .unwrap();
    let (st, imp_res) = send_json(
        &app,
        Method::POST,
        "/api/v1/critics/import",
        Some(json!({
            "content": r#"{"critics":[{"critic_id":"c1","name":"C1"}],"reviews":[
                {"critic_id":"c1","imdb_id":"tt0103064","score_0_100":90},
                {"critic_id":"c1","imdb_id":"tt0062622","score_0_100":72},
                {"critic_id":"c1","imdb_id":"tt0133093","score_0_100":95},
                {"critic_id":"c1","imdb_id":"tt0068646","score_0_100":98},
                {"critic_id":"c1","imdb_id":"tt0071562","score_0_100":65},
                {"critic_id":"c1","imdb_id":"tt0381681","score_0_100":96}
            ]}"#
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "critics import failed: {imp_res}");
    for (id, sc) in [
        ("tt0103064", 90.0),
        ("tt0062622", 72.0),
        ("tt0133093", 95.0),
        ("tt0068646", 98.0),
        ("tt0071562", 65.0),
    ] {
        let (st, rate_res) = send_json(
            &app,
            Method::POST,
            "/api/v1/calibrate/rate",
            Some(json!({ "imdb_id": id, "score_0_100": sc })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "rate {id} failed: {rate_res}");
    }
    let (st, rule_res) = send_json(
        &app,
        Method::POST,
        "/api/v1/autopull/rules",
        Some(json!({
            "name": "Auto Grab",
            "enabled": true,
            "rule": { "min_predicted_score": 70.0, "min_matched_critics": 1, "min_critic_score": 70.0, "max_grabs_per_run": 5 }
        })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "create autopull rule failed: {rule_res}"
    );
    let (st, live_ap) = send_json(
        &app,
        Method::POST,
        "/api/v1/autopull/run",
        Some(json!({ "dry_run": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "live autopull failed: {live_ap}");
    assert_eq!(live_ap["dry_run"], false);
    assert_eq!(
        live_ap["grabbed"].as_u64(),
        Some(2),
        "expected unowned Godfather + Before Sunset to be auto-grabbed: {live_ap}"
    );
    assert!(
        live_ap["matched_candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["imdb_id"] == "tt0381681" && c["grabbed"] == true)
    );

    // 11. MCP over HTTP: verify read-only audit_library_transfers returns synced Radarr state,
    //     and unknown/write tools return result.isError == true.
    let (st, mcp_audit) = send_json(
        &app,
        Method::POST,
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 98,
            "method": "tools/call",
            "params": {
                "name": "audit_library_transfers",
                "arguments": {}
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "mcp audit failed: {mcp_audit}");
    assert!(mcp_audit["result"]["isError"].is_null());
    let audit_payload: Value =
        serde_json::from_str(mcp_audit["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(audit_payload["total_owned_movies"].as_u64().unwrap() >= 1);

    let (st, mcp_unknown) = send_json(
        &app,
        Method::POST,
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": {
                "name": "grab_movie",
                "arguments": { "imdb_id": "tt0112471" }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mcp_unknown["result"]["isError"], true);

    // 12. Exercise grab-batch with a transfer-guide-only movie (not in `movies`), an unknown movie
    //     fallback, min_score filtering, and non-numeric Radarr ID validation in apply-profile.
    let (st, batch_mixed) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/grab-batch",
        Some(json!({
            "items": [
                { "imdb_id": "tt0078748", "title": "Alien" },
                { "imdb_id": "tt9876543", "title": "Brand New Indie", "year": 2025 },
                { "imdb_id": "tt0103064" }
            ],
            "min_score": 60.0,
            "confirm": false,
            "target": "radarr"
        })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "mixed batch preview failed: {batch_mixed}"
    );

    let (st, batch_no_floor) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/grab-batch",
        Some(json!({
            "items": [
                { "imdb_id": "tt0078748" },
                { "imdb_id": "tt9876543", "title": "Fallback Title", "year": 2025 }
            ],
            "confirm": false,
            "target": "radarr"
        })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "batch no-floor preview failed: {batch_no_floor}"
    );
    assert_eq!(batch_no_floor["candidates"].as_array().unwrap().len(), 2);

    // Radarr apply-profile rejects non-numeric arr_id / profile_id
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/apply-profile",
        Some(json!({
            "items": [{ "imdb_id": "tt0103064", "arr_id": "not-a-num", "profile_id": "2", "target": "radarr" }],
            "confirm": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Unsupported target rejected cleanly
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/apply-profile",
        Some(json!({
            "items": [{ "imdb_id": "tt0103064", "arr_id": "1", "profile_id": "2", "target": "sonarr" }],
            "confirm": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Exercise Jellyfin & Emby auto-user-id discovery (`user_id = ""`) and all single-target library syncs
    let mut cfg_auto = (*state.config()).clone();
    cfg_auto.jellyfin.user_id = String::new();
    cfg_auto.emby.user_id = String::new();
    state.replace_config(cfg_auto);
    let jf_client = cinegraph::connectors::jellyfin::JellyfinClient::new(
        Client::new(),
        &state.config().jellyfin,
    );
    assert!(jf_client.health_check().await.unwrap().ok);
    assert!(!jf_client.fetch_movies().await.unwrap().is_empty());

    let emby_client =
        cinegraph::connectors::emby::EmbyClient::new(Client::new(), &state.config().emby);
    assert!(emby_client.health_check().await.unwrap().ok);
    assert!(!emby_client.fetch_movies().await.unwrap().is_empty());

    for target in ["scryer", "jellyfin", "plex", "emby", "all"] {
        let (st, res) = send_json(
            &app,
            Method::POST,
            "/api/v1/sync/library",
            Some(json!({ "target": target })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "sync/library target={target}: {res}");
        let jid = res["job_id"].as_str().unwrap();
        assert_eq!(
            wait_for_job(&mut job_rx, jid).await,
            cinegraph::ingest::JobStatus::Completed
        );
    }

    // 13. Live POST /api/v1/sync/imdb against mock server + Scryer grab + upstream HTTP 500 error handling
    let mut cfg_imdb = (*state.config()).clone();
    cfg_imdb.imdb.base_url = format!("{base}/imdb");
    state.replace_config(cfg_imdb);
    let (st, imdb_job) = send_json(
        &app,
        Method::POST,
        "/api/v1/sync/imdb",
        Some(json!({ "min_votes": 500 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "sync/imdb failed: {imdb_job}");
    assert_eq!(
        wait_for_job(&mut job_rx, imdb_job["job_id"].as_str().unwrap()).await,
        cinegraph::ingest::JobStatus::Completed
    );

    // Grab via Scryer GraphQL connector
    let (st, scryer_grab) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/grab",
        Some(json!({
            "imdb_id": "tt0381681",
            "title": "Before Sunset",
            "year": 2004,
            "target": "scryer"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "scryer grab failed: {scryer_grab}");

    // Point connectors at `/fail` (returns HTTP 500) to exercise error-handling branches cleanly
    let mut cfg_fail = (*state.config()).clone();
    cfg_fail.imdb.base_url = format!("{base}/fail/imdb");
    cfg_fail.radarr.url = format!("{base}/fail/radarr");
    cfg_fail.jellyfin.url = format!("{base}/fail/jellyfin");
    cfg_fail.jellyfin.user_id = "user-1".into();
    cfg_fail.scryer.url = format!("{base}/fail/scryer");
    cfg_fail.plex.url = format!("{base}/fail/plex");
    cfg_fail.emby.url = format!("{base}/fail/emby");
    state.replace_config(cfg_fail);

    let (st, fail_imdb) = send_json(&app, Method::POST, "/api/v1/sync/imdb", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        wait_for_job(&mut job_rx, fail_imdb["job_id"].as_str().unwrap()).await,
        cinegraph::ingest::JobStatus::Failed
    );

    let (st, test_fail) = send_json(&app, Method::POST, "/api/v1/connectors/test", None).await;
    assert_eq!(st, StatusCode::OK);
    let fail_results = test_fail.as_array().unwrap();
    assert!(!fail_results.is_empty());
    assert!(
        fail_results.iter().all(|r| r["ok"] == false),
        "expected all failing connectors to report ok=false: {test_fail}"
    );
    let emby_fail =
        cinegraph::connectors::emby::EmbyClient::new(Client::new(), &state.config().emby);
    assert!(emby_fail.fetch_movies().await.is_err());
    let plex_fail =
        cinegraph::connectors::plex::PlexClient::new(Client::new(), &state.config().plex);
    assert!(plex_fail.fetch_movies().await.is_err());
    let (st, _) = send_json(
        &app,
        Method::GET,
        "/api/v1/collections/jellyfin/remote",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Ensure any detached post-library-sync auto-collection task has released the single-flight lock.
    for _ in 0..50 {
        if let Some(_g) = state.jobs.try_acquire_job("jellyfin_collections") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/collections/jellyfin/add-items",
        Some(json!({ "collection_name": "Fail Col", "imdb_ids": ["tt0103064"], "confirm": true })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, sync_all_fail) = send_json(
        &app,
        Method::POST,
        "/api/v1/collections/jellyfin/sync-all",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let sync_all_rows = sync_all_fail.as_array().unwrap();
    assert!(!sync_all_rows.is_empty());
    assert!(
        sync_all_rows.iter().all(|r| r["synced"] == false),
        "expected sync-all against HTTP 500 to report synced=false: {sync_all_fail}"
    );

    let (st, prof_fail) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/apply-profile",
        Some(json!({
            "items": [{ "imdb_id": "tt0103064", "arr_id": "101", "profile_id": "2", "target": "radarr" }],
            "confirm": true,
            "trigger_search": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prof_fail["updated"], 0);
    assert_eq!(prof_fail["failed"], 1);
    let (st, mon_fail) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/set-monitored",
        Some(json!({
            "items": [{ "imdb_id": "tt0103064", "arr_id": "101", "target": "radarr" }],
            "monitored": true,
            "confirm": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mon_fail["updated"], 0);
    assert_eq!(mon_fail["failed"], 1);
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/search-missing",
        Some(json!({ "items": [{ "imdb_id": "tt0103064", "arr_id": "101", "target": "radarr" }] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/rescan-movies",
        Some(json!({ "items": [{ "imdb_id": "tt0103064", "arr_id": "101", "target": "radarr" }] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(
        &app,
        Method::GET,
        "/api/v1/actions/releases?arr_id=101&imdb_id=tt0103064&target=radarr",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/actions/grab-release",
        Some(json!({ "guid": "g1", "indexer_id": 1, "target": "radarr" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}
