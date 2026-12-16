# Security Policy

CineGraph is engineered as a self-hosted homelab application with defense-in-depth defaults.

---

## Security Architecture & Guarantees

- **Zero Telemetry:** CineGraph makes no phone-home requests, collects no analytics, and sends zero traffic outside the services you explicitly configure (official IMDb datasets, TMDB, OMDb, your local `*arr`/media servers, and public critic RSS feeds).
- **Secrets Redaction & Isolation:**
  - All API keys and tokens use `SecretString` (redacted in `Debug` and `Display` output and never serialized in HTTP responses).
  - Portable backups (`GET /api/v1/export/backup.json`) and Letterboxd CSV exports read strictly from user tables and never access `AppConfig` or credentials.
  - Connector URL-swap protection blocks changing or clearing a connector's base URL while reusing an existing stored/environment API key, preventing credential exfiltration to a redirected endpoint.
- **CSRF & Origin Enforcement:**
  - Mutating requests (`POST`, `PUT`, `PATCH`, `DELETE`) enforce strict `Origin` and `Sec-Fetch-Site` validation matching scheme + exact `host:port` (fail-closed on malformed headers), with optional explicit `server.cors_allowed_origins`.
  - Bulk external mutations (`apply-profile`, `grab-batch`, `set-monitored`, `add-items`, `auto-pull`) default to fail-safe dry-run previews (`confirm: false`).
- **SSRF & Feed Hardening:**
  - Public critic RSS feeds and optional remote `transfers.json` sync validate URLs against private/loopback/link-local/metadata IP ranges, pin resolved DNS `SocketAddr`s to prevent DNS-rebinding TOCTOU, disable redirects (`Policy::none()`), and enforce a streaming 5 MiB size limit.
- **Injection & XSS Defenses:**
  - Every SQL query is parameterized; FTS5 search queries are tokenized and sanitized.
  - CSV exports neutralize OWASP CWE-1236 spreadsheet formula prefixes (`=`, `+`, `-`, `@`, `\t`, `\r`, and whitespace-prefixed variants).
  - Strict Content-Security-Policy (`script-src 'self'`, zero inline scripts) with `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, and `Referrer-Policy: no-referrer`.
- **Hardened Container Defaults:**
  - Runs as unprivileged `uid=10001:10001` with a read-only binary (`0555`), no Node/Bun/curl/apt in the runtime layer, `read_only: true`, `cap_drop: [ALL]`, `no-new-privileges:true`, and loopback-bound `127.0.0.1:7424` by default.

---

## Network Exposure Guidance

CineGraph does not ship a built-in login screen. Keep it bound to `127.0.0.1` or a private VPN/Tailscale network, or place it behind an authenticated reverse proxy (Authelia, Authentik, Tinyauth, or Basic Auth) before exposing it externally.

---

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, use **GitHub Private Vulnerability Reporting** on [`fine-ill-build-it/cinegraph`](https://github.com/fine-ill-build-it/cinegraph/security/advisories/new) with:
- A clear description of the issue and affected endpoint/component
- Steps to reproduce or a minimal proof of concept
- Any suggested fix or mitigation

Reports are acknowledged promptly and patched before public disclosure.
