// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read};

use anyhow::{Context, Result, bail};
use flate2::read::MultiGzDecoder;
use futures_util::StreamExt;
use reqwest::Client;
use rustc_hash::FxHashSet;
use tokio::sync::mpsc;
use tracing::info;

use crate::config::ImdbConfig;
use crate::db::Database;
use crate::db::library::parse_valid_imdb_id;
use crate::db::movies::ImdbMovieInput;
use crate::engine::scoring::ScoringConfig;
use crate::ingest::{JobHub, JobStatus};

const MAX_TSV_LINE_BYTES: usize = 64 * 1024;
const MAX_DECOMPRESSED_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB safety cap

#[derive(Debug, Clone)]
pub struct ImdbSyncStats {
    pub ratings_matched: usize,
    pub movies_imported: usize,
}

/// Bridges an async reqwest byte stream into a synchronous `std::io::Read` for streaming gzip decode
/// without blocking Tokio worker threads (`tokio::sync::mpsc` async send / `blocking_recv` on blocking pool).
struct ChannelReader {
    rx: mpsc::Receiver<io::Result<Vec<u8>>>,
    current: Vec<u8>,
    pos: usize,
}

impl ChannelReader {
    fn new(rx: mpsc::Receiver<io::Result<Vec<u8>>>) -> Self {
        Self {
            rx,
            current: Vec::new(),
            pos: 0,
        }
    }
}

impl Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.pos < self.current.len() {
                let remaining = &self.current[self.pos..];
                let to_copy = remaining.len().min(buf.len());
                buf[..to_copy].copy_from_slice(&remaining[..to_copy]);
                self.pos += to_copy;
                return Ok(to_copy);
            }

            match self.rx.blocking_recv() {
                Some(Ok(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    self.current = chunk;
                    self.pos = 0;
                }
                Some(Err(err)) => return Err(err),
                None => return Ok(0),
            }
        }
    }
}

/// Reads a single newline-delimited byte line with a strict per-line byte cap so malformed/hostile
/// inputs without newlines cannot exhaust memory, and tolerates invalid UTF-8 via lossy decoding.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_len: usize,
) -> io::Result<usize> {
    buf.clear();
    let mut total = 0usize;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(total);
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if total + take > max_len {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "TSV line exceeded maximum allowed length",
                ));
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            return Ok(total + take);
        }
        let len = available.len();
        if total + len > max_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "TSV line exceeded maximum allowed length",
            ));
        }
        buf.extend_from_slice(available);
        reader.consume(len);
        total += len;
    }
}

/// Parses `title.ratings.tsv.gz` from any `Read` stream, keeping only valid `tt\d+` entries with
/// finite ratings in `0.0..=10.0` and `numVotes >= min_votes`.
pub fn parse_ratings_gz<R: Read>(reader: R, min_votes: i64) -> Result<HashMap<String, (f64, i64)>> {
    let decoder = MultiGzDecoder::new(reader).take(MAX_DECOMPRESSED_BYTES);
    let mut buf = BufReader::with_capacity(64 * 1024, decoder);
    parse_ratings_tsv(&mut buf, min_votes)
}

/// Parses uncompressed `title.ratings.tsv` lines from a buffered reader, keeping only valid `tt\d+`
/// entries with finite ratings in `0.0..=10.0` and `numVotes >= min_votes`.
pub fn parse_ratings_tsv<R: BufRead>(
    buf: &mut R,
    min_votes: i64,
) -> Result<HashMap<String, (f64, i64)>> {
    let mut raw_line = Vec::with_capacity(256);
    let mut ratings = HashMap::new();
    let floor_votes = min_votes.max(0);

    let header_bytes = read_bounded_line(buf, &mut raw_line, MAX_TSV_LINE_BYTES)
        .context("failed to read title.ratings header")?;
    if header_bytes == 0 {
        bail!("title.ratings.tsv.gz stream was empty");
    }
    let header = String::from_utf8_lossy(&raw_line);
    if !header.starts_with("tconst\t") {
        bail!("unexpected title.ratings.tsv.gz header");
    }

    while read_bounded_line(buf, &mut raw_line, MAX_TSV_LINE_BYTES)
        .context("failed to read title.ratings line")?
        > 0
    {
        let line = String::from_utf8_lossy(&raw_line);
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let mut cols = trimmed.split('\t');
        if let (Some(tconst), Some(avg_str), Some(votes_str)) =
            (cols.next(), cols.next(), cols.next())
            && let (Some(valid_id), Ok(votes), Ok(rating)) = (
                parse_valid_imdb_id(tconst),
                votes_str.parse::<i64>(),
                avg_str.parse::<f64>(),
            )
            && votes >= floor_votes
            && rating.is_finite()
            && (0.0..=10.0).contains(&rating)
        {
            ratings.insert(valid_id, (rating, votes));
        }
    }

    Ok(ratings)
}

/// Parses `title.basics.tsv.gz` from any `Read` stream, filtering strictly to
/// `titleType == "movie"` present in the pre-filtered ratings map.
pub fn parse_basics_gz<R, F>(
    reader: R,
    ratings: &HashMap<String, (f64, i64)>,
    include_adult: bool,
    on_progress: F,
) -> Result<Vec<ImdbMovieInput>>
where
    R: Read,
    F: FnMut(u64, usize),
{
    let decoder = MultiGzDecoder::new(reader).take(MAX_DECOMPRESSED_BYTES);
    let mut buf = BufReader::with_capacity(128 * 1024, decoder);
    parse_basics_tsv(&mut buf, ratings, include_adult, on_progress)
}

/// Parses uncompressed `title.basics.tsv` lines from a buffered reader, filtering strictly to
/// `titleType == "movie"` present in the pre-filtered ratings map.
pub fn parse_basics_tsv<R, F>(
    buf: &mut R,
    ratings: &HashMap<String, (f64, i64)>,
    include_adult: bool,
    mut on_progress: F,
) -> Result<Vec<ImdbMovieInput>>
where
    R: BufRead,
    F: FnMut(u64, usize),
{
    let mut raw_line = Vec::with_capacity(512);
    let mut movies = Vec::with_capacity(ratings.len().min(80_000));
    let mut seen_ids: FxHashSet<String> = FxHashSet::default();
    let mut scanned = 0u64;

    let header_bytes = read_bounded_line(buf, &mut raw_line, MAX_TSV_LINE_BYTES)
        .context("failed to read title.basics header")?;
    if header_bytes == 0 {
        bail!("title.basics.tsv.gz stream was empty");
    }
    let header = String::from_utf8_lossy(&raw_line);
    if !header.starts_with("tconst\t") {
        bail!("unexpected title.basics.tsv.gz header");
    }

    while read_bounded_line(buf, &mut raw_line, MAX_TSV_LINE_BYTES)
        .context("failed to read title.basics line")?
        > 0
    {
        scanned += 1;
        let line = String::from_utf8_lossy(&raw_line);
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let mut cols = trimmed.split('\t');

        let tconst = cols.next().unwrap_or("");
        let title_type = cols.next().unwrap_or("");

        if title_type == "movie"
            && let Some(&(imdb_rating, imdb_votes)) = ratings.get(tconst)
            && !seen_ids.contains(tconst)
        {
            let primary_title = cols.next().unwrap_or("");
            let original_title = cols.next().unwrap_or("");
            let is_adult = cols.next().unwrap_or("0");
            let start_year = cols.next().unwrap_or("\\N");
            let _end_year = cols.next();
            let runtime_min = cols.next().unwrap_or("\\N");
            let genres_raw = cols.next().unwrap_or("\\N");

            if (include_adult || is_adult == "0")
                && !primary_title.is_empty()
                && primary_title != "\\N"
            {
                let original_title_opt = if original_title.is_empty()
                    || original_title == "\\N"
                    || original_title == primary_title
                {
                    None
                } else {
                    Some(original_title.to_string())
                };
                let year = if start_year == "\\N" {
                    None
                } else {
                    start_year
                        .parse::<i32>()
                        .ok()
                        .filter(|&y| (1850..=2150).contains(&y))
                };
                let runtime = if runtime_min == "\\N" {
                    None
                } else {
                    runtime_min
                        .parse::<i32>()
                        .ok()
                        .filter(|&r| (1..=10_000).contains(&r))
                };
                let mut genres: Vec<String> = Vec::new();
                if genres_raw != "\\N" && !genres_raw.is_empty() {
                    for g in genres_raw
                        .split(',')
                        .map(str::trim)
                        .filter(|g| !g.is_empty())
                    {
                        if !genres.iter().any(|e| e.eq_ignore_ascii_case(g)) {
                            genres.push(g.to_string());
                        }
                    }
                }

                seen_ids.insert(tconst.to_string());
                movies.push(ImdbMovieInput {
                    imdb_id: tconst.to_string(),
                    title: primary_title.to_string(),
                    original_title: original_title_opt,
                    year,
                    runtime_min: runtime,
                    genres,
                    imdb_rating,
                    imdb_votes,
                });
            }
        }

        if scanned.is_multiple_of(500_000) {
            on_progress(scanned, movies.len());
        }
    }

    on_progress(scanned, movies.len());
    Ok(movies)
}

async fn stream_download_and_parse<T, F>(client: &Client, url: &str, parser: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(ChannelReader) -> Result<T> + Send + 'static,
{
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| e.without_url())
        .context("failed to request IMDb dataset")?
        .error_for_status()
        .map_err(|e| e.without_url())
        .context("IMDb dataset returned error status")?;

    let (tx, rx) = mpsc::channel::<io::Result<Vec<u8>>>(32);

    let parse_handle = tokio::task::spawn_blocking(move || parser(ChannelReader::new(rx)));

    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(bytes) => {
                if tx.send(Ok(bytes.to_vec())).await.is_err() {
                    break;
                }
            }
            Err(err) => {
                let _ = tx
                    .send(Err(io::Error::other(err.without_url().to_string())))
                    .await;
                break;
            }
        }
    }
    drop(tx);

    parse_handle.await.context("IMDb parser task panicked")?
}

/// Streams official IMDb datasets (`title.ratings.tsv.gz` + `title.basics.tsv.gz`)
/// directly from `datasets.imdbws.com` and bulk upserts qualifying feature films into SQLite.
pub async fn sync_imdb_datasets(
    client: &Client,
    db: &Database,
    imdb_cfg: &ImdbConfig,
    scoring_cfg: &ScoringConfig,
    hub: &JobHub,
    job_id: &str,
) -> Result<ImdbSyncStats> {
    let base = imdb_cfg.base_url.trim_end_matches('/');
    let ratings_url = format!("{base}/title.ratings.tsv.gz");
    let basics_url = format!("{base}/title.basics.tsv.gz");
    let min_votes = imdb_cfg.min_votes.max(0);
    let include_adult = imdb_cfg.include_adult;

    hub.progress(
        job_id,
        "imdb_sync",
        JobStatus::Running,
        "downloading_ratings",
        format!("Streaming IMDb ratings dataset (min_votes >= {min_votes})..."),
        0,
        Some(100),
    );
    info!(min_votes, "streaming IMDb ratings dataset");

    let ratings = stream_download_and_parse(client, &ratings_url, move |reader| {
        parse_ratings_gz(reader, min_votes)
    })
    .await?;

    let ratings_matched = ratings.len();
    hub.progress(
        job_id,
        "imdb_sync",
        JobStatus::Running,
        "downloading_basics",
        format!("Loaded {ratings_matched} titles with >= {min_votes} votes; streaming basics..."),
        30,
        Some(100),
    );
    info!(ratings_matched, "streaming IMDb basics dataset");

    let hub_clone = hub.clone();
    let job_id_owned = job_id.to_string();
    let movies = stream_download_and_parse(client, &basics_url, move |reader| {
        parse_basics_gz(reader, &ratings, include_adult, |scanned, matched| {
            let pct = (30 + (scanned / 250_000).min(45)).min(75);
            hub_clone.progress(
                &job_id_owned,
                "imdb_sync",
                JobStatus::Running,
                "parsing_basics",
                format!("Scanned {scanned} IMDb rows, matched {matched} feature films..."),
                pct,
                Some(100),
            );
        })
    })
    .await?;

    let movies_count = movies.len();
    hub.progress(
        job_id,
        "imdb_sync",
        JobStatus::Running,
        "writing_db",
        format!("Upserting {movies_count} feature films & rebuilding FTS5 index..."),
        80,
        Some(100),
    );

    let db_clone = db.clone();
    let scoring_clone = scoring_cfg.clone();
    let imported = tokio::task::spawn_blocking(move || {
        db_clone.bulk_upsert_imdb_movies(&movies, &scoring_clone)
    })
    .await
    .context("IMDb db upsert task panicked")??;

    hub.progress(
        job_id,
        "imdb_sync",
        JobStatus::Completed,
        "done",
        format!("Imported {imported} IMDb feature films (min_votes >= {min_votes})."),
        100,
        Some(100),
    );

    Ok(ImdbSyncStats {
        ratings_matched,
        movies_imported: imported,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;

    fn gzip_raw(bytes: &[u8]) -> Vec<u8> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(bytes).unwrap();
        enc.finish().unwrap()
    }

    #[test]
    fn streaming_tsv_gz_filters_movies_min_votes_nan_and_invalid_utf8() {
        let ratings_tsv = "\
tconst\taverageRating\tnumVotes
tt0133093\t8.7\t2100000
tt0903747\t9.5\t2200000
tt9999999\t9.8\t120
tt1856101\t8.0\t680000
tt0000001\t6.5\t900
tt2222222\tNaN\t9000
tt3333333\t15.0\t9000
tt4444444\t-1.0\t9000
";
        let mut basics_bytes = Vec::new();
        basics_bytes.extend_from_slice(
            b"tconst\ttitleType\tprimaryTitle\toriginalTitle\tisAdult\tstartYear\tendYear\truntimeMinutes\tgenres\n",
        );
        basics_bytes.extend_from_slice(
            b"tt0133093\tmovie\tThe Matrix\tThe Matrix\t0\t1999\t\\N\t136\tAction,Sci-Fi,action\n",
        );
        // Invalid UTF-8 byte in a skipped tvSeries row must not abort sync
        basics_bytes.extend_from_slice(
            b"tt0903747\ttvSeries\tBad\xFFUtf8\tBad\t0\t2008\t2013\t49\tDrama\n",
        );
        basics_bytes.extend_from_slice(
            b"tt1856101\tmovie\tBlade Runner 2049\tBlade Runner 2049\t0\t2017\t\\N\t164\tAction,Drama,Sci-Fi\n",
        );
        basics_bytes.extend_from_slice(
            b"tt0000001\tmovie\tAdult Title\tAdult Title\t1\t1995\t\\N\t85\tAdult\n",
        );

        let ratings_gz = gzip_raw(ratings_tsv.as_bytes());
        let basics_gz = gzip_raw(&basics_bytes);

        let ratings = parse_ratings_gz(ratings_gz.as_slice(), 500).unwrap();
        assert_eq!(ratings.len(), 4);
        assert!(!ratings.contains_key("tt9999999"));
        assert!(!ratings.contains_key("tt2222222"));
        assert!(!ratings.contains_key("tt3333333"));
        assert!(!ratings.contains_key("tt4444444"));

        let movies = parse_basics_gz(basics_gz.as_slice(), &ratings, false, |_, _| {}).unwrap();
        assert_eq!(movies.len(), 2);
        assert_eq!(movies[0].imdb_id, "tt0133093");
        // Duplicate case-variant genre "action" deduplicated
        assert_eq!(movies[0].genres, vec!["Action", "Sci-Fi"]);
        assert_eq!(movies[1].imdb_id, "tt1856101");

        // Empty gzip stream must fail rather than report false success
        let empty_gz = gzip_raw(b"");
        assert!(parse_ratings_gz(empty_gz.as_slice(), 500).is_err());

        // Oversized line without newline must fail cleanly
        let huge = vec![b'x'; MAX_TSV_LINE_BYTES + 128];
        let huge_gz = gzip_raw(&huge);
        assert!(parse_ratings_gz(huge_gz.as_slice(), 500).is_err());

        // Hostile duplicate tconst rows in title.basics must be deduplicated (prevents OOM)
        let mut dup_basics = String::from(
            "tconst\ttitleType\tprimaryTitle\toriginalTitle\tisAdult\tstartYear\tendYear\truntimeMinutes\tgenres\n",
        );
        for _ in 0..10_000 {
            dup_basics
                .push_str("tt0133093\tmovie\tThe Matrix\tThe Matrix\t0\t1999\t\\N\t136\tSci-Fi\n");
        }
        let dup_movies = parse_basics_tsv(
            &mut std::io::Cursor::new(dup_basics.as_bytes()),
            &ratings,
            false,
            |_, _| {},
        )
        .unwrap();
        assert_eq!(dup_movies.len(), 1);
    }
}
