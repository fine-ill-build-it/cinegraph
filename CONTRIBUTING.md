# Contributing to CineGraph

Contributions are welcome — from verified Transfer & Edition Guide entries and festival Canon packs to backend performance improvements and frontend polish.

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

### Verification Before Opening a PR

Run the full lint and test suite (or `./scripts/lint.sh`):

```bash
cargo clippy --all-targets -- -D warnings
cargo test
cd frontend && bun run typecheck && bun run build
sh -n scripts/*.sh
```

### Engineering Standards
- **Deterministic Algorithms Only:** Scoring, critic matching, Taste Genome, Tonight Picker, Pull-the-Thread, and Transfer Auditing must remain 100% deterministic math/rules with unit tests.
- **No Blocking I/O on Async Workers:** Wrap all synchronous SQLite (`rusqlite`) and heavy CPU work in `tokio::task::spawn_blocking`.
- **Secrets Safety:** Wrap all API keys/tokens in `SecretString`; never log, serialize to API responses, or include secrets in exports.
- **POSIX Shell Scripts:** Keep helper scripts under `scripts/` pure POSIX `.sh`.
