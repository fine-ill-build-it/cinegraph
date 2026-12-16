# Installing CineGraph

CineGraph runs as a single self-contained native binary or minimal hardened container with zero external database dependencies.

- **Default Port:** `7878` *(Note: Radarr also defaults to `7878`. If running on the same host without separate IPs, map a different host port such as `7979:7878` or set `CINEGRAPH_PORT=7979`.)*
- **Persistent Paths:**
  - `/app/data` — SQLite database (`cinegraph.db`, WAL/SHM)
  - `/app/config` — `config.toml` and optional `transfers.local.json`
  - `/app/canons` — optional drop-in custom JSON canon packs (read-only)
- **Container UID/GID:** `10001:10001` (unprivileged)

---

## 1. Docker Compose (Recommended)

Save the following as `docker-compose.yml` (or use the repository's [`docker-compose.yml`](docker-compose.yml)):

```yaml
services:
  cinegraph:
    image: ghcr.io/fine-ill-build-it/cinegraph:latest
    # Uncomment to build locally from source:
    # build: .
    container_name: cinegraph
    restart: unless-stopped
    read_only: true
    security_opt:
      - no-new-privileges:true
    cap_drop:
      - ALL
    tmpfs:
      - /tmp:size=64m,noexec,nosuid,nodev
    ports:
      # Bound to loopback by default; place behind a reverse proxy with auth for remote access.
      - "127.0.0.1:7878:7878"
    environment:
      CINEGRAPH_HOST: "0.0.0.0"
      CINEGRAPH_PORT: "7878"
      CINEGRAPH_DB_PATH: "/app/data/cinegraph.db"
      CINEGRAPH_CONFIG: "/app/config/config.toml"
      CINEGRAPH_CANONS_DIR: "/app/canons"
      RUST_LOG: "cinegraph=info"
    volumes:
      # Named volumes automatically inherit UID/GID 10001:10001.
      # For host bind mounts, run `chown -R 10001:10001 ./data ./config` first.
      - cinegraph_data:/app/data
      - cinegraph_config:/app/config
      # Optional drop-in custom canon packs:
      # - ./my-canons:/app/canons:ro

volumes:
  cinegraph_data:
  cinegraph_config:
```

Start and verify:

```bash
docker compose up -d
docker compose ps
```

### Reverse Proxy Examples

CineGraph has no built-in user login layer by design — when exposing it beyond `127.0.0.1` or your LAN, protect it with your reverse proxy's auth middleware (Authelia, Authentik, Tinyauth, Basic Auth, or Tailscale/WireGuard). Make sure Server-Sent Events (`/api/v1/jobs/stream`) are not buffered.

#### Traefik v3 (Docker Labels)

```yaml
    labels:
      - "traefik.enable=true"
      - "traefik.http.routers.cinegraph.rule=Host(`cinegraph.example.com`)"
      - "traefik.http.routers.cinegraph.entrypoints=websecure"
      - "traefik.http.routers.cinegraph.tls.certresolver=letsencrypt"
      - "traefik.http.routers.cinegraph.middlewares=authelia@docker"
      - "traefik.http.services.cinegraph.loadbalancer.server.port=7878"
      - "traefik.http.services.cinegraph.loadbalancer.responseforwarding.flushinterval=100ms"
```

#### Caddy

```caddyfile
cinegraph.example.com {
    reverse_proxy 127.0.0.1:7878 {
        flush_interval -1
    }
}
```

#### Nginx Proxy Manager / Nginx

In NPM, enable **Websockets Support** and add the following under **Advanced → Custom Nginx Configuration** so live SSE job updates stream immediately:

```nginx
location /api/v1/jobs/stream {
    proxy_pass http://cinegraph:7878;
    proxy_http_version 1.1;
    proxy_set_header Host $http_host;
    proxy_set_header Connection "";
    proxy_buffering off;
    proxy_cache off;
    proxy_read_timeout 3600s;
}
```

---

## 2. Docker CLI (`docker run`)

*Uses the prebuilt multi-arch GHCR image (`linux/amd64`, `linux/arm64`). To build locally from source instead, run `docker build -t ghcr.io/fine-ill-build-it/cinegraph:latest .` first.*

```bash
docker volume create cinegraph_data
docker volume create cinegraph_config

docker run -d \
  --name cinegraph \
  --restart unless-stopped \
  --read-only \
  --cap-drop=ALL \
  --security-opt no-new-privileges:true \
  --tmpfs /tmp:size=64m,noexec,nosuid,nodev \
  -p 127.0.0.1:7878:7878 \
  -v cinegraph_data:/app/data \
  -v cinegraph_config:/app/config \
  -e RUST_LOG=cinegraph=info \
  ghcr.io/fine-ill-build-it/cinegraph:latest
```

Verify container health:

```bash
docker exec cinegraph /usr/local/bin/cinegraph healthcheck
```

---

## 3. Kubernetes / k3s

Complete hardened manifest (`Deployment`, `PersistentVolumeClaim`, `Service`, and `Ingress`) running with `readOnlyRootFilesystem: true`, `runAsUser: 10001`, and `drop: ["ALL"]`:

```yaml
apiVersion: v1
kind: Namespace
metadata:
  name: cinegraph
---
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: cinegraph-data
  namespace: cinegraph
spec:
  accessModes: [ReadWriteOnce]
  resources:
    requests:
      storage: 2Gi
---
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: cinegraph-config
  namespace: cinegraph
spec:
  accessModes: [ReadWriteOnce]
  resources:
    requests:
      storage: 128Mi
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: cinegraph
  namespace: cinegraph
spec:
  replicas: 1
  strategy:
    type: Recreate # SQLite WAL requires single writer
  selector:
    matchLabels:
      app: cinegraph
  template:
    metadata:
      labels:
        app: cinegraph
    spec:
      automountServiceAccountToken: false
      securityContext:
        runAsNonRoot: true
        runAsUser: 10001
        runAsGroup: 10001
        fsGroup: 10001
        seccompProfile:
          type: RuntimeDefault
      containers:
        - name: cinegraph
          image: ghcr.io/fine-ill-build-it/cinegraph:latest
          imagePullPolicy: IfNotPresent
          ports:
            - name: http
              containerPort: 7878
          env:
            - name: CINEGRAPH_HOST
              value: "0.0.0.0"
            - name: CINEGRAPH_PORT
              value: "7878"
            - name: CINEGRAPH_DB_PATH
              value: "/app/data/cinegraph.db"
            - name: CINEGRAPH_CONFIG
              value: "/app/config/config.toml"
            - name: CINEGRAPH_CANONS_DIR
              value: "/app/canons"
            - name: RUST_LOG
              value: "cinegraph=info"
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities:
              drop: ["ALL"]
          livenessProbe:
            httpGet:
              path: /api/v1/health
              port: http
            initialDelaySeconds: 10
            periodSeconds: 30
          readinessProbe:
            httpGet:
              path: /api/v1/health
              port: http
            initialDelaySeconds: 5
            periodSeconds: 10
          resources:
            requests:
              cpu: 100m
              memory: 128Mi
            limits:
              cpu: "2"
              memory: 1Gi
          volumeMounts:
            - name: data
              mountPath: /app/data
            - name: config
              mountPath: /app/config
            - name: tmp
              mountPath: /tmp
      volumes:
        - name: data
          persistentVolumeClaim:
            claimName: cinegraph-data
        - name: config
          persistentVolumeClaim:
            claimName: cinegraph-config
        - name: tmp
          emptyDir:
            sizeLimit: 64Mi
---
apiVersion: v1
kind: Service
metadata:
  name: cinegraph
  namespace: cinegraph
spec:
  selector:
    app: cinegraph
  ports:
    - name: http
      port: 80
      targetPort: http
---
apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: cinegraph
  namespace: cinegraph
  annotations:
    # Protect externally exposed Ingresses with forward-auth (Authelia / Authentik / oauth2-proxy).
    nginx.ingress.kubernetes.io/proxy-buffering: "off"
    nginx.ingress.kubernetes.io/proxy-read-timeout: "3600"
spec:
  rules:
    - host: cinegraph.example.com
      http:
        paths:
          - path: /
            pathType: Prefix
            backend:
              service:
                name: cinegraph
                port:
                  name: http
```

---

## 4. Proxmox VE (Unprivileged LXC + Hardened `systemd`)

CineGraph's single native binary runs cleanly in a minimal **Debian 12 (Bookworm)** unprivileged LXC (1–2 vCPU, 512 MB–1 GB RAM, 4 GB disk):

1. Inside the LXC, create a dedicated system user and directories:

```bash
useradd --system --no-create-home --shell /usr/sbin/nologin cinegraph
mkdir -p /var/lib/cinegraph/data /etc/cinegraph /var/lib/cinegraph/canons
chown -R cinegraph:cinegraph /var/lib/cinegraph /etc/cinegraph
chmod 0750 /etc/cinegraph
```

2. Place the compiled `cinegraph` binary at `/usr/local/bin/cinegraph` (`chmod 0555 /usr/local/bin/cinegraph`) and copy `config.example.toml` to `/etc/cinegraph/config.toml` (`chown cinegraph:cinegraph /etc/cinegraph/config.toml && chmod 0600 /etc/cinegraph/config.toml`).

3. Create `/etc/systemd/system/cinegraph.service`:

```ini
[Unit]
Description=CineGraph Movie Discovery & Library Intelligence
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=cinegraph
Group=cinegraph
ExecStart=/usr/local/bin/cinegraph serve
Restart=on-failure
RestartSec=5s

Environment=CINEGRAPH_HOST=0.0.0.0
Environment=CINEGRAPH_PORT=7878
Environment=CINEGRAPH_DB_PATH=/var/lib/cinegraph/data/cinegraph.db
Environment=CINEGRAPH_CONFIG=/etc/cinegraph/config.toml
Environment=CINEGRAPH_CANONS_DIR=/var/lib/cinegraph/canons
Environment=RUST_LOG=cinegraph=info

NoNewPrivileges=yes
PrivateTmp=yes
ProtectSystem=strict
ProtectHome=yes
ReadWritePaths=/var/lib/cinegraph/data /etc/cinegraph
CapabilityBoundingSet=
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
SystemCallFilter=@system-service

[Install]
WantedBy=multi-user.target
```

4. Enable and start:

```bash
systemctl daemon-reload
systemctl enable --now cinegraph
systemctl status cinegraph
```

---

## 5. Unraid & TrueNAS Scale

### Unraid (Docker Tab → Add Container)
- **Repository:** `ghcr.io/fine-ill-build-it/cinegraph:latest`
- **Network Type:** `bridge` (or your custom `*arr` Docker network so `http://radarr:7878` and `http://jellyfin:8096` resolve by container name)
- **Port:** Container `7878` → Host `7979` *(recommended if Radarr uses `7878`)*
- **Paths:**
  - `/app/data` → `/mnt/user/appdata/cinegraph/data`
  - `/app/config` → `/mnt/user/appdata/cinegraph/config`
- **Permissions:** Run once from Unraid terminal so UID `10001` can write:
  ```bash
  mkdir -p /mnt/user/appdata/cinegraph/data /mnt/user/appdata/cinegraph/config
  chown -R 10001:10001 /mnt/user/appdata/cinegraph
  ```
- **Extra Parameters (recommended):** `--read-only --cap-drop=ALL --security-opt=no-new-privileges:true --tmpfs /tmp:size=64m,noexec,nosuid,nodev`

### TrueNAS Scale (Apps → Custom App / Docker Compose)
- Use the Docker Compose YAML from Section 1 under **Apps → Discover → Install via YAML** (TrueNAS 24.10+ Electric Eel).
- Create datasets `cinegraph/data` and `cinegraph/config` owned by UID/GID `10001:10001` and bind-mount them to `/app/data` and `/app/config`.
- Set `CINEGRAPH_*` environment variables if you prefer declarative config over the Setup Wizard (see [`config.example.toml`](config.example.toml)).

---

## 6. Native Binary / Build from Source

### Prerequisites
- **Rust** (stable, `1.95+`)
- **Bun** (`1.1+`) and **Node.js** (`20+`, for `vue-tsc`)

### Build & Run

```bash
git clone https://github.com/fine-ill-build-it/cinegraph.git
cd cinegraph
cp config.example.toml config.toml
./scripts/build.sh
./target/release/cinegraph serve
```

`scripts/build.sh` compiles the Vue 3 SPA into `frontend/dist/`, embeds it directly into the native Rust binary via `rust-embed`, and outputs a single executable at `target/release/cinegraph`.

### Useful CLI Subcommands

```bash
cinegraph serve                # Start HTTP server + embedded SPA (default)
cinegraph healthcheck          # Exit 0 if local server /api/v1/health responds OK
cinegraph sync imdb            # Stream official IMDb datasets into SQLite
cinegraph sync library         # Sync Radarr / Scryer / Jellyfin / Plex / Emby
cinegraph sync critics         # Sync all enabled built-in & custom critic RSS feeds
cinegraph sync enrich --limit 150  # Run a TMDB + OMDb enrichment batch
cinegraph mcp                  # Run built-in MCP server over stdio
```

---

## 7. MCP Server Setup

CineGraph exposes its discovery, Pull-the-Thread, calibration, taste genome, Tonight Picker, Transfer Guide, and Library Audit tools via the **Model Context Protocol (MCP)**.

### Local `stdio` Client (e.g. Claude Desktop / Cursor / MCP CLI)

```json
{
  "mcpServers": {
    "cinegraph": {
      "command": "/usr/local/bin/cinegraph",
      "args": ["mcp"],
      "env": {
        "CINEGRAPH_CONFIG": "/etc/cinegraph/config.toml",
        "CINEGRAPH_DB_PATH": "/var/lib/cinegraph/data/cinegraph.db"
      }
    }
  }
}
```

### Remote / Container HTTP Transport (`POST /mcp`)

Point any Streamable HTTP / JSON-RPC MCP client at:

```text
http://127.0.0.1:7878/mcp
```

*Note: When calling `POST /mcp` from a browser origin, configure `server.cors_allowed_origins` (or `CINEGRAPH_CORS_ALLOWED_ORIGINS`) explicitly; CLI/server-to-server MCP clients without a browser `Origin` header work out of the box.*
