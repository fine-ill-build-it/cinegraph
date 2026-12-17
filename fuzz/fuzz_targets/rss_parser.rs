// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

#![no_main]

use libfuzzer_sys::fuzz_target;

use cinegraph::ingest::critics::{
    extract_review_from_rss_title, normalize_grade_to_0_100, parse_critic_corpus, parse_rss_items,
};

fuzz_target!(|data: &[u8]| {
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };

    // 1. Fuzz RSS/Atom + Letterboxd XML item extraction
    for item in parse_rss_items(input) {
        if let Some((_, _, _, score)) = item.extract_scored_film() {
            assert!(score.is_finite() && (0.0..=100.0).contains(&score));
        }
    }

    // 2. Fuzz star/letter/numeric grade normalization and RSS title parsing
    if let Some(score) = normalize_grade_to_0_100(input) {
        assert!(score.is_finite() && (0.0..=100.0).contains(&score));
    }
    if let Some((_, _, _, score)) = extract_review_from_rss_title(input) {
        assert!(score.is_finite() && (0.0..=100.0).contains(&score));
    }

    // 3. Fuzz JSON & lightweight YAML critic corpus parsing
    if let Ok((_, reviews)) = parse_critic_corpus(input) {
        for r in reviews {
            assert!(r.score_0_100.is_finite() && (0.0..=100.0).contains(&r.score_0_100));
        }
    }
});
