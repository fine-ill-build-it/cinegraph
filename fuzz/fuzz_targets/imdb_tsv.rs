// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

#![no_main]

use std::collections::HashMap;
use std::io::Cursor;

use libfuzzer_sys::fuzz_target;

use cinegraph::ingest::imdb::{
    parse_basics_gz, parse_basics_tsv, parse_ratings_gz, parse_ratings_tsv,
};

fuzz_target!(|data: &[u8]| {
    // 1. Fuzz raw uncompressed TSV parsing directly (hits every row/column/validation branch)
    let mut ratings_cursor = Cursor::new(data);
    let parsed_ratings = parse_ratings_tsv(&mut ratings_cursor, 0).unwrap_or_default();
    for (id, &(rating, votes)) in &parsed_ratings {
        assert!(id.starts_with("tt"));
        assert!(rating.is_finite() && (0.0..=10.0).contains(&rating));
        assert!(votes >= 0);
    }

    let mut seed_ratings = parsed_ratings;
    seed_ratings
        .entry("tt0111161".to_string())
        .or_insert((9.3, 2_000_000));
    let mut basics_cursor = Cursor::new(data);
    let _ = parse_basics_tsv(&mut basics_cursor, &seed_ratings, false, |_, _| {});

    // 2. Also fuzz gzipped stream wrappers on arbitrary bytes (must never panic on corrupt deflate)
    let _ = parse_ratings_gz(Cursor::new(data), 0);
    let empty: HashMap<String, (f64, i64)> = HashMap::new();
    let _ = parse_basics_gz(Cursor::new(data), &empty, true, |_, _| {});
});
