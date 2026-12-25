#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="${HOME}/.local/bin"
CFG_DIR="${HOME}/.config/rj-home-skill"
DATA_DIR="${HOME}/.local/share/rj-home-skill"
UNIT_DIR="${HOME}/.config/systemd/user"
ENV_FILE="${CFG_DIR}/env"

log() {
	printf '[rj-home-install] %s\n' "$*" >&2
}

mkdir -p "$BIN_DIR" "$CFG_DIR" "$DATA_DIR" "$UNIT_DIR" "${REPO_ROOT}/.build/logs"

log "Ensuring process-compose is installed via mise..."
mise install process-compose
PC_BIN="$(mise which process-compose)"
ln -sf "$PC_BIN" "${BIN_DIR}/process-compose"

log "Building release binaries (rj-home-server, rj-home)..."
cargo build --release --manifest-path "${REPO_ROOT}/Cargo.toml" --workspace

install -m 0755 "${REPO_ROOT}/target/release/rj-home-server" "${BIN_DIR}/rj-home-server"
install -m 0755 "${REPO_ROOT}/target/release/rj-home" "${BIN_DIR}/rj-home"

if [[ ! -f "$ENV_FILE" ]]; then
	log "Creating initial environment file at ${ENV_FILE}..."
	SECRET="$(openssl rand -hex 32)"
	cat >"$ENV_FILE" <<EOF
BIND_ADDR=0.0.0.0
PORT=8787
PUBLIC_BASE_URL=https://motog8power.bicolor-goanna.ts.net
# Set your Amazon Alexa Skill ID once created in Alexa Developer Console, then set ALEXA_VERIFY_REQUESTS=true
ALEXA_SKILL_ID=
ALEXA_VERIFY_REQUESTS=false
ALEXA_TIMESTAMP_TOLERANCE_SECS=150
STREAM_SIGNING_SECRET=${SECRET}
STREAM_TOKEN_TTL_SECS=21600
DATABASE_PATH=${DATA_DIR}/rj-home.db
YT_DLP_BIN=$(command -v yt-dlp || echo /usr/bin/yt-dlp)
FFMPEG_BIN=$(command -v ffmpeg || echo /usr/bin/ffmpeg)
LOG_LEVEL=info
LOG_FORMAT=json
DEFAULT_LOCALE=pt-BR
EOF
	chmod 0600 "$ENV_FILE"
else
	log "Preserving existing environment file at ${ENV_FILE}"
fi

install -m 0644 "${REPO_ROOT}/deploy/rj-home-skill.service" "${UNIT_DIR}/rj-home-skill.service"

log "Reloading and restarting process-compose systemd user service (rj-home-skill.service)..."
systemctl --user daemon-reload
systemctl --user enable --now rj-home-skill.service
systemctl --user restart rj-home-skill.service

for _ in $(seq 1 30); do
	if curl -fsS http://127.0.0.1:8787/healthz >/dev/null 2>&1; then
		log "rj-home-skill is up and healthy via process-compose on http://127.0.0.1:8787"
		"${BIN_DIR}/process-compose" process list -p 9087 || true
		curl -fsS http://127.0.0.1:8787/readyz
		printf '\n'
		exit 0
	fi
	sleep 0.5
done

log "ERROR: rj-home-skill did not become healthy in time"
systemctl --user status rj-home-skill.service --no-pager >&2 || true
exit 1
