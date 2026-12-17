# Security Policy

CineGraph is engineered as a self-hosted homelab application with defense-in-depth defaults.

---

## Supported Versions

Security fixes are released on the latest minor release line:

| Version | Supported |
| --- | --- |
| `0.1.x` (latest) | Yes |
| `< 0.1.0` | No |

---

## Security Architecture & Guarantees

- **Zero Telemetry:** CineGraph makes no phone-home requests, collects no analytics, and sends zero traffic outside the services you explicitly configure (official IMDb datasets, TMDB, OMDb, your local `*arr`/media servers, and public critic RSS feeds).
- **Secrets Redaction & Isolation:**
  - All API keys and tokens use `SecretString` (redacted in `Debug` and `Display` output and never serialized in HTTP responses).
  - Portable backups (`GET /api/v1/export/backup.json`) and Letterboxd CSV exports read strictly from user tables and never access `AppConfig` or credentials.
  - Connector URL-swap protection blocks changing or clearing a connector's base URL while reusing an existing stored/environment API key, preventing credential exfiltration to a redirected endpoint.
- **CSRF & Origin Enforcement:**
  - Mutating requests (`POST`, `PUT`, `PATCH`, `DELETE`) enforce strict `Origin` and `Sec-Fetch-Site` validation matching scheme + exact `host:port` (fail-closed on malformed headers), with optional explicit `server.cors_allowed_origins` (`CINEGRAPH_CORS_ALLOWED_ORIGINS`).
  - Bulk external mutations (`apply-profile`, `grab-batch`, `set-monitored`, `add-items`, `auto-pull`) default to fail-safe dry-run previews (`confirm: false`).
- **SSRF & Feed Hardening:**
  - Public critic RSS feeds and optional remote `transfers.json` sync validate URLs against private/loopback/link-local/metadata IP ranges, pin resolved DNS `SocketAddr`s to prevent DNS-rebinding TOCTOU, disable redirects (`Policy::none()`), and enforce a streaming 5 MiB size limit.
- **Injection & XSS Defenses:**
  - Every SQL query is parameterized; FTS5 search queries are tokenized and sanitized.
  - CSV exports neutralize OWASP CWE-1236 spreadsheet formula prefixes (`=`, `+`, `-`, `@`, `\t`, `\r`, and whitespace-prefixed variants).
  - Strict Content-Security-Policy (`script-src 'self'`, zero inline scripts) with `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, `Cross-Origin-Opener-Policy: same-origin`, `Cross-Origin-Resource-Policy: same-origin`, and `Permissions-Policy: camera=(), microphone=(), geolocation=(), payment=(), usb=()`.
- **Compiler, Binary & Reproducible Release Hardening:**
  - `#![forbid(unsafe_code)]` enforced at compile time in both `src/lib.rs` and `src/main.rs`.
  - Release binaries enable `overflow-checks = true` under `[profile.release]` to prevent silent integer wraparound.
  - Linux release ELF binaries (both Docker image and GitHub Release tarballs) compile with Full RELRO and PIE (`RUSTFLAGS="-C relocation-model=pic -C link-arg=-Wl,-z,relro,-z,now"`).
  - Official release tarballs are deterministically packaged using `SOURCE_DATE_EPOCH`, sorted paths, normalized `0:0` ownership, and `gzip -n`, accompanied by CycloneDX & SPDX SBOMs, `SHA256SUMS.txt`, and Sigstore build provenance attestations.
- **Continuous Fuzzing & Static Verification:**
  - Untrusted-input parsers (public critic RSS/XML/YAML, FTS5 query sanitizer, streaming IMDb TSV, and filename/edition/HDR/Atmos/CSV tokenizers) are continuously fuzzed via `cargo-fuzz` (`libfuzzer-sys`) on a weekly schedule.
  - Every push and pull request runs CodeQL SAST (Rust, TypeScript, GitHub Actions), `cargo-deny` (RustSec advisories + license/source policy), `bun audit`, Checkov IaC analysis, Trivy filesystem and container image scans, OpenSSF Scorecard, and `cargo-llvm-cov` enforcing **≥ 90% Rust line coverage and ≥ 80% region coverage**.

---

## Secure Deployment & Hardening Guidance

CineGraph intentionally **does not ship a built-in login screen** because it is designed for single-user or trusted household homelabs where authentication is centralized at the network boundary. When deploying CineGraph:

1. **Keep Loopback or Private Network Binding:** Bind the host port to `127.0.0.1:7424` (default in `docker-compose.yml`) or expose only over WireGuard / Tailscale.
2. **Enforce Reverse-Proxy Auth Before Remote Exposure:** If publishing over HTTPS on a domain, place CineGraph behind an authenticating reverse proxy (Authelia, Authentik, Tinyauth, Cloudflare Access, or HTTP Basic Auth) with TLS enabled.
3. **Restrict Allowed Origins:** When accessed through a reverse proxy on a custom domain, set `CINEGRAPH_CORS_ALLOWED_ORIGINS=https://cinegraph.example.com` (never `*`).
4. **Lock Down Config & Volume Permissions:** Keep `config.toml` at mode `0600` (owned by UID `10001` in containers, or the dedicated `cinegraph` service user on native installs) and prefer environment variables or secret mounts over world-readable files.
5. **Preserve Container Hardening Flags:** Run the `gcr.io/distroless/cc-debian13:nonroot` image as `uid=10001:10001` with `read_only: true`, `cap_drop: [ALL]`, `no-new-privileges:true`, and a `noexec,nosuid,nodev` `/tmp` tmpfs mount.

---

## Security Assurance Case

### Threat Model
- **Assets Protected:** User API keys/tokens (TMDB, OMDb, Radarr/Scryer, Jellyfin/Plex/Emby), local media library state and Radarr/Jellyfin write actions, and local SQLite database integrity.
- **Threat Actors:**
  1. Malicious or compromised remote HTTP endpoints (public critic RSS feeds, optional remote `transfers.json` URLs, external metadata responses) supplying crafted XML/JSON/TSV payloads, oversized bodies, redirect loops, or DNS-rebinding targets.
  2. Malicious browser tabs on the user's machine attempting cross-site request forgery (CSRF) or DNS-rebinding against localhost (`127.0.0.1:7424`).
  3. Untrusted media filenames/metadata attempting SQL injection, FTS5 syntax injection, XSS, or CSV spreadsheet formula injection.

### Trust Boundaries
1. **Browser ↔ Axum HTTP/MCP Server:** Untrusted `Origin` / `Sec-Fetch-Site` headers on every state-changing request (`POST`, `PUT`, `PATCH`, `DELETE`); strict CSP and security headers on every response.
2. **CineGraph ↔ Public Internet (IMDb, TMDB, OMDb, RSS feeds, remote transfer JSON):** Treated strictly as untrusted foreign bytes with size caps, strict HTTPS/TLS (`rustls` + `webpki-roots`), SSRF private-IP blocking + pinned DNS `SocketAddr`s, and disabled redirects.
3. **CineGraph ↔ Local `*arr` / Media Servers:** Explicitly user-configured endpoints; URL-swap protection prevents redirecting stored API keys to a different origin, and bulk mutations default to dry-run (`confirm: false`).
4. **Runtime Container ↔ Host OS:** Enforced via unprivileged UID `10001:10001`, read-only Distroless Debian 13 rootfs, `cap_drop: [ALL]`, `no-new-privileges:true`, and loopback host binding by default.

### Secure Design Principles Applied
- **Least Privilege & Economy of Mechanism:** Single memory-safe Rust binary (`#![forbid(unsafe_code)]` in `src/lib.rs` and `src/main.rs`, `overflow-checks = true` in release, Full RELRO + PIE on Linux ELF), Distroless runtime with zero shell/`apt`/`curl`, non-root UID `10001`, read-only rootfs, and minimal scoped CI `GITHUB_TOKEN` permissions (`permissions: {}` top-level).
- **Fail-Safe Defaults:** Loopback-only host binding, dry-run defaults on bulk external writes, fail-closed `Origin`/`Sec-Fetch-Site` verification, and environment-variable secret separation (env-injected keys are never written back into `config.toml`).
- **Complete Mediation & Defense in Depth:** Parameterized SQLite queries, FTS5 query sanitization, `SecretString` redaction across logs/exports, and verified container/SBOM supply-chain attestations.

### Common Implementation Weaknesses Countered
- **Memory Safety & Integer Overflow (CWE-119/125/190/416/787):** Compile-time `#![forbid(unsafe_code)]` across `src/lib.rs` and `src/main.rs`, release `overflow-checks = true`, and Linux ELF Full RELRO + PIE (`-C relocation-model=pic -C link-arg=-Wl,-z,relro,-z,now`).
- **SQL & FTS Injection (CWE-89):** Parameterized `rusqlite` bindings everywhere + tokenized FTS5 query sanitizer (continuously fuzzed via `fuzz/fuzz_targets/fts_sanitizer.rs`).
- **XSS, Clickjacking & Cross-Origin Isolation (CWE-79/1021):** Vue auto-escaping, strict `Content-Security-Policy` (`script-src 'self'`, `frame-ancestors 'none'`), `X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff`, `Cross-Origin-Opener-Policy: same-origin`, `Cross-Origin-Resource-Policy: same-origin`, and `Permissions-Policy`.
- **CSRF (CWE-352):** Fail-closed `Origin` + `Sec-Fetch-Site` middleware on all mutating routes.
- **SSRF & DNS Rebinding (CWE-918):** Private/loopback/link-local/metadata/NAT64 IP blocklist, DNS resolution pinning, `Policy::none()` redirects, and 5 MiB streaming caps.
- **CSV Formula Injection (CWE-1236):** Prefix neutralization in Letterboxd CSV exports (fuzzed via `fuzz/fuzz_targets/media_tokens.rs`).
- **Supply-Chain & Dependency Risks:** 40-char SHA-pinned GitHub Actions, multi-arch `@sha256:` pinned `Dockerfile` base images, `cargo-deny`, `cargo audit`, `bun audit`, Trivy 0-CVE container gate, CodeQL SAST, Checkov IaC, and weekly grouped Dependabot.

---

## Verifying Release Signatures & Attestations

Every tagged release (`v*`) publishes `SHA256SUMS.txt`, CycloneDX & SPDX SBOMs, and **Sigstore Build Provenance Attestations** signed via GitHub's OIDC identity (no long-lived private signing keys stored on disk):

```bash
# Verify a downloaded release tarball or SBOM (requires GitHub CLI `gh`)
gh attestation verify cinegraph-x86_64-unknown-linux-gnu.tar.gz --repo fine-ill-build-it/cinegraph

# Verify checksums
sha256sum -c SHA256SUMS.txt

# Verify the multi-arch GHCR container image
gh attestation verify oci://ghcr.io/fine-ill-build-it/cinegraph:latest --repo fine-ill-build-it/cinegraph
```

---

## Reporting a Vulnerability & Disclosure Timeline

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, submit a confidential report through **GitHub Private Vulnerability Reporting** on [`fine-ill-build-it/cinegraph`](https://github.com/fine-ill-build-it/cinegraph/security/advisories/new) with:
- A clear description of the issue and affected endpoint/component
- Steps to reproduce or a minimal proof of concept
- Any suggested fix or mitigation

### Response & Disclosure SLA
- **Acknowledgment:** Within **72 hours** (and always within 14 days).
- **Triage & Remediation:** Confirmed vulnerabilities are prioritized for a coordinated patch release on the active `0.1.x` branch; complex fixes target remediation within 30 days.
- **Coordinated Disclosure:** Once a patched release is published, a GitHub Security Advisory is published with CVE identifier(s) where applicable, and the fix and CVE reference are documented in [`CHANGELOG.md`](CHANGELOG.md).
