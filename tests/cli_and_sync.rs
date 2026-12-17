// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::json;
use tempfile::tempdir;

use cinegraph::db::Database;
use cinegraph::ingest::critics::load_builtin_critics_registry;

fn gzip_bytes(text: &str) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(text.as_bytes()).unwrap();
    enc.finish().unwrap()
}

struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_subcommands_healthcheck_sync_mcp_and_serve_work_end_to_end() {
    let bin = env!("CARGO_BIN_EXE_cinegraph");
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("cli.db");
    let cfg_path = dir.path().join("config.toml");

    // Pre-disable built-in critics in DB so offline `sync critics` and `sync all` make 0 external calls
    {
        let db = Database::open(&db_path).unwrap();
        for c in load_builtin_critics_registry() {
            db.set_registry_critic_enabled(&c.critic_id, false).unwrap();
        }
    }

    // Write a local transfers.local.json override to exercise startup override loading
    std::fs::write(
        dir.path().join("transfers.local.json"),
        serde_json::to_string(&json!([
            {
                "imdb_id": "tt0133093",
                "title": "The Matrix",
                "year": 1999,
                "video_tier": "4k_reference",
                "hdr_verdict": "dv_reference",
                "audio_verdict": "atmos_reference",
                "recommended_edition": null,
                "avoid_editions": [],
                "edition_note": null,
                "aspect_ratio_verdict": "standard",
                "aspect_note": null,
                "three_d_verdict": "none",
                "transfer_note": "Local override note for test.",
                "sources": ["Local Override"]
            }
        ]))
        .unwrap(),
    )
    .unwrap();

    // Start a tiny local mock server for IMDb `.tsv.gz` + Radarr + bad healthcheck endpoint
    let ratings_gz = gzip_bytes("tconst\taverageRating\tnumVotes\ntt0133093\t8.7\t2000000\n");
    let basics_gz = gzip_bytes(
        "tconst\ttitleType\tprimaryTitle\toriginalTitle\tisAdult\tstartYear\tendYear\truntimeMinutes\tgenres\n\
         tt0133093\tmovie\tThe Matrix\tThe Matrix\t0\t1999\t\\N\t136\tAction,Sci-Fi\n",
    );
    let r_bytes = ratings_gz.clone();
    let b_bytes = basics_gz.clone();
    let mock_router = Router::new()
        .route(
            "/imdb/title.ratings.tsv.gz",
            get(move || {
                let d = r_bytes.clone();
                async move { (StatusCode::OK, d) }
            }),
        )
        .route(
            "/imdb/title.basics.tsv.gz",
            get(move || {
                let d = b_bytes.clone();
                async move { (StatusCode::OK, d) }
            }),
        )
        .route(
            "/radarr/api/v3/movie",
            get(|| async { axum::Json(json!([])) }),
        )
        .route(
            "/radarr/api/v3/queue",
            get(|| async { axum::Json(json!({"records": [], "totalRecords": 0})) }),
        )
        .route(
            "/radarr/api/v3/qualityprofile",
            get(|| async { axum::Json(json!([])) }),
        )
        .route(
            "/api/v1/health",
            get(|| async { axum::Json(json!({"ok": false, "name": "wrong"})) }),
        );
    let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    let mock_base = format!("http://{mock_addr}");
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_router).await;
    });

    // Write config pointing at local mock server
    std::fs::write(
        &cfg_path,
        format!(
            "[server]\nhost = \"127.0.0.1\"\nport = 7424\ndb_path = \"{}\"\n\n\
             [imdb]\nbase_url = \"{mock_base}/imdb\"\nmin_votes = 500\n\n\
             [radarr]\nenabled = true\nurl = \"{mock_base}/radarr\"\napi_key = \"test-key\"\n",
            db_path.display()
        ),
    )
    .unwrap();

    // 1. --help & --version
    let help = Command::new(bin).arg("--help").output().unwrap();
    assert!(help.status.success());

    // 2. healthcheck against unexpected payload -> non-zero exit
    let hc_bad = Command::new(bin)
        .args([
            "--config",
            cfg_path.to_str().unwrap(),
            "healthcheck",
            "--port",
            &mock_addr.port().to_string(),
        ])
        .output()
        .unwrap();
    assert!(!hc_bad.status.success());

    // 3. sync imdb
    let s_imdb = Command::new(bin)
        .args([
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "imdb",
            "--min-votes",
            "100",
        ])
        .output()
        .unwrap();
    assert!(
        s_imdb.status.success(),
        "sync imdb failed: {}",
        String::from_utf8_lossy(&s_imdb.stderr)
    );

    // 4. sync library
    let s_lib = Command::new(bin)
        .args([
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "library",
            "--source",
            "radarr",
        ])
        .output()
        .unwrap();
    assert!(
        s_lib.status.success(),
        "sync library failed: {}",
        String::from_utf8_lossy(&s_lib.stderr)
    );

    // 5. sync enrich (no TMDB/OMDb key -> completes cleanly)
    let s_enr = Command::new(bin)
        .args([
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "enrich",
            "--source",
            "all",
            "--scope",
            "library",
        ])
        .output()
        .unwrap();
    assert!(
        s_enr.status.success(),
        "sync enrich failed: {}",
        String::from_utf8_lossy(&s_enr.stderr)
    );

    // 6. sync critics <file> + sync critics (0 enabled built-ins -> offline)
    let corpus_path = dir.path().join("corpus.json");
    std::fs::write(
        &corpus_path,
        serde_json::to_string(&json!({
            "critics": [{"critic_id": "cli_c1", "name": "CLI Critic"}],
            "reviews": [{"critic_id": "cli_c1", "imdb_id": "tt0133093", "score_0_100": 92.0}]
        }))
        .unwrap(),
    )
    .unwrap();
    let s_crit_file = Command::new(bin)
        .args([
            "--config",
            cfg_path.to_str().unwrap(),
            "sync",
            "critics",
            corpus_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        s_crit_file.status.success(),
        "sync critics <file> failed: {}",
        String::from_utf8_lossy(&s_crit_file.stderr)
    );

    // Verify CLI syncs actually persisted IMDb movie, critic review, and local transfer override in SQLite
    // (inspect via raw Connection so we observe exactly what the CLI binary wrote without re-running bundled sync)
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let movie_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM movies WHERE imdb_id = 'tt0133093'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(movie_cnt, 1);
        let score: f64 = conn
            .query_row(
                "SELECT score_0_100 FROM critic_reviews WHERE critic_id = 'cli_c1' AND imdb_id = 'tt0133093'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!((score - 92.0).abs() < 1e-6);
        let note: String = conn
            .query_row(
                "SELECT transfer_note FROM transfer_guides WHERE imdb_id = 'tt0133093'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(note, "Local override note for test.");
    }

    let s_crit_builtin = Command::new(bin)
        .args(["--config", cfg_path.to_str().unwrap(), "sync", "critics"])
        .output()
        .unwrap();
    assert!(s_crit_builtin.status.success());

    // 7. sync all (IMDb + Library + offline Critics)
    let s_all = Command::new(bin)
        .args(["--config", cfg_path.to_str().unwrap(), "sync", "all"])
        .output()
        .unwrap();
    assert!(
        s_all.status.success(),
        "sync all failed: {}",
        String::from_utf8_lossy(&s_all.stderr)
    );

    // 8. mcp stdio JSON-RPC (initialize, notification, tools/list, ping, library_diff, bad JSON)
    let mut mcp_child = Command::new(bin)
        .args(["--config", cfg_path.to_str().unwrap(), "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = mcp_child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"ping"}}"#).unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":3,"method":"tools/list"}}"#).unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{{"name":"library_diff","arguments":{{"limit":5}}}}}}"#
        )
        .unwrap();
        writeln!(stdin, "not valid json").unwrap();
        writeln!(stdin).unwrap();
    }
    let mcp_out = mcp_child.wait_with_output().unwrap();
    assert!(
        mcp_out.status.success(),
        "mcp stdio failed: {}",
        String::from_utf8_lossy(&mcp_out.stderr)
    );
    let stdout_str = String::from_utf8(mcp_out.stdout).unwrap();
    let lines: Vec<serde_json::Value> = stdout_str
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 5); // id 1, 2, 3, 4 + parse error (notification has no response)
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "cinegraph");
    assert_eq!(lines[1]["id"], 2);
    assert!(lines[1]["error"].is_null());
    assert_eq!(lines[2]["id"], 3);
    assert!(lines[2]["result"]["tools"].as_array().unwrap().len() >= 10);
    assert_eq!(lines[3]["id"], 4);
    assert!(lines[3]["error"].is_null());
    assert!(lines[3]["result"]["isError"].is_null());
    let lib_diff_payload: serde_json::Value =
        serde_json::from_str(lines[3]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(lib_diff_payload["stats"]["total_movies"].as_u64().unwrap() >= 1);
    assert_eq!(lines[4]["error"]["code"], -32700);

    // 9. serve on a free ephemeral port + live CLI healthcheck against it + verify Gold headers
    let probe_sock = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let free_port = probe_sock.local_addr().unwrap().port();
    drop(probe_sock);

    let _srv = ChildGuard(
        Command::new(bin)
            .args([
                "--config",
                cfg_path.to_str().unwrap(),
                "serve",
                "--host",
                "127.0.0.1",
                "--port",
                &free_port.to_string(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );

    // Poll until server responds or timeout after 5s
    let client = reqwest::Client::new();
    let health_url = format!("http://127.0.0.1:{free_port}/api/v1/health");
    let mut ready = false;
    for _ in 0..50 {
        if let Ok(resp) = client.get(&health_url).send().await
            && resp.status().is_success()
        {
            assert_eq!(
                resp.headers().get("cross-origin-opener-policy").unwrap(),
                "same-origin"
            );
            assert_eq!(
                resp.headers().get("cross-origin-resource-policy").unwrap(),
                "same-origin"
            );
            assert_eq!(
                resp.headers().get("permissions-policy").unwrap(),
                "camera=(), microphone=(), geolocation=(), payment=(), usb=()"
            );
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready, "serve command did not become healthy in time");

    let hc_ok = Command::new(bin)
        .args([
            "--config",
            cfg_path.to_str().unwrap(),
            "healthcheck",
            "--port",
            &free_port.to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        hc_ok.status.success(),
        "healthcheck against live server failed: {}",
        String::from_utf8_lossy(&hc_ok.stderr)
    );
}
