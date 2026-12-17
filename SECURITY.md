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
  - Strict Content-Security-Policy (`script-src 'self'`, zero inline scripts) with `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, and `Referrer-Policy: no-referrer`.
- **Continuous Fuzzing & Static Verification:**
  - Untrusted-input parsers (public critic RSS/XML/YAML, FTS5 query sanitizer, streaming IMDb TSV, and filename/edition/HDR/Atmos/CSV tokenizers) are continuously fuzzed via `cargo-fuzz` (`libfuzzer-sys`) on a weekly schedule.
  - Every push and pull request runs CodeQL SAST (Rust, TypeScript, GitHub Actions), `cargo-deny` (RustSec advisories + license/source policy), `bun audit`, Checkov IaC analysis, Trivy filesystem and container image scans, and OpenSSF Scorecard.
  - Official releases ship with CycloneDX & SPDX SBOMs, `SHA256SUMS.txt`, and Sigstore build provenance attestations.

---

## Secure Deployment & Hardening Guidance

CineGraph intentionally **does not ship a built-in login screen** because it is designed for single-user or trusted household homelabs where authentication is centralized at the network boundary. When deploying CineGraph:

1. **Keep Loopback or Private Network Binding:** Bind the host port to `127.0.0.1:7424` (default in `docker-compose.yml`) or expose only over WireGuard / Tailscale.
2. **Enforce Reverse-Proxy Auth Before Remote Exposure:** If publishing over HTTPS on a domain, place CineGraph behind an authenticating reverse proxy (Authelia, Authentik, Tinyauth, Cloudflare Access, or HTTP Basic Auth) with TLS enabled.
3. **Restrict Allowed Origins:** When accessed through a reverse proxy on a custom domain, set `CINEGRAPH_CORS_ALLOWED_ORIGINS=https://cinegraph.example.com` (never `*`).
4. **Lock Down Config & Volume Permissions:** Keep `config.toml` at mode `0600` (owned by UID `10001` in containers, or the dedicated `cinegraph` service user on native installs) and prefer environment variables or secret mounts over world-readable files.
5. **Preserve Container Hardening Flags:** Run the `gcr.io/distroless/cc-debian13:nonroot` image as `uid=10001:10001` with `read_only: true`, `cap_drop: [ALL]`, `no-new-privileges:true`, and a `noexec,nosuid,nodev` `/tmp` tmpfs mount.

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
