# Contributing to CineGraph

Contributions are welcome — from verified Transfer & Edition Guide entries and festival Canon packs to backend performance improvements and frontend polish. All participants are expected to uphold our [Code of Conduct](CODE_OF_CONDUCT.md) and review [Project Governance](GOVERNANCE.md).

---

## Developer Certificate of Origin (DCO 1.1)

Every commit submitted to CineGraph **must** include a `Signed-off-by:` trailer certifying your right to contribute under the [Developer Certificate of Origin 1.1](https://developercertificate.org/):

```bash
git commit -s -m "fix(transfers): correct runtime threshold for extended editions"
```

By signing off a commit (`Signed-off-by: Your Name <you@example.com>`), you certify that:
1. The contribution was created in whole or in part by you and you have the right to submit it under the [MIT License](LICENSE); or
2. The contribution is based upon previous work covered under an appropriate open-source license and you have the right to submit modifications; or
3. The contribution was provided directly to you by someone who certified (1) or (2); and
4. You understand and agree that this project and the contribution are public and that a record of the contribution (including all personal information you submit with it, including your sign-off) is maintained indefinitely.

---

## Community Data Contributions (No Rust Required)

All bundled community datasets are plain, PR-friendly JSON files verified automatically by `cargo test`.

### 1. Transfer & Edition Guide (`data/transfers.json`)
Add verified entries for films with notable 4K/HDR/Atmos showcases, botched/DNR transfers, no official 4K release (Fake-4K Shield), mandatory cuts, IMAX switching ratios, original mono mixes, or native 3D releases.

```json
{
  "imdb_id": "tt0103064",
  "title": "Terminator 2: Judgment Day",
  "year": 1991,
  "video_tier": "4k_botched_stay_1080p",
  "hdr_verdict": "color_revision_warning",
  "audio_verdict": "lossless_51_reference",
  "recommended_edition": "Special Edition",
  "avoid_editions": [],
  "edition_note": "Special Edition restores key character scenes; Theatrical is tighter.",
  "aspect_ratio_verdict": "standard",
  "aspect_note": null,
  "three_d_verdict": "good_conversion",
  "transfer_note": "2017 UHD Blu-ray is infamous for heavy DNR/waxy faces from the 3D conversion master. Prefer the 2015 Lionsgate 1080p Blu-ray.",
  "sources": ["AVSForum 4K Tier", "Blu-ray.com", "Caps-a-holic"]
}
```

**Allowed enum values:**
- `video_tier`: `4k_reference` | `4k_worth_it` | `upscale_2k_di_great_hdr` | `4k_botched_stay_1080p` | `no_official_4k_stay_1080p` | `1080p_space_saver` | `1080p_best_available`
- `hdr_verdict`: `dv_reference` | `hdr10_reference` | `dim_or_fake_hdr` | `sdr_preferred` | `color_revision_warning` | `none`
- `audio_verdict`: `atmos_reference` | `dtsx_reference` | `lossless_51_reference` | `original_mix_preferred` | `filtered_bass_warning` | `none`
- `aspect_ratio_verdict`: `imax_switching` | `open_matte_available` | `standard`
- `three_d_verdict`: `native_3d_reference` | `good_conversion` | `fake_3d_skip` | `none`

**Guidelines:**
- Only submit verified technical facts backed by reputable sources (AVSForum 4K Tier list, Blu-ray.com, Caps-a-holic, High-Def Digest, official studio specs). Never guess specs.
- Keep `imdb_id` strictly formatted as `tt` + digits and unique across the file.

### 2. Canon Packs (`canons/*.json`)
Bundled packs live in `canons/awards.json`, `canons/festivals.json`, and `canons/canons_and_movements.json`.
- Verify every `imdb_id` matches the exact feature film and year.
- Never submit stub packs (e.g. a 10-movie list labeled "Top 100").
- Users can also test personal packs locally by dropping JSON files into `/app/canons` without rebuilding.

### 3. Built-In Critics Registry (`data/critics_registry.json`)
- Include only prominent, active critics who publish official public RSS feeds with explicit numerical or star scores (e.g. public Letterboxd RSS feeds or star-rated review feeds).
- Verify that the `feed_url` returns valid XML with scored entries.
- Never add feeds or scrapers targeting `movies.slidebean.com` / Untangled.

---

## Code Contributions

### Local Development

```bash
# Backend + Vite hot-reload dev server
./scripts/dev.sh
```

### Style, Lint & Verification Gates

Every pull request must pass all automated CI gates (run `./scripts/lint.sh` locally before opening a PR):

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo llvm-cov --locked --summary-only --fail-under-lines 90 --fail-under-regions 80
cd frontend && bun run typecheck && bun run build && bun audit --audit-level=high
sh -n scripts/*.sh && shellcheck -s sh scripts/*.sh
```

### Automated Test & Coverage Policy
- **New features** must include deterministic, offline unit or integration tests covering both happy paths and failure/boundary conditions.
- **Bug fixes** must include a regression test that fails without the fix and passes with it.
- **Coverage floor:** CI enforces **≥ 90% Rust line coverage and ≥ 80% region coverage** via `cargo-llvm-cov`. Never write tautological tests just to inflate coverage; test real observable behavior.

### Accessibility Requirements (Frontend PRs)
All UI changes in `frontend/` must meet the following standards across both **Dark** and **Light** themes and mobile (`390px`) viewports:
- **WCAG AA contrast:** ≥ 4.5:1 for normal text and ≥ 3:1 for large text and UI borders/icons.
- **Keyboard navigation:** All interactive controls must be reachable via `Tab`, operable with `Enter`/`Space`/`Escape`, and display a visible focus ring (`focus-visible`).
- **Semantic ARIA:** Use native `<button>`/`<a>`/`<label>` elements, `aria-expanded` on disclosures/accordions, `aria-label` on icon-only buttons, and `role="dialog"` with focus management on modals.
- **Motion & Status Cues:** Respect `@media (prefers-reduced-motion: reduce)` and never rely on color alone to convey status (pair colors with concise labels or icons).

### Running Fuzz Targets Locally
CineGraph includes 4 `libfuzzer-sys` harnesses under `fuzz/` (`rss_parser`, `fts_sanitizer`, `imdb_tsv`, `media_tokens`) for untrusted-input parsers. Requires Rust nightly and `cargo-fuzz`:

```bash
cargo install cargo-fuzz
cd fuzz
cargo +nightly fuzz run rss_parser -- -max_total_time=30
cargo +nightly fuzz run fts_sanitizer -- -max_total_time=30
cargo +nightly fuzz run imdb_tsv -- -max_total_time=30
cargo +nightly fuzz run media_tokens -- -max_total_time=30
```

### Engineering Standards
- **Memory & Arithmetic Safety:** `#![forbid(unsafe_code)]` is enforced across `src/lib.rs` and `src/main.rs`, release builds enable `overflow-checks = true`, and Linux release builds compile with Full RELRO + PIE (`-C relocation-model=pic -C link-arg=-Wl,-z,relro,-z,now`) and deterministic tarballs (`SOURCE_DATE_EPOCH`).
- **Deterministic Algorithms Only:** Scoring, critic matching, Taste Genome, Tonight Picker, Pull-the-Thread, and Transfer Auditing must remain 100% deterministic math/rules with unit tests.
- **No Blocking I/O on Async Workers:** Wrap all synchronous SQLite (`rusqlite`) and heavy CPU work in `tokio::task::spawn_blocking`.
- **Secrets Safety:** Wrap all API keys/tokens in `SecretString`; never log, serialize to API responses, or include secrets in exports.
- **POSIX Shell Scripts:** Keep helper scripts under `scripts/` pure POSIX `.sh` passing `shellcheck -s sh`.
- **SPDX License & Copyright Headers:** Every source file must begin with `SPDX-License-Identifier: MIT` and `Copyright (c) 2026 CineGraph contributors`.

### Code Review Standards

Every pull request targeting `main` undergoes automated verification and human review against a concrete checklist before merge:

1. **Automated Gates (Mandatory):** All 8 required CI and CodeQL checks (`Frontend`, `Backend` including `cargo fmt --check`, `clippy -D warnings`, `cargo test`, and `>= 90%` line / `>= 80%` region coverage, `Vulnerability/License/Secret Scan`, `Checkov`, `Docker Build / Smoke / Trivy / SBOM`, and `CodeQL` across Rust/TS/Actions) must pass with zero new alerts.
2. **Correctness & Determinism:** No panics on untrusted input (`unwrap`/`expect` avoided on request/ingest paths), overflow-safe arithmetic, parameterized SQL/FTS5 queries, and deterministic scoring/audit outputs.
3. **Security Boundaries:** CSRF/Origin enforcement preserved on mutating routes, SSRF IP/DNS pinning preserved on external fetches, dry-run defaults on bulk writes, `SecretString` redaction, and zero leaked secrets in exports or logs.
4. **Test & Diff Quality:** Behavioral tests (not tautologies) covering new logic and error paths, clean minimal diffs, DCO `Signed-off-by:` trailer present, and updated docs (`README.md`, `CHANGELOG.md`, `docs/architecture.md`) when behavior changes.
5. **Accessibility (UI Changes):** Verified WCAG AA contrast, keyboard navigation, focus handling, and mobile layout across Light and Dark themes.
