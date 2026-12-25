# rj-home-skill — Initial Project Prompt

Build **`rj-home-skill`**, a personal, modular Amazon Alexa Custom Skill and local homelab gateway for the **RJ Homelab** (Moto G8 Power + NAS + DragonBoard).

The skill should be architected as a clean, extensible hub that can grow to control everything in the homelab — starting with **Milestone 1: playing any music from YouTube** (by voice via Alexa `AudioPlayer` and from the command line / local queue API).

---

## 1. Pre-Wired Homelab Network & Deployment Contract

The ingress and reverse proxy are already configured in `~/dev/setup-motog8power`:

| Route | Purpose | Exposure |
| --- | --- | --- |
| `https://motog8power.bicolor-goanna.ts.net/alexa` | Alexa Custom Skill HTTPS webhook (`POST /alexa`) + audio stream proxy (`GET /alexa/stream/<token>`) | Public internet via **Tailscale Funnel** (`:443` on `tailscale0`), and **LAN-direct** via **Caddy** (`192.168.15.188:443`, valid Let's Encrypt cert) for Echo devices on home Wi-Fi |
| `http(s)://alexa.home.arpa` / `skill.home.arpa` | Private CLI / queue / admin API + status UI | LAN only (Caddy) |
| `https://motog8power.bicolor-goanna.ts.net:9462` | Private CLI / queue / admin API + status UI | Tailnet only (Caddy) |
| Local backend listener | `http://127.0.0.1:8787` (configurable via `PORT` / `BIND_ADDR`; can also run on NAS `192.168.15.18:8787` if we point Funnel + Caddy there) | Loopback / LAN |

### Path prefix contract (important!)
- Tailscale Funnel mounts `--set-path=/alexa` → `http://127.0.0.1:8787/alexa`, and Caddy proxies `/alexa` & `/alexa/*` to `127.0.0.1:8787` without stripping `/alexa`.
- Therefore, the server MUST serve:
  - `POST /alexa` — Alexa Skill JSON webhook
  - `GET /alexa/stream/:token` — HMAC-signed audio stream proxy (supports HTTP `Range` requests)
  - `GET /healthz` — local readiness/liveness probe for `process-compose` (private, not exposed by Funnel)
  - `/api/*` — private REST API for CLI / PicoClaw / scripts (private, never mounted under `/alexa` so Funnel never exposes it)

---

## 2. Milestone 1 — Play Any Music from YouTube

### Voice UX (Alexa Custom Skill + `AudioPlayer`)
Support both **English (`en-US`)** and **Portuguese (`pt-BR`)** interaction models (`skill-package/interactionModels/custom/{en-US,pt-BR}.json`):

- **Play anything**: *"Alexa, ask RJ Home to play \<query\>"* / *"Alexa, peça ao RJ Home para tocar \<query\>"*
  - Accepts song names, artists, albums, moods, live sets, or YouTube URLs/playlists.
- **Play queued items**: *"Alexa, open RJ Home"* / *"Alexa, ask RJ Home to play my queue"*
- **Playback controls**:
  - `AMAZON.PauseIntent`, `AMAZON.ResumeIntent`, `AMAZON.NextIntent`, `AMAZON.PreviousIntent`, `AMAZON.StartOverIntent`, `AMAZON.LoopOnIntent`, `AMAZON.LoopOffIntent`, `AMAZON.ShuffleOnIntent`, `AMAZON.ShuffleOffIntent`, `AMAZON.StopIntent`, `AMAZON.CancelIntent`
  - Custom `WhatsPlayingIntent` (*"what's playing?"* / *"o que está tocando?"*)
- **Continuous playback & queue**:
  - Persist playback state (current track, offset in ms, queue, history, loop/shuffle flags) per device/user.
  - Handle `AudioPlayer.PlaybackStarted`, `PlaybackStopped` (save offset for resume), `PlaybackNearlyFinished` (respond with `playBehavior: "ENQUEUE"` to auto-play the next item in the queue or related track), `PlaybackFinished`, and `PlaybackFailed` (log error and skip gracefully).

### Audio Extraction & Streaming (`yt-dlp`)
- **Alexa Echo format requirement**: Echo devices do **not** play YouTube's default `webm/opus`. Always select **M4A / AAC** (`bestaudio[ext=m4a]/140`), with optional `ffmpeg` fallback remux/transcode to AAC/MP3 if no M4A stream exists.
- **Stay well under Alexa's 8-second timeout**:
  - Do a fast search (YouTube InnerTube / `ytmusicapi` / YouTube Data API or fast `yt-dlp --flat-playlist`) to resolve the video ID + title/artist quickly.
  - Return an `AudioPlayer.Play` directive pointing to `https://motog8power.bicolor-goanna.ts.net/alexa/stream/<signed-token>` (or direct `googlevideo.com` M4A URL when safe, with proxy fallback).
  - Using `/alexa/stream/<signed-token>` has two big wins:
    1. Echo on home Wi-Fi resolves `motog8power.bicolor-goanna.ts.net` to `192.168.15.188` via AdGuard Home, so audio streams over **local Wi-Fi** (zero Funnel bandwidth, zero YouTube IP/header 403s).
    2. Stream resolution happens when Echo opens the audio URL (more generous timeout than the 8s skill webhook), and supports HTTP `Range` for pause/resume.
- Keep `yt-dlp` updatable cleanly (e.g., via a `mise` task or Dagu job).

### Command-Line Interface (`rj-home` CLI)
Provide a clean CLI talking to the private `/api/*` endpoint (`http://alexa.home.arpa` or `http://127.0.0.1:8787`):
- `rj-home play <query-or-url>` — queue next / replace queue
- `rj-home queue add <query-or-url>` / `queue list` / `queue clear`
- `rj-home status` — show now playing, offset, queue, recent history
- `rj-home search <query>` — test YouTube search & stream resolution locally

---

## 3. Security Requirements (Public `/alexa` Endpoint)

Because `/alexa` is reachable from the public internet via Tailscale Funnel:
1. **Full Alexa Request Verification** on `POST /alexa` (enabled by default; bypassable only via an explicit test-only flag in local dev):
   - Validate `SignatureCertChainUrl` scheme (`https`), host (`s3.amazonaws.com`), port (443 or omitted), and normalized path (`/echo.api/...`).
   - Fetch (with caching) and verify the X.509 certificate chain up to a trusted root, validity dates, and Subject Alternative Name `echo-api.amazon.com`.
   - Verify the base64 `Signature` header against the exact raw HTTP request body.
   - Verify `request.timestamp` is within **±150 seconds** of server time.
   - Verify `session.application.applicationId` / `context.System.application.applicationId` matches `ALEXA_SKILL_ID` from `.env`.
2. **Signed Stream Tokens**:
   - `GET /alexa/stream/<token>` must require a valid HMAC-SHA256 signed token with an expiration timestamp (e.g., 6 hours) so the endpoint cannot be abused as an open YouTube proxy.
3. **Strict Public Surface**:
   - Never expose `/api/*` under `/alexa/*`.

---

## 4. Extensible Architecture (Future Homelab Capabilities)

Structure the skill with a clean plugin/module registry for intents and handlers so future capabilities drop in cleanly without touching core Alexa routing/verification:
- `music` (Milestone 1 — YouTube playback & queue)
- Planned future modules (design interfaces/hooks for these, do not over-build yet):
  - `homelab`: health checks (`phone-status`, `process-compose`), restart services, trigger Dagu jobs
  - `tv`: control `smooth-iptv` / `tiviate` / Android TV (`mibox4`)
  - `assistant`: ask `picoclaw` / `ai-memory` questions (using Alexa Progressive Responses for latency)
  - `comms`: check unread summaries or send quick messages via `mymessages` / `waxum` / `telegram-mcp`

---

## 5. Engineering & Delivery Expectations

- Follow `/engineering-guides` checklists (backend + CLI + build hygiene).
- Choose a clean, lightweight stack well-suited to ARM64 (`motog8power` or NAS) — e.g. **Rust** (axum + reqwest + `yt-dlp` subprocess) or **TypeScript/Node** — with minimal memory footprint.
- Include:
  - `mise.toml` with dev, build, test, lint, and deploy tasks.
  - Complete Alexa Skill manifest & interaction model JSONs (`en-US` + `pt-BR`) plus step-by-step Alexa Developer Console setup instructions in `README.md`.
  - Unit tests AND **end-to-end tests** covering:
    - Alexa request signature & timestamp & skill-ID verification (valid + tampered + expired + wrong-skill-id).
    - Full `LaunchRequest`, `PlayMusicIntent`, `AudioPlayer.PlaybackNearlyFinished`, `Pause`/`Resume`/`Next` intent roundtrips.
    - Signed `/alexa/stream/<token>` auth + Range streaming (with stubbed/mocked `yt-dlp` in CI, plus an optional live YouTube smoke test).
    - CLI commands against the running HTTP server.
  - Deployment snippet for `~/dev/setup-motog8power/process-compose/process-compose.yaml` (or NAS `process-compose`).
