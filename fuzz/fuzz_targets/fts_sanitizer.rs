// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

#![no_main]

use libfuzzer_sys::fuzz_target;

use cinegraph::db::movies::sanitize_fts_query;

fuzz_target!(|data: &[u8]| {
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };

    if let Some(sanitized) = sanitize_fts_query(input) {
        // Every emitted FTS5 term must be safely double-quoted, non-empty, and free of NULs or unescaped quotes.
        assert!(!sanitized.trim().is_empty());
        assert!(!sanitized.contains('\0'));
        assert!(
            sanitized.split(" AND ").all(|term| term.starts_with('"')
                && term.ends_with("\"*")
                && term.len() >= 4
                && !term[1..term.len() - 2].contains('"')),
            "malformed FTS5 sanitized query: {sanitized:?}"
        );
    }
});
