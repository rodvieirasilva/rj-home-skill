#!/usr/bin/env bash
# Code-driven deploy for the RJ Home Alexa Custom Skill via Amazon's official ask-cli (SMAPI).
#
# Usage:
#   ./scripts/deploy-alexa-skill.sh [--dry-run] [--skip-restart] [--profile <name>]
#
# What it does:
#   1. Reads PUBLIC_BASE_URL and ALEXA_SKILL_ID from .env (or ~/.config/rj-home-skill/env).
#   2. Renders .build/skill-package/skill.json with PUBLIC_BASE_URL/alexa (or explicit path)
#      injected (never writes GUIDs to git).
#   3. Creates the skill (if ALEXA_SKILL_ID is empty) or updates the manifest in development stage.
#   4. Persists any newly created ALEXA_SKILL_ID back into .env atomically via mktemp.
#   5. Uploads & builds both en-US and pt-BR interaction models and waits for SUCCEEDED.
#   6. Enables the skill in development stage on your Amazon account / Echo devices.
#   7. Restarts rj-home-server inside process-compose.service so ALEXA_SKILL_ID takes effect immediately.
set -euo pipefail

TMP_ENV_FILE=""
cleanup() {
  if [[ -n "$TMP_ENV_FILE" && -f "$TMP_ENV_FILE" ]]; then
    rm -f "$TMP_ENV_FILE"
  fi
}
trap cleanup EXIT
trap 'printf "[skill-deploy] ERROR: command failed at line %s\n" "$LINENO" >&2' ERR

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ENV_FILE="${REPO_ROOT}/.env"
FALLBACK_ENV="${HOME}/.config/rj-home-skill/env"
BUILD_DIR="${REPO_ROOT}/.build/skill-package"
RENDERED_MANIFEST="${BUILD_DIR}/skill.json"
DRY_RUN=0
SKIP_RESTART=0
ASK_PROFILE="${ASK_PROFILE:-default}"

log() {
  printf '[skill-deploy] %s\n' "$*" >&2
}

die() {
  printf '[skill-deploy] ERROR: %s\n' "$*" >&2
  exit 1
}

usage_die() {
  printf '[skill-deploy] ERROR: %s\n' "$*" >&2
  usage >&2
  exit 2
}

usage() {
  sed -n '2,15p' "$0"
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --skip-restart)
      SKIP_RESTART=1
      shift
      ;;
    --profile)
      [[ $# -ge 2 ]] || usage_die "--profile requires a value"
      ASK_PROFILE="$2"
      shift 2
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      usage_die "unknown argument: $1"
      ;;
  esac
done

command -v ask >/dev/null 2>&1 || die "ask-cli not found (run 'mise install')"
command -v python3 >/dev/null 2>&1 || die "python3 is required"

# Load environment cleanly without echoing values.
TARGET_ENV="$ENV_FILE"
if [[ -f "$ENV_FILE" ]]; then
  set -a
  # shellcheck disable=SC1090
  source "$ENV_FILE"
  set +a
elif [[ -f "$FALLBACK_ENV" ]]; then
  TARGET_ENV="$FALLBACK_ENV"
  set -a
  # shellcheck disable=SC1090
  source "$FALLBACK_ENV"
  set +a
else
  die "no .env or ${FALLBACK_ENV} found"
fi

PUBLIC_BASE_URL="${PUBLIC_BASE_URL:-}"
ALEXA_SKILL_ID="${ALEXA_SKILL_ID:-}"
[[ "$PUBLIC_BASE_URL" == https://* ]] || die "PUBLIC_BASE_URL must start with https:// (check ${TARGET_ENV})"

# Render manifest into gitignored .build/ with endpoint URI.
# If ALEXA_ENDPOINT_URI is explicitly set, use it. Otherwise, preserve PUBLIC_BASE_URL
# when it already carries a Funnel/proxy path (e.g. https://host/alexa-<guid>), and
# only append /alexa when PUBLIC_BASE_URL is a bare origin (https://host).
if [[ -n "${ALEXA_ENDPOINT_URI:-}" ]]; then
  ENDPOINT_URI="${ALEXA_ENDPOINT_URI%/}"
else
  ENDPOINT_URI="$(
    python3 -c '
import sys, urllib.parse
u = urllib.parse.urlparse(sys.argv[1].rstrip("/"))
print(sys.argv[1].rstrip("/") if u.path else sys.argv[1].rstrip("/") + "/alexa")
' "$PUBLIC_BASE_URL"
  )"
fi
mkdir -p "$BUILD_DIR"
python3 - "${REPO_ROOT}/skill-package/skill.json" "$RENDERED_MANIFEST" "$ENDPOINT_URI" <<'PY'
import json, sys
src, dst, uri = sys.argv[1], sys.argv[2], sys.argv[3].rstrip("/")
with open(src, "r", encoding="utf-8") as f:
    data = json.load(f)
data["manifest"]["apis"]["custom"]["endpoint"]["uri"] = uri
with open(dst, "w", encoding="utf-8") as f:
    json.dump(data, f, indent=2)
    f.write("\n")
PY

ACTION="update"
[[ -z "$ALEXA_SKILL_ID" ]] && ACTION="create"
ENDPOINT_HOST="$(python3 -c 'import urllib.parse, sys; print(urllib.parse.urlparse(sys.argv[1]).netloc)' "$ENDPOINT_URI")"

if [[ "$DRY_RUN" -eq 1 ]]; then
  log "[dry-run] profile=${ASK_PROFILE} action=${ACTION} endpoint_host=${ENDPOINT_HOST} locales=en-US,pt-BR"
  log "[dry-run] rendered manifest written to ${RENDERED_MANIFEST}"
  exit 0
fi

log "Checking ASK CLI authentication (profile=${ASK_PROFILE})..."
if ! ask smapi get-vendor-list -p "$ASK_PROFILE" >/dev/null 2>&1; then
  die "ASK CLI is not authenticated. Run 'mise run skill:login' once (log in with the Amazon account linked to your Echo devices), then re-run 'mise run skill:deploy'."
fi

wait_for_resource() {
  local skill_id="$1"
  local resource="$2"
  log "Waiting for SMAPI ${resource} build to succeed..."
  for _ in $(seq 1 45); do
    local status_json state
    status_json="$(ask smapi get-skill-status -p "$ASK_PROFILE" -s "$skill_id" --resource "$resource")"
    state="$(
      python3 -c '
import json, sys
res = sys.argv[1]
data = json.load(sys.stdin)
if res == "manifest":
    print(data.get("manifest", {}).get("lastUpdateRequest", {}).get("status", "UNKNOWN"))
else:
    models = data.get("interactionModel", {})
    statuses = [v.get("lastUpdateRequest", {}).get("status", "UNKNOWN") for v in models.values()]
    if not statuses:
        print("IN_PROGRESS")
    elif any(s == "FAILED" for s in statuses):
        print("FAILED")
    elif all(s == "SUCCEEDED" for s in statuses):
        print("SUCCEEDED")
    else:
        print("IN_PROGRESS")
' "$resource" <<<"$status_json"
    )"
    case "$state" in
      SUCCEEDED)
        log "${resource}: SUCCEEDED"
        return 0
        ;;
      FAILED)
        printf '%s\n' "$status_json" >&2
        die "SMAPI ${resource} update FAILED"
        ;;
      *)
        sleep 2
        ;;
    esac
  done
  die "timed out waiting for SMAPI ${resource} build"
}

save_skill_id_to_env() {
  local file="$1"
  local skill_id="$2"
  local dir
  dir="$(dirname "$file")"
  TMP_ENV_FILE="$(mktemp "${dir}/.env.tmp.XXXXXX")"
  python3 - "$file" "$TMP_ENV_FILE" "$skill_id" <<'PY'
import sys
src, dst, sid = sys.argv[1], sys.argv[2], sys.argv[3]
with open(src, "r", encoding="utf-8") as f:
    lines = f.readlines()
replaced = False
out = []
for line in lines:
    if line.startswith("ALEXA_SKILL_ID="):
        out.append(f"ALEXA_SKILL_ID={sid}\n")
        replaced = True
    else:
        out.append(line)
if not replaced:
    out.append(f"\nALEXA_SKILL_ID={sid}\n")
with open(dst, "w", encoding="utf-8") as f:
    f.writelines(out)
PY
  chmod --reference="$file" "$TMP_ENV_FILE" 2>/dev/null || chmod 0600 "$TMP_ENV_FILE"
  mv "$TMP_ENV_FILE" "$file"
  TMP_ENV_FILE=""
}

if [[ "$ACTION" == "create" ]]; then
  log "Creating new Alexa Custom Skill via SMAPI (endpoint host: ${ENDPOINT_HOST})..."
  CREATE_OUT="$(ask smapi create-skill-for-vendor -p "$ASK_PROFILE" --manifest "file:${RENDERED_MANIFEST}")"
  ALEXA_SKILL_ID="$(python3 -c 'import json, sys; print(json.load(sys.stdin)["skillId"])' <<<"$CREATE_OUT")"
  [[ -n "$ALEXA_SKILL_ID" ]] || die "failed to parse skillId from SMAPI response"
  log "Created Alexa Skill: ${ALEXA_SKILL_ID}"
  save_skill_id_to_env "$TARGET_ENV" "$ALEXA_SKILL_ID"
  log "Saved ALEXA_SKILL_ID into ${TARGET_ENV}"
else
  log "Updating existing Alexa Skill manifest (${ALEXA_SKILL_ID})..."
  ask smapi update-skill-manifest -p "$ASK_PROFILE" -s "$ALEXA_SKILL_ID" -g development --manifest "file:${RENDERED_MANIFEST}" >/dev/null
fi

wait_for_resource "$ALEXA_SKILL_ID" manifest

for locale in en-US pt-BR; do
  model_file="${REPO_ROOT}/skill-package/interactionModels/custom/${locale}.json"
  log "Uploading interaction model (${locale})..."
  ask smapi set-interaction-model -p "$ASK_PROFILE" -s "$ALEXA_SKILL_ID" -g development -l "$locale" --interaction-model "file:${model_file}" >/dev/null
done

wait_for_resource "$ALEXA_SKILL_ID" interactionModel

if ask smapi get-skill-enablement-status -p "$ASK_PROFILE" -s "$ALEXA_SKILL_ID" -g development >/dev/null 2>&1; then
  log "Development skill enablement is already active (preserving Echo device IDs)."
else
  log "Enabling development skill on your Amazon account / Echo devices..."
  ask smapi set-skill-enablement -p "$ASK_PROFILE" -s "$ALEXA_SKILL_ID" -g development >/dev/null
fi

if [[ "$SKIP_RESTART" -eq 0 ]] && systemctl --user is-active process-compose.service >/dev/null 2>&1; then
  log "Restarting rj-home-server inside process-compose.service so ALEXA_SKILL_ID is loaded..."
  "${HOME}/.local/bin/process-compose" process restart rj-home-server -p "${PROCESS_COMPOSE_PORT:-9001}"
  for _ in $(seq 1 20); do
    ready_body="$(curl -fsS http://127.0.0.1:8787/readyz 2>/dev/null || true)"
    if [[ "$ready_body" == *'"configured"'* ]]; then
      log "Server ready with ALEXA_SKILL_ID configured!"
      break
    fi
    sleep 0.5
  done
fi

log "Done! Skill ${ALEXA_SKILL_ID} is live in development stage on your Echo devices."
log "Test from CLI with: mise run skill:simulate -- \"ask r j home to play daft punk get lucky\""
