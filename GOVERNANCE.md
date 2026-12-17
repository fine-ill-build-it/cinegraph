# Project Governance

CineGraph is an open-source, self-hosted movie discovery and library intelligence project maintained under the [MIT License](LICENSE).

---

## Governance Model

CineGraph follows a **solo lead maintainer (Benevolent Dictator for Life / BDFL)** governance model:

- **Lead Maintainer:** Milan Lončar (`@fine-ill-build-it`)

All design discussions, bug reports, security disclosures, and roadmap decisions are tracked transparently in this repository on GitHub.

---

## Roles & Responsibilities

### Maintainer
- Sets technical direction, scope boundaries (deterministic algorithms, zero telemetry, single native binary, no runtime AI/LLM dependencies), and architectural standards.
- Reviews and merges pull requests after all required CI, security, formatting, and test-coverage gates pass.
- Triages issues, coordinates private vulnerability disclosures under [`SECURITY.md`](SECURITY.md), and signs/publishes official releases.
- Enforces the [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md).

### Contributors
- Anyone submitting pull requests, bug reports, Transfer & Edition Guide entries, Canon packs, critic RSS feeds, documentation improvements, or code reviews.
- Contributors certify their right to contribute via the Developer Certificate of Origin (DCO 1.1) using `git commit -s` (see [`CONTRIBUTING.md`](CONTRIBUTING.md)).

---

## Decision-Making Process

- **Small fixes & data updates** (bug fixes, verified entries in `data/transfers.json`, `canons/*.json`, `data/critics_registry.json`, docs): submitted directly via pull request and merged once CI checks and maintainer review pass.
- **Architectural or behavioral changes** (new connectors, schema changes, scoring/engine modifications, new UI views): open a GitHub Issue first to align on design, determinism, and security boundaries before implementation.
- **Disagreements:** Discussion aims for technical consensus grounded in first-principles engineering and user safety; the lead maintainer makes the final call when consensus cannot be reached.

---

## Release Cadence

- CineGraph follows [Semantic Versioning](https://semver.org/) (`vMAJOR.MINOR.PATCH`).
- Patch releases (`0.1.x`) ship as needed for bug fixes, security updates, and curated transfer/canon data refreshes.
- Every release tag (`v*`) triggers automated multi-arch (`linux/amd64`, `linux/arm64`) hardened Distroless container builds to GHCR, native Linux release tarballs, CycloneDX & SPDX SBOMs, `SHA256SUMS.txt`, and Sigstore build provenance attestations.

---

## Continuity & Stewardship Plan

- All source code, schemas, and community datasets are licensed under the permissive [MIT License](LICENSE), allowing anyone to fork and continue maintenance without restriction.
- Consistent, trusted contributors who demonstrate strong stewardship of code quality, security, and community norms may be invited by the lead maintainer to become co-maintainers with triage or merge privileges.
- If the lead maintainer becomes unable to maintain the project for an extended period, maintainership may be transferred to an active co-maintainer or trusted community volunteer.
