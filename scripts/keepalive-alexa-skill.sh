#!/usr/bin/env bash
# Self-healing keepalive for the RJ Home Alexa Custom Skill on asus.
#
# Intended to be triggered periodically via SSH from Dagu on motog8power:
#   1. Ensures rj-home-server is healthy inside process-compose.service (:9001).
#   2. Verifies Amazon Alexa development skill enablement via ask-cli SMAPI
#      (re-enabling automatically if missing or if --force-refresh is passed).
#   3. Invokes the skill end-to-end through Amazon Alexa Cloud -> Tailscale
#      Funnel -> Caddy -> asus, confirming Dialog.ElicitSlot ("Qual música?")
#      and keeping the X.509 certificate disk cache warm.
#   4. If invoke fails, refreshes skill enablement and retries once; exits
#      non-zero on persistent failure so Dagu triggers its WhatsApp alert.

set -euo pipefail

trap 'printf "[alexa-keepalive] ERROR: command failed at line %s\n" "$LINENO" >&2' ERR

export PATH="${HOME}/.local/share/mise/shims:${HOME}/.local/bin:/usr/local/bin:/usr/bin:/bin:${PATH:-}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"
ENV_FILE="${REPO_ROOT}/.env"
ASK_PROFILE="${ASK_PROFILE:-default}"
PC_PORT="${PROCESS_COMPOSE_PORT:-9001}"
FORCE_REFRESH=0

log() {
  printf '[alexa-keepalive] %s\n' "$*" >&2
}

die() {
  printf '[alexa-keepalive] ERROR: %s\n' "$*" >&2
  exit 1
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --force-refresh)
      FORCE_REFRESH=1
      shift
      ;;
    -h | --help)
      printf 'Usage: %s [--force-refresh]\n' "$0"
      exit 0
      ;;
    *)
      printf '[alexa-keepalive] ERROR: unknown argument: %s\n' "$1" >&2
      printf 'Usage: %s [--force-refresh]\n' "$0" >&2
      exit 2
      ;;
  esac
done

[[ -f "$ENV_FILE" ]] || die "missing ${ENV_FILE}"
set -a
# shellcheck disable=SC1090
source "$ENV_FILE"
set +a

[[ -n "${ALEXA_SKILL_ID:-}" ]] || die "ALEXA_SKILL_ID is not set in ${ENV_FILE}"
command -v ask >/dev/null 2>&1 || die "ask-cli not found in PATH"
command -v curl >/dev/null 2>&1 || die "curl not found in PATH"

# 1. Verify local rj-home-server readiness (and auto-heal via process-compose if needed)
check_local_ready() {
  local body
  body="$(curl -fsS --max-time 5 http://127.0.0.1:8787/readyz 2>/dev/null)" || return 1
  [[ "$body" == *'"status":"ready"'* ]]
}

if ! check_local_ready; then
  log "rj-home-server not ready locally; attempting restart via process-compose (port ${PC_PORT})..."
  if command -v process-compose >/dev/null 2>&1 && process-compose process list -p "$PC_PORT" >/dev/null 2>&1; then
    process-compose process restart rj-home-server -p "$PC_PORT" || true
  else
    systemctl --user restart process-compose.service || true
  fi
  healed=0
  for _ in $(seq 1 20); do
    if check_local_ready; then
      healed=1
      break
    fi
    sleep 0.5
  done
  [[ "$healed" -eq 1 ]] || die "rj-home-server failed to become ready after restart"
  log "rj-home-server recovered and is ready"
else
  log "local rj-home-server /readyz ok"
fi

# 2. Check / refresh Alexa development skill enablement
refresh_enablement() {
  log "refreshing Alexa development skill enablement via SMAPI..."
  ask smapi delete-skill-enablement -p "$ASK_PROFILE" -s "$ALEXA_SKILL_ID" -g development >/dev/null 2>&1 || true
  ask smapi set-skill-enablement -p "$ASK_PROFILE" -s "$ALEXA_SKILL_ID" -g development >/dev/null
  log "skill enablement active"
}

if [[ "$FORCE_REFRESH" -eq 1 ]]; then
  refresh_enablement
elif ask smapi get-skill-enablement-status -p "$ASK_PROFILE" -s "$ALEXA_SKILL_ID" -g development >/dev/null 2>&1; then
  log "Alexa development skill enablement is active"
else
  log "Alexa skill enablement missing or expired; re-enabling..."
  refresh_enablement
fi

# 3. End-to-end probe from Amazon Alexa Cloud -> Tailscale Funnel -> Caddy -> asus
invoke_probe() {
  local ts req_body resp
  ts="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  req_body="$(printf '{"version":"1.0","session":{"application":{"applicationId":"%s"},"user":{"userId":"amzn1.ask.account.KEEPALIVE"}},"context":{"System":{"application":{"applicationId":"%s"},"user":{"userId":"amzn1.ask.account.KEEPALIVE"},"device":{"deviceId":"amzn1.ask.device.KEEPALIVE"}}},"request":{"type":"IntentRequest","requestId":"amzn1.echo-api.request.keepalive-%s","timestamp":"%s","locale":"pt-BR","intent":{"name":"PlayMusicIntent","slots":{}}}}' \
    "$ALEXA_SKILL_ID" "$ALEXA_SKILL_ID" "$(date +%s)" "$ts")"

  resp="$(ask smapi invoke-skill -p "$ASK_PROFILE" -s "$ALEXA_SKILL_ID" --endpoint-region default --skill-request-body "$req_body" 2>&1)" || {
    printf '%s\n' "$resp" >&2
    return 1
  }

  if [[ "$resp" == *'"status": "SUCCESSFUL"'* && "$resp" == *'"Dialog.ElicitSlot"'* ]]; then
    local ms
    ms="$(printf '%s\n' "$resp" | sed -n 's/.*"skillExecutionTimeInMilliseconds": *\([0-9]*\).*/\1/p' | head -n1)"
    log "Amazon Cloud -> Funnel -> asus probe SUCCESSFUL (${ms:-?} ms, Dialog.ElicitSlot confirmed)"
    return 0
  fi

  printf '[alexa-keepalive] unexpected invoke-skill response:\n%s\n' "$resp" >&2
  return 1
}

if ! invoke_probe; then
  log "initial invoke-skill probe failed; refreshing enablement and retrying once..."
  refresh_enablement
  invoke_probe || die "invoke-skill probe failed after retry"
fi

log "keepalive complete"
