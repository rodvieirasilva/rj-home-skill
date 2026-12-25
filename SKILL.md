---
name: rj-home-skill
description: Control the RJ Homelab Alexa YouTube music skill via its local CLI (`rj-home`), REST API (`/api/v1/*`), or MCP server (`POST /mcp` / `rj-home mcp`).
---

# rj-home-skill Agent Skill

Use `rj-home` (CLI) or the local HTTP API (`http://127.0.0.1:8787` on `asus`, or `http://alexa.home.arpa` on LAN) to search YouTube, queue songs for Alexa playback, and inspect playback state.

## CLI Quick Reference (always pass `--json` when parsing)

| Task | Command |
| :--- | :--- |
| Check now playing, queue, history | `rj-home status --json` |
| Queue song next for Alexa | `rj-home play "Daft Punk Get Lucky" --json` |
| Replace queue and play | `rj-home play "Queen Bohemian Rhapsody" --replace --json` |
| Add song or playlist to queue | `rj-home queue add "Tom Jobim Garota de Ipanema" --json` |
| List queue | `rj-home queue list --json` |
| Clear queue (preview first) | `rj-home queue clear --dry-run --json` then `rj-home queue clear --json` |
| Test YouTube search & stream | `rj-home search "Evidências" --resolve-stream --json` |
| Add song to named playlist | `rj-home playlist add Friday "The Cure Friday I'm in Love" --json` |
| List / inspect playlists | `rj-home playlist list --json` / `rj-home playlist show Friday --json` |
| Play playlist (sequential / random) | `rj-home playlist play Friday` / `rj-home playlist play Friday --random` |
| Build version metadata | `rj-home --version --json` |

### Environment Variables
- `RJ_HOME_API_URL` — defaults to `http://127.0.0.1:8787` (use `http://192.168.15.8:8787` from LAN hosts or `http://alexa.home.arpa` once Caddy points to `asus`).
- `RJ_HOME_SCOPE` — playback scope (default: `default`).

### Exit Codes
- `0` — success
- `1` — runtime / HTTP / server error (structured JSON error written to `stderr` when `--json` is passed)
- `2` — invalid CLI usage / arguments

## HTTP API & MCP Discovery
- OpenAPI 3.1 schema: `GET /openapi.json`
- Interactive Swagger UI: `GET /docs`
- LLM summary: `GET /llms.txt`
- Streamable HTTP MCP: `POST /mcp` (`rj_home_status`, `rj_home_search`, `rj_home_play`, `rj_home_queue_add`, `rj_home_queue_clear`)
- Stdio MCP bridge: `rj-home mcp`
