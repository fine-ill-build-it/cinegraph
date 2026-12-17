# CineGraph Architecture & Interface Reference

CineGraph is a self-hosted, single-binary movie discovery, multi-source rating aggregation, critic-calibration, transfer-auditing, and library-intelligence companion for **Radarr**, **Scryer**, **Jellyfin**, **Plex**, and **Emby**.

---

## 1. System Architecture

```text
┌──────────────────────────────────────────────────────────────────────────┐
│                         Single Native Rust Binary                        │
│  ┌──────────────────────┐   ┌─────────────────────────────────────────┐  │
│  │ Embedded Vue 3 SPA   │   │ Axum HTTP Server (:7424)                │  │
│  │ (rust-embed, static) │◄──┤ • REST API (/api/v1/*)                  │  │
│  └──────────────────────┘   │ • Job Progress SSE (/api/v1/jobs/stream)│  │
│                             │ • MCP Endpoint (POST /mcp & CLI stdio)  │  │
│                             └────────────────────┬────────────────────┘  │
│                                                  │                       │
│  ┌───────────────────────────────────────────────▼────────────────────┐  │
│  │ Deterministic Engines (Zero Runtime AI/LLM)                        │  │
│  │ • Scoring (Bayesian shrinkage)  • Calibration (Z-score Pearson)    │  │
│  │ • 6-Edge Pull-the-Thread Graph  • Taste Genome (TF-IDF)            │  │
│  │ • Tonight Picker                • Transfer & Edition Auditor       │  │
│  └──────────────────────────┬──────────────────────┬──────────────────┘  │
│                             │                      │                     │
│  ┌──────────────────────────▼──────────┐  ┌────────▼──────────────────┐  │
│  │ SQLite WAL + FTS5 (rusqlite bundled)│  │ Background Sync & Ingest  │  │
│  │ + Generational Lock-Free Cache      │  │ • IMDb daily .tsv.gz      │  │
│  └─────────────────────────────────────┘  │ • TMDB v3 / OMDb enricher │  │
│                                           │ • 38 Built-in Critic RSS  │  │
│                                           │ • *arr / Media Connectors │  │
│                                           └───────────────────────────┘  │
└──────────────────────────────────────────────────────────────────────────┘
```

### Core Components
- **HTTP & Static SPA (`src/lib.rs`, `src/main.rs`, `src/api/`):** Axum serves the REST API under `/api/v1/`, real-time job progress over Server-Sent Events (`/api/v1/jobs/stream`), MCP over `/mcp`, and the compiled Vue 3 + Tailwind CSS v4 frontend embedded via `rust-embed` (no Node/Bun runtime in production).
- **Database & Cache (`src/db/`):** Bundled SQLite (`rusqlite` with `WAL` mode, `synchronous=NORMAL`, `FTS5`, and covering/partial indexes in `migrations/001_init.sql`). All synchronous SQLite work runs inside `tokio::task::spawn_blocking`. An in-memory generational cache (`src/db/cache.rs`) caches hot catalog/genome/franchise/audit views and invalidates automatically on writes.
- **Deterministic Engines (`src/engine/`):**
  - `scoring.rs`: Bayesian vote-shrinkage composite scoring (`0–100`) across IMDb, TMDB, Rotten Tomatoes, and Metacritic with audience-vs-critic weights and a serendipity dial.
  - `calibration.rs`: Per-movie critic polarization (`0.6·σ + 0.4·IQR`), watched-first active-learning selection, Z-score Pearson shrinkage (`w = r · n/(n+5)`), and Following/Auto-Pull evaluation.
  - `thread.rs`: 6-edge film graph (`director`, `cinematographer`, `composer`, `writer_cast`, `dna`, `critic_coendorsement`) with diversity caps and optional 2-hop traversal.
  - `genome.rs` & `tonight.rs`: TF-IDF Taste Genome, Filmography Gaps, Country/Decade Blindspots, and runtime-bounded director-diverse Tonight picks.
  - `transfers.rs`: Deterministic Transfer & Edition Auditor (`4K Reference`, `Botched 4K`, `No Official 4K`, `1080p Space-Saver`, `Non-HD`, mandatory cuts, runtime verification, HDR/Atmos/original audio checks, Disk Hogs, and Sync Drift).
- **Connectors & Ingest (`src/connectors/`, `src/ingest/`):** Unified `ArrClient` trait (Radarr REST v3, Scryer GraphQL), media server connectors (Jellyfin, Plex, Emby), streaming IMDb `.tsv.gz` loader, rate-limited TMDB/OMDb enrichers, and SSRF-hardened public critic RSS/XML/YAML ingestor.

---

## 2. Database Schema Overview

Defined in [`migrations/001_init.sql`](../migrations/001_init.sql):
- **`movies` & `movies_fts`:** Core catalog (`imdb_id` PK), multi-source ratings, TMDB metadata/collection fields, critic polarization stats, and FTS5 index synced by `rowid`.
- **`people`, `movie_credits`, `movie_keywords`, `movie_tmdb_links`:** Typed crew/cast, keywords, and TMDB recommendation edges powering Pull-the-Thread, Taste Genome, and Person pages.
- **`library_state` & `library_events`:** Ownership, monitoring, active downloads, home-release availability, exact downloaded quality (`quality_name`, `quality_rank`, `hdr_format`, `audio_format`, `audio_languages`, `subtitle_languages`), file edition/runtime/size, Radarr/Scryer profile metadata, media-server watched/favorites/tags, and Silent-Upgrade Watchdog history.
- **`critics`, `critic_reviews`, `user_ratings`, `user_critic_prefs`, `auto_pull_rules`:** Critic matrix, calibration votes, follow/mute state, and Auto-Pull rules.
- **`transfer_guides`, `saved_views`, `genome_overrides`, `jellyfin_collection_syncs`, `app_meta`:** Curated/local transfer verdicts, custom views, taste overrides, two-way Jellyfin collection sync mappings, and runtime metadata.

---

## 3. Security & Threat Model Boundaries

- **Trust Boundary:** CineGraph assumes a trusted homelab operator on loopback (`127.0.0.1:7424`), private VPN/Tailscale, or behind an authenticating reverse proxy (see [`SECURITY.md`](../SECURITY.md)).
- **CSRF & Origin Enforcement:** Mutating HTTP methods enforce strict `Origin` / `Sec-Fetch-Site` validation matching scheme + exact `host:port`, fail-closed on malformed headers, with optional allowlist via `CINEGRAPH_CORS_ALLOWED_ORIGINS`.
- **SSRF & Untrusted Feeds:** Public critic RSS feeds and optional remote `transfers.json` sync reject private/loopback/link-local/metadata IPs, pin resolved `SocketAddr`s to prevent DNS-rebinding TOCTOU, disable HTTP redirects, and cap responses at 5 MiB.
- **Secrets Isolation:** All API keys/tokens use `SecretString` (redacted in `Debug`/`Display`, never returned over HTTP or in exports). Changing a connector's base URL while reusing a stored secret is rejected to prevent credential exfiltration.
- **Fail-Safe External Writes:** Bulk external actions (`grab-batch`, `apply-profile`, `set-monitored`, `add-items`, `autopull/run`) default to non-mutating dry-run previews (`confirm: false` / `dry_run: true`).
- **Hardened Container:** Distroless `gcr.io/distroless/cc-debian13:nonroot`, UID `10001:10001`, read-only root filesystem, `cap_drop: [ALL]`, `no-new-privileges:true`, zero shell or package manager.

---

## 4. Public HTTP & MCP Interfaces

### HTTP REST & SSE API (`/api/v1/*`)
- **Health & Setup:** `GET /healthz`, `GET /api/v1/health`, `GET /api/v1/status`, `GET /api/v1/setup/status`, `POST /api/v1/setup/config`, `POST /api/v1/setup/complete`, `POST /api/v1/connectors/test`, `GET /api/v1/connectors/radarr/options`
- **Discover & Views:** `GET /api/v1/movies`, `GET /api/v1/movies/{imdb_id}`, `GET /api/v1/genres`, `GET|POST /api/v1/views`, `DELETE /api/v1/views/{id}`
- **Library, Transfers & Actions:** `GET /api/v1/library/browse`, `GET /api/v1/library/events`, `GET /api/v1/transfers`, `GET /api/v1/transfers/{imdb_id}`, `GET /api/v1/transfers/audit`, `POST /api/v1/transfers/sync`, `POST /api/v1/actions/{grab,grab-batch,apply-profile,set-monitored,search-missing,rescan-movies,grab-release}`, `GET /api/v1/actions/releases`
- **Threads, People, Taste, Tonight, Canons, Franchises:** `GET /api/v1/thread/{imdb_id}`, `GET /api/v1/people/{tmdb_id}`, `GET /api/v1/franchises/incomplete`, `GET /api/v1/genome`, `PUT /api/v1/genome/overrides`, `DELETE /api/v1/genome/overrides/{feature_key}`, `GET /api/v1/tonight`, `GET /api/v1/canons`, `GET /api/v1/canons/{pack_id}`
- **Calibrate, Critics, Following & Auto-Pull:** `GET /api/v1/calibrate/{next,critics,outliers}`, `POST /api/v1/calibrate/{rate,skip,import-jellyfin,import-letterboxd}`, `POST /api/v1/calibrate/critics/{critic_id}/mute`, `GET /api/v1/following`, `POST /api/v1/critics/import`, `GET /api/v1/critics/registry`, `POST /api/v1/critics/registry/toggle`, `GET|POST /api/v1/autopull/rules`, `DELETE /api/v1/autopull/rules/{id}`, `POST /api/v1/autopull/run`
- **Sync, Collections, Export & SSE:** `POST /api/v1/sync/{imdb,library,enrich,critics}`, `GET|PUT /api/v1/collections/jellyfin`, `GET /api/v1/collections/jellyfin/remote`, `POST /api/v1/collections/jellyfin/{import,sync-all,add-items}`, `DELETE /api/v1/collections/jellyfin/{id}`, `POST /api/v1/collections/jellyfin/{id}/sync`, `GET /api/v1/export/{backup.json,letterboxd.csv}`, `GET /api/v1/jobs/stream`

### MCP Interface (`stdio` & HTTP)
- **Transports:** `cinegraph mcp` (`stdio` JSON-RPC 2.0) and `POST /mcp` (HTTP JSON-RPC 2.0).
- **Tools:** `search_movies`, `get_movie_detail`, `pull_the_thread`, `get_library_gaps`, `get_matched_critics`, `get_following_picks`, `get_taste_genome`, `pick_tonight`, `list_canons`, `get_canon_gaps`, `get_transfer_guide`, `audit_library_transfers`, and `grab_movie`.
