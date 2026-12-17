// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

#![no_main]

use libfuzzer_sys::fuzz_target;

use cinegraph::api::export::csv_escape;
use cinegraph::connectors::{
    compute_quality_rank, normalize_audio_format, normalize_hdr_format, normalize_language_list,
};
use cinegraph::engine::transfers::{
    normalize_edition_label, parse_edition_tokens, parse_recommended_edition_kinds,
};

fuzz_target!(|data: &[u8]| {
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };

    // 1. Edition, resolution, HDR, Atmos & ISO language tokenizers
    let _ = normalize_edition_label(input);
    let _ = parse_edition_tokens(Some(input), Some(input));
    let _ = parse_recommended_edition_kinds(input);
    let rank = compute_quality_rank(Some(input), Some(input));
    assert!((0..=100).contains(&rank));
    let _ = normalize_hdr_format(Some(input), Some(input), Some(input));
    let _ = normalize_hdr_format(None, None, Some(input));
    let _ = normalize_audio_format(Some(input), Some(input), Some(input));
    let _ = normalize_audio_format(None, None, Some(input));
    let _ = normalize_language_list(Some(input));

    // 2. OWASP CWE-1236 CSV formula neutralization invariant (including leading whitespace/tabs)
    let escaped = csv_escape(input);
    let unquoted = escaped
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(&escaped);
    assert!(
        !unquoted.starts_with(['=', '+', '-', '@', '\t', '\r'])
            && !unquoted.trim_start().starts_with(['=', '+', '-', '@']),
        "formula prefix leaked through csv_escape: {escaped:?}"
    );
});
