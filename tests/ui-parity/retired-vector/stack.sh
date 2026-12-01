#!/usr/bin/env bash
# A throwaway non-Docker desk for the UI parity run: a fresh `desk_ui_<pid>` database seeded as
# `deskctl migrate --seed`, the API (serving apps/desk-web/dist), the account worker and the fixture
# research worker. Runs until it is signalled, then stops the processes and drops the database.
# Needs: pnpm build, a built deskctl, `uv sync --frozen`, and the dev roles from scripts/dev-db.sh.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
port="${DESK_E2E_PORT:-18473}"
deskctl="${DESKCTL:-$root/target/U/debug/deskctl}"
state="$root/tests/ui-parity/results/stack"
db="desk_ui_$$"
pids=()

cleanup() {
  trap - EXIT INT TERM
  for pid in ${pids[@]+"${pids[@]}"}; do kill "$pid" 2>/dev/null || true; done
  wait 2>/dev/null || true
  dropdb --force --if-exists -h localhost "$db"
  rm -rf "$state/sim" "$state/service_token" "$state/setup_token" "$state/database"
}
trap cleanup EXIT
trap 'exit 0' INT TERM

mkdir -p "$state/sim"
export DESK_FIXTURES_DIR="$root/fixtures" DESK_STRATEGIES_DIR="$root/strategies"
openssl rand -hex 32 >"$state/setup_token"
openssl rand -hex 32 >"$state/service_token"
echo "$db" >"$state/database"

createdb -h localhost "$db"
"$deskctl" migrate --load-reference --seed --setup-token-file "$state/setup_token" \
  --database-url "postgres://localhost:5432/$db" >"$state/migrate.log" 2>&1

DESK_DATABASE_URL="postgres://desk_api:dev@localhost:5432/$db" DESK_WEB_DIR="$root/apps/desk-web/dist" \
  DESK_SERVICE_TOKEN_FILE="$state/service_token" \
  "$deskctl" serve --listen "127.0.0.1:$port" >"$state/api.log" 2>&1 &
pids+=($!)
for _ in $(seq 200); do
  curl -fs "http://127.0.0.1:$port/v1/health" >/dev/null 2>&1 && break
  sleep 0.1
done

DESK_DATABASE_URL="postgres://desk_worker:dev@localhost:5432/$db" DESK_SIM_STATE_DIR="$state/sim" \
  "$deskctl" worker --gateway simulator >"$state/worker.log" 2>&1 &
pids+=($!)

(
  cd "$root/services/research-worker"
  DESK_API_URL="http://127.0.0.1:$port" DESK_SERVICE_TOKEN_FILE="$state/service_token" \
    DESK_RESEARCH_DSN="host=localhost port=5432 dbname=$db user=desk_research password=dev" \
    exec .venv/bin/research-worker --provider fixture
) >"$state/research.log" 2>&1 &
pids+=($!)

wait
