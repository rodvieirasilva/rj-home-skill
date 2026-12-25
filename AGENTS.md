# AGENTS.md — rj-home-skill

Guidelines for AI coding agents working in this repository.

## Stack & Workspace Layout

- **Language:** Rust (edition 2021), Cargo workspace with 3 crates:
  - `crates/rj-home-core`: Pure domain logic, config validation, RFC 9457 error model, SQLite persistence (`migrations/0001_init.sql`), HMAC stream token signer, Alexa X.509/RSA request verifier, `yt-dlp` adapter, localized speech assets (`assets/locales/*.json`), and `SkillModule` plugin registry (`MusicModule` + future homelab modules).
  - `crates/rj-home-server`: Thin Axum HTTP transport (`POST /alexa`, `GET|HEAD /alexa/stream/{token}`, `/healthz`, `/readyz`, `/version`, `/metrics`, `/openapi.json`, `/docs`, `/llms.txt`, `/api/v1/*`, `POST /mcp`) + full E2E test suite.
  - `crates/rj-home-cli`: `rj-home` CLI binary (`play`, `queue`, `status`, `search`, `completions`, `mcp`, `version`).
- **Alexa Skill Package:** `skill-package/skill.json` and `skill-package/interactionModels/custom/{en-US,pt-BR}.json`.
- **Host Deployment:** Runs on `asus` (`192.168.15.8:8787`) under the unified host `process-compose.service` (`deploy/process-compose.service`, `~/.config/process-compose/process-compose.yaml`, port `9001`).

## Essential Commands (`mise`)

- `mise run check` — format check, clippy (`-D warnings`), `jscpd` duplication check, unit/integration/E2E tests with `>= 80%` coverage, and `gitleaks` secret scan.
- `mise run test:e2e` — deterministic E2E tests simulating signed Alexa song requests, AudioPlayer lifecycle, Range streaming, security attacks, and black-box CLI subprocesses.
- `mise run test:live` — live YouTube E2E test against real YouTube via `yt-dlp` (`RJ_HOME_LIVE_TESTS=1`).
- `mise run build` — build stripped release binaries (`rj-home-server`, `rj-home`).
- `mise run service:install` — build, install to `~/.local/bin`, and restart `rj-home-server` inside `process-compose.service` on `asus`.

## Engineering & Security Guardrails

1. **Strict public surface:** NEVER mount `/api/*`, `/metrics`, `/healthz`, `/readyz`, `/docs`, or `/mcp` under `/alexa/*`. Tailscale Funnel exposes `/alexa` publicly.
2. **Alexa verification fail-closed:** `ALEXA_VERIFY_REQUESTS` defaults to `true` and requires `ALEXA_SKILL_ID`. Never disable verification in production configs.
3. **No shell interpolation:** Always pass argument vectors directly to `tokio::process::Command` (`yt-dlp`, `ffmpeg`).
4. **No secrets in git or logs:** Keep `.env` untracked, scrub query strings and stream tokens in logs (`observability::scrub_url`), and run `mise run secrets` before committing.
5. **External assets:** Keep SQL migrations, locale strings, OpenAPI specs, and Alexa models in external files rather than large inline Rust strings.
6. **Build hygiene:** Keep `CARGO_INCREMENTAL=0` and `debug = 0`. Put any ad-hoc logs under `.build/logs/`.
