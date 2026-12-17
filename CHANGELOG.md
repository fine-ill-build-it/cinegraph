# Changelog

All notable changes to CineGraph are documented in this file.

## [0.1.5] - 2026-12-17

### Security & Hardening
- **OpenSSF Best Practices Silver** achieved (`>= 91%` Rust line coverage, `>= 87%` region coverage, 104 unit/integration tests, 4 continuous `cargo-fuzz` targets).
- Enforced `#![forbid(unsafe_code)]` across `src/lib.rs` and `src/main.rs`, `[profile.release] overflow-checks = true`, Linux ELF Full RELRO + PIE (`-Wl,-z,relro,-z,now`), and deterministic `SOURCE_DATE_EPOCH` release tarballs.
- Added `Cross-Origin-Opener-Policy: same-origin`, `Cross-Origin-Resource-Policy: same-origin`, and `Permissions-Policy` HTTP security headers (including on `403` CSRF rejections).
- Fixed extreme-year/runtime integer-overflow edge cases in `Pull the Thread` and `Library Auditor`, deduplicated duplicate `tconst` rows during IMDb `.tsv.gz` ingestion, and cleared CodeQL batch allocation warnings.
- Added `SPDX-License-Identifier: MIT` and copyright headers across all source files, plus `CODE_OF_CONDUCT.md`, `GOVERNANCE.md`, `ROADMAP.md`, `docs/architecture.md`, and formal Code Review Standards in `CONTRIBUTING.md`.

## [0.1.4] - 2026-12-17

### Fixed
- **TMDB Enrichment Infinite Retry Loop:** Removed the `NOT EXISTS (SELECT 1 FROM movie_tmdb_links ...)` condition from `list_library_movies_needing_tmdb` that bypassed `stamp_tmdb_not_found`, stopping unmatchable or recommendation-less library films from endlessly re-running `TMDB enriched 0/1 (failed: 0) 100%`.
- **Discover `Missing` / Library Filter Vote Floor:** Auto-clear the untouched default `Votes ≥ 5000` catalog floor when toggling library-scoped pills (`Missing`, `Downloading`, `In Library`, `Watched`, `Unwatched`) or searching by title so lower-vote library and missing films are never hidden behind `0 films`.

## [0.1.3] - 2026-12-17

### Changed
- Switched multi-arch Docker release builds from QEMU emulation to parallel native `ubuntu-latest` (`linux/amd64`) and `ubuntu-24.04-arm` (`linux/arm64`) runners with per-architecture hardened container smoke tests, Trivy pre-push scans, manifest-list merging, and Sigstore Build Provenance attestation.

## [0.1.2] - 2026-12-16

### Changed
- Eliminated anonymous Docker Hub pull rate-limits in CI & Release workflows (`taiki-e/install-action` for `cargo-deny`, plus `mirror.gcr.io` for Buildx, QEMU `binfmt`, and Docker Hub base image pulls).
- Added Release workflow status and latest GitHub Release version badges to `README.md`.

## [0.1.1] - 2026-12-16

### Changed
- Changed default HTTP listening port from `7878` to `7424` across server defaults, Docker, Compose, Kubernetes, systemd, and docs so CineGraph runs cleanly alongside Radarr (`7878`) with zero port collisions out of the box.
- Pinned all multi-stage `Dockerfile` base images to verified multi-arch `@sha256:` digests for reproducible builds and OpenSSF Scorecard `Pinned-Dependencies` compliance.

## [0.1.0] - 2026-12-16

Initial open-source release of **CineGraph**.

### Highlights
- **Discover & Multi-Source Ratings:** Official daily IMDb `.tsv.gz` streaming loader, background TMDB v3 & OMDb enrichment (with free-tier quota awareness and optional paid-tier concurrency), Bayesian composite scoring (`0–100`), Audience ↔ Critic sliders, Serendipity Dial, real boolean library filters, built-in Smart Views, custom Saved Views, and zero-orphan `20 / 60 / 100 + Infinite` pagination.
- **Library Command Center (`/library`):**
  - Dual Poster Grid + Compact Table views with instant natural `A–Z` jump rail (ignoring leading `The`/`A`/`An`), strict **Downloaded Quality** sorting & source/HDR/Atmos filtering (`Remux-2160p` → `SD`), resolution & profile badges, `20 / 60 / 100 + Infinite` pagination, and safe multi-select Bulk Edit confirmation previews.
  - **Quality & Edition Audit:** Flags Botched 4K transfers, No Official 4K (Fake-4K Shield), Wrong Profile (File OK), 1080p Space-Savers, runtime-verified Edition Mismatches, **Non-HD (`<1080p`)** stragglers (with bulk upgrade search), 4K Reference Upgrades, Missing Original Audio on foreign films, and `*arr` ↔ Jellyfin Sync Drift — with an interactive **Radarr Release Picker**, targeted **`↻ Rescan` / `Rescan Visible`**, and live `Downloading` status badges.
  - **Disk Hogs Storage Optimizer:** Estimates reclaimable space with 4K-keeper Remux awareness (suggesting standard 4K encodes for verified 4K showcases while targeting `1080p` for botched/fake-4K/space-saver files) and explicit 1-click profile switching (plus opt-in Radarr `MoviesSearch` trigger).
  - **Missing & Incomplete Franchises:** Home-release availability filtering (hiding unreleased/upcoming monitored titles) with 1-click `Search Now`, plus partially owned TMDB collections with **Safe Batch Grab** preview.
  - **Silent-Upgrade Watchdog:** Tracks quality, resolution, and edition replacements across library syncs.
  - **Two-Way Jellyfin Smart Collections:** Syncs Saved Views, Canons, Following feeds, or ad-hoc selections two-way (`Two-Way Merge`, `Pull Only`, `Strict Mirror`) with native Jellyfin Collections, plus importing existing Jellyfin collections.
- **Transfer & Edition Guide:** 461 curated, source-backed entries bundled in `data/transfers.json`, mappable directly to Radarr/Scryer Quality Profiles, with **Batch Mode** (`Select Switchable`, `Select Owned`, `Grab Missing`), **`Hiding Optimal`** toggle, local overrides, and optional public HTTPS JSON sync.
- **Automated Critic Calibration & Following:** 38 bundled prominent film critics, continuous polarization matrix (`0.6·σ + 0.4·IQR`), watched-first active-learning calibration, Z-score Pearson shrinkage matching, Following feed, Cult Classic alerts, and dry-run-first Auto-Pull rules.
- **Pull the Thread & Filmographies:** 6-edge explainable film graph (Director, DP, Composer, Writer/Cast, Thematic DNA + Jellyfin tags + TMDB recommendations, Co-Endorsed Critics) with 2-hop stretch mode and clickable Person Filmography pages.
- **Taste Genome, Tonight Picker & 20 Canons:** Zero-AI TF-IDF craft profile, Filmography Gaps, Country/Decade Blindspots, runtime-bounded director-diverse Tonight Picker (`Finishes at HH:mm`), and 20 curated festival/award/movement Canon packs.
- **Connectors & Packaging:** Radarr v3, Scryer GraphQL, Jellyfin, Plex, and Emby connectors; built-in MCP server (`stdio` + `POST /mcp`); secret-free JSON backup & Letterboxd CSV export; first-run Setup Wizard; adaptive Light/Dark/System theme; and single-binary hardened Docker container (`uid=10001`, `read_only`, `cap_drop: [ALL]`).
