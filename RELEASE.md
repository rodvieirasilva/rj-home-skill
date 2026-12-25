# Release Process (`rj-home-skill`)

## 1. Versioning Strategy
- Follow Semantic Versioning (`vMAJOR.MINOR.PATCH`) in `Cargo.toml` (`[workspace.package].version`).
- Update `crates/rj-home-server/assets/openapi.json` (`info.version`) alongside `Cargo.toml`.

## 2. Pre-Release Checklist
Run the full automated verification suite before tagging:

```bash
mise run check
mise run audit
mise run test:live
mise run build
```

Verify all gates pass:
- `cargo fmt --all -- --check` (formatting)
- `cargo clippy --workspace --all-targets -- -D warnings` (lint)
- `jscpd` duplication check
- `cargo llvm-cov --workspace --fail-under-lines 80` (unit + integration + E2E coverage >= 80%)
- Live YouTube Alexa E2E test (`RJ_HOME_LIVE_TESTS=1`)
- `cargo audit` (no known CVEs)
- `gitleaks` (no leaked secrets in git history or workspace)
- SQLite migration dry-run on a fresh temp DB: `DATABASE_PATH=.build/dry-run.db mise run migrate && rm -f .build/dry-run.db`

## 3. Tagging & Deployment on `asus`
```bash
git tag -a vX.Y.Z -m "Release vX.Y.Z"
git push origin main --tags
mise run service:install
```

## 4. Post-Deploy Smoke Verification
```bash
curl -fsS http://127.0.0.1:8787/healthz
curl -fsS http://127.0.0.1:8787/readyz
curl -fsS http://127.0.0.1:8787/version
rj-home status --json
rj-home search "Daft Punk Get Lucky" --resolve-stream --json
```

## 5. Rollback Procedure
1. Check out the previous known-good tag (`git checkout vPREV`).
2. Re-run `mise run service:install` to rebuild and replace `~/.local/bin/rj-home-server` and `~/.local/bin/rj-home`.
3. If a future schema migration introduced breaking columns, restore the pre-release SQLite backup (`~/.local/share/rj-home-skill/rj-home.db.bak`) before restarting `rj-home-server` (`process-compose process restart rj-home-server -p 9001`).
4. Confirm `/healthz` and `/version` report the rolled-back commit SHA.
