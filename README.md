# rj-home-skill

Personal, extensible **Amazon Alexa Custom Skill** and local homelab gateway for the **RJ Homelab** — running on **`asus` (`192.168.15.8:8787`)**, starting with **Milestone 1: playing any music from YouTube** via Alexa `AudioPlayer` and the `rj-home` CLI.

---

## Architecture

```mermaid
flowchart LR
    Echo["Amazon Echo / Alexa Cloud"]
    Moto["motog8power (Tailscale Funnel + LAN Caddy)"]
    Asus["asus (192.168.15.8:8787)\nrj-home-server"]
    SQLite["SQLite\n(state, queue, history)"]
    YtDlp["yt-dlp + ffmpeg\n(M4A/AAC stream + prefetch)"]
    CLI["rj-home CLI / MCP / Scripts"]

    Echo -- "POST /alexa (HTTPS, X.509+RSA)" --> Moto
    Echo -- "GET /alexa/stream/<hmac-token> (LAN Wi-Fi, Range)" --> Moto
    Moto -- "reverse_proxy 192.168.15.8:8787" --> Asus
    CLI -- "GET/POST /api/v1/* or /mcp" --> Asus
    Asus --> SQLite
    Asus --> YtDlp
```

### Workspace Layout

- `crates/rj-home-core`: Pure domain logic, fail-fast config validation, RFC 9457 Problem Details errors, SQLite persistence with versioned migrations, HMAC-SHA256 stream token signer, full Alexa X.509/RSA/timestamp/Skill-ID verifier, `yt-dlp` adapter with single-flight caching, localized `en-US` & `pt-BR` speech templates, and the extensible `SkillModule` registry (`music` now; designed for future `homelab`, `tv`, `assistant`, and `comms` modules).
- `crates/rj-home-server`: Thin Axum HTTP gateway serving the strict public (`/alexa`, `/alexa/stream/{token}`) and private (`/healthz`, `/readyz`, `/version`, `/metrics`, `/openapi.json`, `/docs`, `/llms.txt`, `/api/v1/*`, `/mcp`) surfaces.
- `crates/rj-home-cli`: `rj-home` command-line tool (`play`, `queue`, `status`, `search`, `completions`, `mcp`, `version`) with `--json`, `--dry-run`, and clean `stdout`/`stderr` separation.
- `skill-package/`: Complete Alexa Skill manifest (`skill.json`) and interaction models (`en-US.json`, `pt-BR.json`).

---

## Pre-Wired Network Contract

| Route | Purpose | Exposure |
| :--- | :--- | :--- |
| `POST /alexa` | Amazon Alexa Custom Skill webhook (X.509 + RSA verified) | Public via Tailscale Funnel & LAN Caddy |
| `GET` / `HEAD /alexa/stream/{token}` | HMAC-SHA256 signed M4A/AAC audio stream proxy with HTTP `Range` | Public / LAN-direct via Caddy |
| `GET /healthz`, `GET /readyz`, `GET /version` | Liveness, dependency readiness (SQLite + `yt-dlp`), build metadata | Private only |
| `GET /metrics` | Prometheus / OpenMetrics RED & domain metrics | Private only |
| `GET /openapi.json`, `GET /docs`, `GET /llms.txt` | OpenAPI 3.1 schema, Swagger UI, LLM discovery | Private only |
| `/api/v1/*` (`/api/*`) | Private REST API for `rj-home` CLI & homelab automation | Private only (never under `/alexa`) |
| `POST /mcp` | Streamable HTTP MCP server (`Origin`-protected) | Private only |

---

## Running on `asus` (`process-compose` + Systemd User Service)

Install the optimized release binaries (`~/.local/bin/rj-home-server` and `~/.local/bin/rj-home`), link `process-compose`, and run under the unified host `process-compose.service` (`~/.config/process-compose/process-compose.yaml` on API port `9001` & MCP port `9002`):

```bash
mise run service:install
```

Inspect & control via `process-compose` or `systemd`:

```bash
mise run ps                    # list all host processes on port 9001
mise run attach                # attach interactive process-compose TUI (port 9001)
systemctl --user status process-compose.service
journalctl --user -u process-compose.service -f
curl -fsS http://127.0.0.1:8787/healthz
curl -fsS http://127.0.0.1:8787/readyz
curl -fsS http://127.0.0.1:8787/version
```

> **Fail-closed before Alexa Console setup:** If `ALEXA_VERIFY_REQUESTS=true` and `ALEXA_SKILL_ID` is still empty in `.env`, the server boots normally so `/healthz`, `/readyz`, `/api/v1/*`, and `rj-home` CLI work, while `POST /alexa` rejects every request with `403 Forbidden` until you paste your Skill ID into `.env` and restart.

### Pointing `motog8power` Caddy + Tailscale Funnel to `asus`

Because the service runs on `asus` (`192.168.15.8:8787`), update the `(alexa)` upstream in `~/dev/setup-motog8power/caddy/Caddyfile` and re-run Funnel config (full snippet in [deploy/caddy-motog8power-asus.snippet](deploy/caddy-motog8power-asus.snippet)):

```caddyfile
(alexa) {
    reverse_proxy 192.168.15.8:8787 {
        flush_interval -1
    }
}
```

```bash
cd ~/dev/setup-motog8power
mise run caddy-install -- --config-only
ALEXA_SKILL_UPSTREAM=http://192.168.15.8:8787/alexa mise run funnel-config
```

*(If you ever move the service onto `motog8power` or the NAS, use [deploy/process-compose.snippet.yaml](deploy/process-compose.snippet.yaml).)*

---

## Amazon Alexa Skill Deployment (Automated via `ask-cli`)

No manual clicking in the Alexa Developer Console is required — the repo manages the entire skill (`skill.json` + `en-US` & `pt-BR` interaction models) as code via Amazon's official `ask-cli` (SMAPI):

```bash
# 1. One-time Amazon Developer OAuth login (use the Amazon account linked to your Echo devices)
mise run skill:login

# 2. Preview what will be deployed (renders .build/skill-package/skill.json from .env)
mise run skill:deploy -- --dry-run

# 3. Create/update the skill, build en-US + pt-BR models, enable on your Echos,
#    save ALEXA_SKILL_ID into .env, and restart rj-home-server inside process-compose.service
mise run skill:deploy

# 4. Run a real end-to-end Alexa cloud simulation against your asus server
mise run skill:simulate -- "ask romeu home to play bohemian rhapsody"
mise run skill:simulate -- --locale pt-BR "peça para casa romeu tocar garota de ipanema"
```

<details>
<summary>Manual Alexa Developer Console setup (optional fallback)</summary>

1. Open the [Alexa Developer Console](https://developer.amazon.com/alexa/console/ask) and click **Create Skill**.
2. Name: **RJ Home** | Primary locale: **English (US)** or **Portuguese (BR)** | Experience: **Other → Custom** | Hosting: **Provision your own**.
3. Add both **English (US)** and **Portuguese (BR)** under **Language Settings** so both voice locales work.
4. Under **Build → Interfaces**, enable **Audio Player** and click **Save Interfaces**.
5. Under **Build → Interaction Model → JSON Editor**:
   - Paste [skill-package/interactionModels/custom/en-US.json](skill-package/interactionModels/custom/en-US.json) for `en-US` and click **Save & Build Model**.
   - Switch to `pt-BR`, paste [skill-package/interactionModels/custom/pt-BR.json](skill-package/interactionModels/custom/pt-BR.json), and click **Save & Build Model**.
6. Under **Build → Endpoint**:
   - Select **HTTPS**, set Default Region URL to your `PUBLIC_BASE_URL` from `.env`, select **Trusted** / wildcard CA cert, and click **Save Endpoints**.
7. Copy your **Skill ID** (`amzn1.ask.skill....`) into `.env` (`ALEXA_SKILL_ID=...`) and run `process-compose process restart rj-home-server -p 9001`.

</details>

Test via voice on any Echo linked to your account:
- *"Alexa, open RJ Home"* / *"Alexa, abrir RJ Home"*
- *"Alexa, ask RJ Home to play Bohemian Rhapsody"* / *"Alexa, peça ao RJ Home para tocar Garota de Ipanema"*
- *"Alexa, ask RJ Home to add Daft Punk Get Lucky to my queue"*
- *"Alexa, ask RJ Home what's playing"* / *"Alexa, pergunte ao RJ Home o que está tocando"*
- *"Alexa, pause"* / *"resume"* / *"next"* / *"previous"* / *"start over"* / *"loop on"* / *"shuffle on"*

---

## `rj-home` CLI Usage

```bash
# Search YouTube and verify M4A stream resolution
rj-home search "Daft Punk Get Lucky" --resolve-stream

# Queue a song next (or replace the queue)
rj-home play "Queen Bohemian Rhapsody"
rj-home play "Tom Jobim Garota de Ipanema" --replace

# Manage queue
rj-home queue add "Chitãozinho e Xororó Evidências"
rj-home queue list
rj-home queue clear --dry-run
rj-home queue clear

# Inspect now playing, offset, queue, and recent history (JSON for scripts/agents)
rj-home status --json

# Build metadata & shell completions
rj-home --version --json
rj-home completions bash
```

See [api/requests.http](api/requests.http) for runnable HTTP examples and [SKILL.md](SKILL.md) for AI agent / MCP integration.

---

## Configuration (Environment Variables)

All supported variables are documented in [.env.example](.env.example):

| Variable | Default | Description |
| :--- | :--- | :--- |
| `BIND_ADDR` / `PORT` | `0.0.0.0` / `8787` | Server listen address and port |
| `PUBLIC_BASE_URL` | `https://motog8power.bicolor-goanna.ts.net` | Base URL for `/alexa/stream/{token}` |
| `ALEXA_SKILL_ID` | *(required when verify=true)* | Expected Alexa `applicationId` |
| `ALEXA_VERIFY_REQUESTS` | `true` | Enforce X.509 cert chain, SAN, RSA sig, timestamp, Skill ID |
| `ALEXA_TIMESTAMP_TOLERANCE_SECS` | `150` | Max request timestamp skew (1–150s) |
| `STREAM_SIGNING_SECRET` | *(required, >= 16 chars)* | HMAC-SHA256 secret for `/alexa/stream/{token}` |
| `STREAM_TOKEN_TTL_SECS` | `21600` | Signed stream token expiry (6 hours) |
| `DATABASE_PATH` | `./data/rj-home.db` | SQLite database file path |
| `YT_DLP_BIN` / `FFMPEG_BIN` | `yt-dlp` / `ffmpeg` | Media binaries |
| `LOG_LEVEL` / `LOG_FORMAT` | `info` / `pretty` | Structured logging (`pretty` or `json`) |

---

## Development (`mise` Commands)

| Command | Description |
| :--- | :--- |
| `mise run dev` | Start server locally in dev mode |
| `mise run build` | Build optimized release binaries |
| `mise run lint` | Run `cargo clippy --workspace --all-targets -- -D warnings` |
| `mise run format` / `format:check` | Format / verify formatting with `rustfmt` |
| `mise run dupes` | Run `jscpd` code duplication check |
| `mise run test` | Run unit tests with `>= 80%` coverage enforcement |
| `mise run test:e2e` | Run deterministic E2E tests (Alexa multi-song flows, security, Range streaming, CLI) |
| `mise run test:live` | Run live YouTube E2E test simulating Alexa song requests against real YouTube |
| `mise run audit` | Run `cargo audit` vulnerability scan |
| `mise run secrets` | Run `gitleaks` across git history and workspace |
| `mise run check` | Run all pre-commit / CI checks together |
| `mise run service:install` | Build & install systemd user service on `asus` |
