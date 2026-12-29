#!/usr/bin/env bash
# Simulate a real Alexa voice utterance through Amazon's Alexa cloud (SMAPI) to rj-home-skill on asus.
#
# Usage:
#   ./scripts/simulate-alexa-skill.sh [--locale en-US|pt-BR] [--profile <name>] "<utterance>"
set -euo pipefail

trap 'printf "[skill-sim] ERROR: command failed at line %s\n" "$LINENO" >&2' ERR

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOCALE="en-US"
ASK_PROFILE="${ASK_PROFILE:-default}"

die() {
  printf '[skill-sim] ERROR: %s\n' "$*" >&2
  exit 1
}

usage_die() {
  printf '[skill-sim] ERROR: %s\n' "$*" >&2
  sed -n '2,6p' "$0" >&2
  exit 2
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    -l | --locale)
      [[ $# -ge 2 ]] || usage_die "--locale requires a value"
      LOCALE="$2"
      shift 2
      ;;
    -p | --profile)
      [[ $# -ge 2 ]] || usage_die "--profile requires a value"
      ASK_PROFILE="$2"
      shift 2
      ;;
    -h | --help)
      sed -n '2,6p' "$0"
      exit 0
      ;;
    -*)
      usage_die "unknown option: $1"
      ;;
    *)
      break
      ;;
  esac
done

UTTERANCE="${*:-ask r j home to play daft punk get lucky}"

if [[ -f "${REPO_ROOT}/.env" ]]; then
  set -a
  # shellcheck disable=SC1091
  source "${REPO_ROOT}/.env"
  set +a
fi

SKILL_ID="${ALEXA_SKILL_ID:-}"
[[ -n "$SKILL_ID" ]] || die "ALEXA_SKILL_ID is empty in .env — run 'mise run skill:deploy' first"

printf '[skill-sim] Simulating (%s): "%s"\n' "$LOCALE" "$UTTERANCE" >&2
SIM_START="$(ask smapi simulate-skill -p "$ASK_PROFILE" -s "$SKILL_ID" -g development --device-locale "$LOCALE" --session-mode FORCE_NEW_SESSION --input-content "$UTTERANCE")"
SIM_ID="$(python3 -c 'import json, sys; print(json.load(sys.stdin)["id"])' <<<"$SIM_START")"

for _ in $(seq 1 20); do
  RESULT="$(ask smapi get-skill-simulation -p "$ASK_PROFILE" -s "$SKILL_ID" -g development -i "$SIM_ID")"
  STATUS="$(python3 -c 'import json, sys; print(json.load(sys.stdin).get("status", "UNKNOWN"))' <<<"$RESULT")"
  if [[ "$STATUS" != "IN_PROGRESS" ]]; then
    printf '%s\n' "$RESULT"
    [[ "$STATUS" == "SUCCESSFUL" ]] && exit 0
    exit 1
  fi
  sleep 1
done

die "timed out waiting for simulation ${SIM_ID}"
