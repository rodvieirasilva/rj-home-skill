#!/usr/bin/env bash
# Build and install rj-home-server & rj-home into ~/.local/bin and run under
# the unified user-level process-compose.service on asus.
#
# Usage:
#   ./scripts/install-asus-service.sh [--dry-run] [-h|--help]
set -euo pipefail

trap 'printf "[rj-home-install] ERROR: command failed at line %s\n" "$LINENO" >&2' ERR

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="${HOME}/.local/bin"
CFG_DIR="${HOME}/.config/rj-home-skill"
DATA_DIR="${HOME}/.local/share/rj-home-skill"
UNIT_DIR="${HOME}/.config/systemd/user"
PC_DIR="${HOME}/.config/process-compose"
PC_CONFIG="${PC_DIR}/process-compose.yaml"
PC_PORT="${PROCESS_COMPOSE_PORT:-9001}"
PC_MCP_HOST="${PROCESS_COMPOSE_MCP_HOST:-127.0.0.1}"
DEFAULT_PUBLIC_URL="${PUBLIC_BASE_URL:-https://motog8power.bicolor-goanna.ts.net}"
ENV_FILE="${CFG_DIR}/env"
DRY_RUN=0

log() {
  printf '[rj-home-install] %s\n' "$*" >&2
}

die() {
  printf '[rj-home-install] ERROR: %s\n' "$*" >&2
  exit 1
}

usage() {
  sed -n '2,6p' "$0"
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      printf '[rj-home-install] ERROR: unknown argument: %s\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

for dep in cargo mise npm openssl curl systemctl; do
  command -v "$dep" >/dev/null 2>&1 || die "required dependency not found in PATH: ${dep}"
done

if [[ "$DRY_RUN" -eq 1 ]]; then
  log "[dry-run] repo=${REPO_ROOT} bin_dir=${BIN_DIR} env_file=${ENV_FILE} pc_config=${PC_CONFIG} pc_port=${PC_PORT}"
  exit 0
fi

mkdir -p "$BIN_DIR" "$CFG_DIR" "$DATA_DIR" "$UNIT_DIR" "${PC_DIR}/logs" "${REPO_ROOT}/.build/logs"

log "Ensuring process-compose is installed via mise..."
mise install process-compose
PC_BIN="$(mise which process-compose)"
ln -sf "$PC_BIN" "${BIN_DIR}/process-compose"

log "Building embedded React Web UI (web/dist)..."
if [[ ! -d "${REPO_ROOT}/web/node_modules" ]]; then
  npm --prefix "${REPO_ROOT}/web" ci
fi
npm --prefix "${REPO_ROOT}/web" run build

log "Building release binaries (rj-home-server, rj-home)..."
cargo build --release --manifest-path "${REPO_ROOT}/Cargo.toml" --workspace

install -m 0755 "${REPO_ROOT}/target/release/rj-home-server" "${BIN_DIR}/rj-home-server"
install -m 0755 "${REPO_ROOT}/target/release/rj-home" "${BIN_DIR}/rj-home"

if [[ ! -f "$ENV_FILE" ]]; then
  log "Creating initial fail-closed environment file at ${ENV_FILE}..."
  SECRET="$(openssl rand -hex 32)"
  cat >"$ENV_FILE" <<EOF
BIND_ADDR=0.0.0.0
PORT=8787
PUBLIC_BASE_URL=${DEFAULT_PUBLIC_URL}
# Set your Amazon Alexa Skill ID once created via 'mise run skill:deploy'.
# Verification stays fail-closed (true) until ALEXA_SKILL_ID is configured.
ALEXA_SKILL_ID=
ALEXA_VERIFY_REQUESTS=true
ALEXA_TIMESTAMP_TOLERANCE_SECS=150
STREAM_SIGNING_SECRET=${SECRET}
STREAM_TOKEN_TTL_SECS=21600
DATABASE_PATH=${DATA_DIR}/rj-home.db
YT_DLP_BIN=$(command -v yt-dlp || echo /usr/bin/yt-dlp)
YT_DLP_FORCE_IPV4=false
# YT_DLP_COOKIES_FILE=${CFG_DIR}/youtube-cookies.txt
FFMPEG_BIN=$(command -v ffmpeg || echo /usr/bin/ffmpeg)
LOG_LEVEL=info
LOG_FORMAT=json
DEFAULT_LOCALE=pt-BR
EOF
  chmod 0600 "$ENV_FILE"
else
  log "Preserving existing environment file at ${ENV_FILE}"
fi

if [[ ! -f "$PC_CONFIG" ]]; then
  log "Initializing unified host process-compose config at ${PC_CONFIG}..."
  cat >"$PC_CONFIG" <<EOF
version: "0.5"

log_location: ${PC_DIR}/logs/process-compose.log
log_level: info
log_length: 1000

mcp_server:
  host: "${PC_MCP_HOST}"
  port: 9002
  transport: "sse"
  expose_control_tools: true
  trusted_hosts:
    - "127.0.0.1"
    - "localhost"

processes:
  rj-home-migrate:
    working_dir: ${REPO_ROOT}
    command: |
      set -a
      [ -f "\$HOME/.config/rj-home-skill/env" ] && . "\$HOME/.config/rj-home-skill/env"
      [ -f ./.env ] && . ./.env
      set +a
      exec "\$HOME/.local/bin/rj-home-server" --migrate-only
    availability:
      restart: "no"

  rj-home-server:
    working_dir: ${REPO_ROOT}
    command: |
      set -a
      [ -f "\$HOME/.config/rj-home-skill/env" ] && . "\$HOME/.config/rj-home-skill/env"
      [ -f ./.env ] && . ./.env
      set +a
      exec "\$HOME/.local/bin/rj-home-server"
    depends_on:
      rj-home-migrate:
        condition: process_completed_successfully
    readiness_probe:
      http_get:
        host: 127.0.0.1
        port: 8787
        path: /readyz
      initial_delay_seconds: 1
      period_seconds: 15
      timeout_seconds: 5
      failure_threshold: 10
    liveness_probe:
      http_get:
        host: 127.0.0.1
        port: 8787
        path: /healthz
      initial_delay_seconds: 5
      period_seconds: 15
      timeout_seconds: 2
      failure_threshold: 3
    availability:
      restart: always
      backoff_seconds: 3
    shutdown:
      signal: 15
      timeout_seconds: 10
EOF
else
  log "Preserving existing unified host config at ${PC_CONFIG}"
fi

# Retire legacy per-app systemd unit if present.
if [[ -f "${UNIT_DIR}/rj-home-skill.service" ]]; then
  log "Retiring legacy rj-home-skill.service in favor of unified process-compose.service..."
  systemctl --user stop rj-home-skill.service || true
  systemctl --user disable rj-home-skill.service || true
  rm -f "${UNIT_DIR}/rj-home-skill.service"
fi

install -m 0644 "${REPO_ROOT}/deploy/process-compose.service" "${UNIT_DIR}/process-compose.service"
systemctl --user daemon-reload
systemctl --user enable process-compose.service

if systemctl --user is-active --quiet process-compose.service; then
  log "Restarting rj-home-migrate & rj-home-server inside running process-compose (port ${PC_PORT})..."
  "${BIN_DIR}/process-compose" process restart rj-home-migrate -p "$PC_PORT" || true
  "${BIN_DIR}/process-compose" process restart rj-home-server -p "$PC_PORT"
else
  log "Starting unified process-compose.service..."
  systemctl --user start process-compose.service
fi

for _ in $(seq 1 30); do
  if curl -fsS http://127.0.0.1:8787/healthz >/dev/null 2>&1; then
    log "rj-home-server is up and healthy inside process-compose.service (port ${PC_PORT})"
    "${BIN_DIR}/process-compose" process list -p "$PC_PORT" || true
    curl -fsS http://127.0.0.1:8787/readyz
    printf '\n'
    exit 0
  fi
  sleep 0.5
done

log "ERROR: rj-home-server did not become healthy in time"
systemctl --user status process-compose.service --no-pager >&2 || true
exit 1
