#![no_main]

use libfuzzer_sys::fuzz_target;

use cinegraph::db::movies::sanitize_fts_query;

fuzz_target!(|data: &[u8]| {
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };

    if let Some(sanitized) = sanitize_fts_query(input) {
        // Every emitted FTS5 term must be safely double-quoted and non-empty.
        assert!(!sanitized.trim().is_empty());
        assert!(!sanitized.contains('\0'));
    }
});
