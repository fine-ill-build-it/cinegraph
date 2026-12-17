# CineGraph Roadmap (2026–2027)

This roadmap outlines what CineGraph intends to build—and explicitly intends **not** to build—over the next 12 months.

---

## Planned Priorities (Next 12 Months)

### 1. Community Transfer & Edition Guide Expansion (`data/transfers.json`)
- Expand curated, source-backed 4K / Dolby Vision / Atmos / IMAX / 3D / definitive-cut / botched-4K entries beyond the initial 461 titles via community pull requests.
- Add optional community JSON feed presets and richer edition/audio-track heuristics for international releases and multi-cut discs.

### 2. Connector Depth & Live Scryer Integration
- Complete live end-to-end validation and parity testing against **Scryer**'s GraphQL API as Scryer stabilizes (including quality profile mapping, active queue states, and targeted edition/release filtering).
- Expand **Plex** and **Emby** collection-sync and multi-library support alongside the existing two-way **Jellyfin** Smart Collections engine.

### 3. Discovery & Calibration Refinements
- Continue refining the deterministic **Pull-the-Thread** 6-edge graph, **Taste Genome** IDF weighting, and **Critic Polarization Matrix** with additional public scored critic RSS feeds.
- Expand **Cinema Canons** (`canons/*.json`) with additional international festival winners, regional movements, and user-shareable drop-in canon packs.

### 4. Packaging, Accessibility & Supply-Chain Hardening
- Maintain **OpenSSF Best Practices Silver**, `>= 80%` automated line coverage, weekly `cargo-fuzz` continuous fuzzing, 0 High/Critical container CVEs on Distroless Debian 13, and reproducible multi-arch (`linux/amd64`, `linux/arm64`) Sigstore-attested releases.
- Keep tightening WCAG AA/AAA accessibility, keyboard navigation, and mobile ergonomics across every view.

---

## Explicit Non-Goals (What CineGraph Will NOT Do)

- **No Runtime AI / LLM Dependency:** All rankings, critic matching, taste signals, graph traversals, and library audits remain 100% deterministic, inspectable math on local SQLite.
- **No Built-In Downloader, Indexer, or Piracy Logic:** CineGraph never searches trackers/indexers, downloads media, or replaces Radarr/Scryer/Prowlarr/qBittorrent/SABnzbd.
- **No Telemetry, Accounts, or Cloud Sync:** Zero phone-home requests, zero SaaS lock-in, and zero external database containers required.
- **No Built-In Multi-Tenant Auth Layer:** Authentication belongs at the homelab reverse-proxy/VPN boundary (Authelia, Authentik, Tinyauth, Tailscale/WireGuard), keeping CineGraph minimal and single-binary.
