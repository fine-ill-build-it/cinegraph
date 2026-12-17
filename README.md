# CineGraph

[![CI](https://github.com/fine-ill-build-it/cinegraph/actions/workflows/ci.yml/badge.svg)](https://github.com/fine-ill-build-it/cinegraph/actions/workflows/ci.yml)
[![Release](https://github.com/fine-ill-build-it/cinegraph/actions/workflows/release.yml/badge.svg)](https://github.com/fine-ill-build-it/cinegraph/actions/workflows/release.yml)
[![GitHub Release](https://img.shields.io/github/v/release/fine-ill-build-it/cinegraph)](https://github.com/fine-ill-build-it/cinegraph/releases/latest)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/18254/badge)](https://www.bestpractices.dev/projects/18254)
[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/fine-ill-build-it/cinegraph/badge)](https://scorecard.dev/viewer/?uri=github.com/fine-ill-build-it/cinegraph)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**Self-hosted movie discovery, multi-source ratings, critic calibration, transfer & edition auditing, and library intelligence for Radarr, Scryer, Jellyfin, Plex, and Emby.**

Ships as a single native Rust binary with an embedded Vue 3 SPA and SQLite WAL/FTS5 database — zero runtime external databases, zero telemetry, and zero AI/LLM dependencies. Every ranking, critic match, taste signal, graph traversal, and library audit is 100% deterministic math.

<p align="center">
  <img src="docs/screenshots/library-audit.png" alt="CineGraph Library Command Center — Quality and Editions Audit, Botched 4K Shield, and Silent-Upgrade Watchdog" width="100%" />
</p>
<p align="center">
  <em>Library Command Center: Quality &amp; Edition Audit, Botched/Fake-4K Shield, Disk Hogs, Missing Original Audio, and Silent-Upgrade Watchdog</em>
</p>

<p align="center">
  <img src="docs/screenshots/threads-discovery.png" alt="CineGraph 6-Edge Pull-the-Thread Discovery Graph" width="100%" />
</p>
<p align="center">
  <em>6-Edge Pull-the-Thread Discovery across Directors, Cinematographers, Composers, Thematic DNA, Custom Tags, and Co-Endorsed Critics</em>
</p>

---

## Highlights

### Discover & Multi-Source Scoring
- **Independent Data Aggregation:** Streams the official daily IMDb datasets (`datasets.imdbws.com`), enriched on demand or in background waves via **TMDB v3** and **OMDb** (Rotten Tomatoes critic/audience + Metacritic).
- **Tunable Bayesian Scoring:** Vote-shrinkage composite scoring (`0–100`) with live **Audience ↔ Critic** sliders, a **Serendipity Dial** to surface acclaimed hidden gems over obvious blockbusters, and zero arbitrary top-N caps.
- **Real Boolean Library Filters, Smart Views & Responsive Pagination:** Combine `Not in Library`, `In Library`, `Truly Missing (not downloading)`, `Unwatched`, `Watched`, genres, year ranges, score thresholds, and full-text search with built-in Smart Views, custom Saved Views (with optional **Jellyfin Smart Collection** sync), and zero-orphan **`20 / 60 / 100 + Infinite`** pagination.

### Library Command Center (`/library`)
Built to handle 2,000–10,000+ movie homelab libraries cleanly without clunky custom filter dialogs:
- **Poster Grid + Compact Table:** Instant view toggle showing composite + IMDb/MC/RT scores, color-coded resolution & exact downloaded quality (`Remux-2160p`, `Bluray-1080p`, `DV`, `Atmos`), file size (`GB`), quality profile, cut/edition, and transfer flags right on every card and row.
- **Sticky Natural `A–Z` Jump Rail:** Ignores leading articles (`The`, `A`, `An`) with live per-letter counts for the active filter set.
- **Strict Downloaded Quality Sorting & Facets:** Sort best-to-worst (`Remux-2160p` down to `SD`) or worst-to-best to expose every 720p/DVD/WEBRip straggler instantly, filter by resolution, source (`Remux`/`Bluray`/`WEB-DL`), `DV/HDR`, `Atmos`, Quality Profile, `Min Size (GB)`, `Missing Subtitles`, Jellyfin tags, or audit flags.
- **Safe Bulk Edit with Mandatory Preview:** Multi-select (`Shift+Click` range select) to change Quality Profiles (with opt-in Radarr `MoviesSearch` trigger), Monitor/Unmonitor, apply recommended Transfer profiles, or add to a Jellyfin collection — always showing an explicit confirmation preview before writing.
- **Library Hygiene Auditors:**
  - **Quality & Edition Audit:** Flags **Botched 4K**, **No Official 4K (Fake-4K Risk)**, **Wrong Profile (File OK)**, **Edition Mismatches** (runtime-verified, with **1-click interactive Radarr release picker & grab**), **Non-HD (`<1080p`)** stragglers (with 1-click bulk upgrade search), **4K Reference Upgrades**, and **Missing Original Audio** on foreign films (catching accidental English-only dubs) — plus targeted **`↻ Rescan` / `Rescan Visible`** directly from Radarr/Scryer.
  - **Disk Hogs Storage Optimizer:** Ranks largest files cross-referenced with transfer verdicts (`Botched 4K`, `No Official 4K`, `1080p Space-Saver`), keeping verified 4K showcases in 4K (suggesting a standard 4K encode for oversized 4K Remuxes instead of downgrading to 1080p) while estimating reclaimable space with explicit 1-click profile switching.
  - **Missing & Incomplete Franchises:** Surfaces already-released truly missing monitored titles (filtering unreleased/upcoming films) with 1-click `Search Now`, alongside partially owned TMDB collections (e.g. *Before Trilogy · 2/3 owned · 1 missing*) with **Safe Batch Grab** preview.
  - **Sync Drift & Silent-Upgrade Watchdog:** Catches files on disk in `*arr` missing from Jellyfin (and untracked Jellyfin items), plus logs silent quality/resolution/edition replacements across syncs.
  - **Two-Way Jellyfin Smart Collections:** Sync any Saved View, Canon, or Following feed two-way with native Jellyfin Collections via the official REST API (preserving manual Jellyfin additions and respecting manual removals), plus import existing Jellyfin collections.

### Transfer & Edition Guide (461 Curated Titles)
- Deterministic technical verdicts across `4K Reference`, `4K Worth It`, `2K DI + Great HDR`, **`Botched 4K (Stay 1080p)`**, **`No Official 4K (Fake-4K Shield)`**, **`1080p Space-Saver`**, plus Dolby Vision/HDR10, Atmos/Original Mix, IMAX ratio, Native 3D, and mandatory cut notes.
- Map transfer tiers directly to your Radarr/Scryer Quality Profiles so **1-Click Grab** and **Batch Grab** automatically choose `1080p` for botched/fake-4K films and `2160p` for verified 4K showcases.
- **Batch Mode & `Hiding Optimal`:** Multi-select (`Shift+Click`) to batch-switch profiles (`Select Switchable`, `Select Owned`, plus `Apply one profile to all` preview) or batch-grab missing showcase titles (`Grab Missing`), while automatically hiding owned films that already match their recommended transfer verdict.
- Supports local overrides (`/app/config/transfers.local.json`) and optional public HTTPS JSON sync.

### Automated Critic Calibration & Following
- **38 Built-In Scored Critics:** Syncs prominent professional film critics automatically via public RSS feeds (including Letterboxd XML namespaces) with zero manual setup.
- **Polarization Matrix & Watched-First Calibration:** Continuously ranks films by critic split (`0.6·σ + 0.4·IQR`) and calibrates against your watched library first via active learning, computing shrinkage-weighted Z-score Pearson alignment (`w = r · n/(n+5)`).
- **Following Feed & Auto-Pull Rules:** Personalized predicted scores (`ŷ`), Cult Classic alerts, anti-critic tracking, and dry-run-first Auto-Pull rules.

### Pull the Thread, Filmographies, Taste Genome, Tonight & Canons
- **6-Edge Pull-the-Thread Graph:** Explainable recommendations from any seed film across **Director**, **Cinematographer (DP)**, **Composer**, **Writer/Cast**, **Thematic DNA** (TMDB keywords + Jellyfin custom tags + recommendations), and **Co-Endorsed Critics**, plus an optional 2-hop stretch mode.
- **Clickable Person Filmographies:** Click any Director, DP, Composer, Writer, or Cast member anywhere in the UI to inspect ownership/watch stats and grab missing gems.
- **Zero-AI Taste Genome & Blindspot Radar:** TF-IDF craft profile across your watched/rated films, Filmography Gaps (`Score ≥ 70`), and Country/Decade Blindspots.
- **Tonight Picker:** Deals 3 runtime-bounded, director-diverse unwatched films from your library with exact `"Finishes at HH:mm"` timestamps.
- **20 Bundled Canons:** Curated festival, award, and film-movement packs (Palme d'Or, Golden Lion, Golden Bear, Oscars, BAFTA, Sight & Sound, AFI, Criterion, New Waves, and more) plus drop-in JSON pack support.
- **Built-In MCP Server & Portable Backup:** Expose CineGraph tools to AI assistants over `stdio` (`cinegraph mcp`) or HTTP (`POST /mcp`), and export secret-free JSON backups or Letterboxd-compatible CSVs.

---

## Quick Start (Docker Compose)

```bash
git clone https://github.com/fine-ill-build-it/cinegraph.git
cd cinegraph
docker compose up -d
```

Open **`http://127.0.0.1:7424`** — the first-run **Setup Wizard** guides you through connecting TMDB, OMDb, Radarr/Scryer, and Jellyfin/Plex/Emby, then streams IMDb datasets and syncs your library and critics automatically.

> **Need Kubernetes, Proxmox LXC, Unraid, TrueNAS Scale, reverse-proxy configs (Traefik / Caddy / NPM), or native source builds?**
> See the dedicated **[Installation Guide (`INSTALL.md`)](INSTALL.md)**.

---

## Footprint & Privacy Posture

- **Single Native Binary:** Rust backend + embedded Vue 3 SPA + bundled SQLite WAL/FTS5 (no external DB container, no Node/Bun runtime in production).
- **Hardened Container by Default:** Non-root `uid=10001`, `read_only: true`, `cap_drop: [ALL]`, `no-new-privileges:true`, loopback-bound port, and built-in `cinegraph healthcheck`.
- **Zero Telemetry & Local-First:** All data stays in your local SQLite database. API keys are redacted in logs and excluded from all backups/exports.

---

## Documentation

- **[`INSTALL.md`](INSTALL.md)** — Docker Compose, Reverse Proxies, Docker CLI, Kubernetes/k3s, Proxmox LXC, Unraid, TrueNAS Scale, Native Binary, and MCP setup
- **[`docs/architecture.md`](docs/architecture.md)** — System architecture, SQLite schema, security boundaries, and HTTP/MCP interface contracts
- **[`CONTRIBUTING.md`](CONTRIBUTING.md)** — DCO sign-off, test/coverage & accessibility standards, fuzzing, and community data PRs
- **[`SECURITY.md`](SECURITY.md)** — Supported versions, disclosure timeline, hardening guidance, and private vulnerability reporting
- **[`GOVERNANCE.md`](GOVERNANCE.md)** — Maintainership model, decision-making, release cadence, and continuity plan
- **[`ROADMAP.md`](ROADMAP.md)** — 12-month roadmap and explicit non-goals
- **[`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md)** — Community standards (Contributor Covenant v2.1)
- **[`CHANGELOG.md`](CHANGELOG.md)** — Release history
- **[`config.example.toml`](config.example.toml)** — Full annotated configuration & environment variable reference

---

## Attribution

- CineGraph is conceptually inspired by **[Slidebean / Untangled](https://movies.slidebean.com)**'s project (`movies.slidebean.com`) for unified ratings, polarizing-film critic matching, and thread-based film discovery. All data ingestion in CineGraph is 100% independent and sends zero requests to Untangled.
- **TMDB:** This product uses the [TMDB API](https://www.themoviedb.org/) but is not endorsed or certified by TMDB.
- **IMDb:** Information courtesy of [IMDb](https://www.imdb.com) ([IMDb Non-Commercial Datasets](https://developer.imdb.com/non-commercial-datasets/)). Used for personal and non-commercial use only.
- **OMDb:** Supplemental critic/audience scores fetched directly using your own [OMDb API](https://www.omdbapi.com/) key.

---

## License

Released under the [MIT License](LICENSE).
