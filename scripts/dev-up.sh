#!/usr/bin/env bash
# One command to run the whole desk locally (paper, simulator, fixture model).
#   scripts/dev-up.sh           start everything; keeps desk_dev data if it already exists
#   scripts/dev-up.sh --fresh   drop and recreate desk_dev first (destructive)
# Ctrl-C stops all four processes. Logs go to .dev-logs/.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
export DATABASE_URL="${DATABASE_URL:-postgres://localhost:5432/desk_dev}"
export DESK_FIXTURES_DIR="${DESK_FIXTURES_DIR:-$PWD/fixtures}"
export DESK_STRATEGIES_DIR="${DESK_STRATEGIES_DIR:-$PWD/strategies}"
unset DESK_LIVE_TRADING   # paper only

fresh=0; [ "${1:-}" = "--fresh" ] && fresh=1
logs=.dev-logs; mkdir -p "$logs"
admin_url="${DATABASE_URL%/desk_dev*}/postgres"

echo "==> PostgreSQL"
pg_isready -q -d "$admin_url" || { brew services start postgresql@16; sleep 3; }
pg_isready -q -d "$admin_url" || { echo "PostgreSQL did not start" >&2; exit 1; }

echo "==> Database"
exists=$(psql -X -tAq -d "$admin_url" -c "SELECT 1 FROM pg_database WHERE datname='desk_dev'" || true)
if [ "$fresh" = 1 ] || [ "$exists" != 1 ]; then
  scripts/dev-db.sh
else
  echo "desk_dev exists; keeping it (use --fresh to recreate)"
fi

echo "==> Build deskctl (first build is slow)"
cargo build -q -p deskctl --locked
deskctl="${CARGO_TARGET_DIR:-target}/debug/deskctl"

echo "==> Seed + setup URL"
seed_out=$(scripts/dev-seed.sh)
setup_url=$(printf '%s\n' "$seed_out" | grep -Eo 'http://[^ ]+/setup\?token=[0-9a-f]+' | tail -1)

export DESK_SERVICE_TOKEN_FILE="$(mktemp)"; openssl rand -hex 32 > "$DESK_SERVICE_TOKEN_FILE"

pids=()
cleanup() { echo; echo "Stopping..."; kill "${pids[@]}" 2>/dev/null || true; rm -f "$DESK_SERVICE_TOKEN_FILE"; wait 2>/dev/null || true; }
trap cleanup EXIT INT TERM

echo "==> API"
DESK_DATABASE_URL=postgres://desk_api:dev@localhost:5432/desk_dev "$deskctl" serve >"$logs/api.log" 2>&1 &
pids+=($!)
for _ in $(seq 1 60); do curl -s -o /dev/null http://127.0.0.1:8080/ && break; kill -0 "${pids[0]}" 2>/dev/null || { echo "API died; see $logs/api.log" >&2; exit 1; }; sleep 1; done

echo "==> Account worker (simulator)"
DESK_DATABASE_URL=postgres://desk_worker:dev@localhost:5432/desk_dev "$deskctl" worker --gateway simulator >"$logs/worker.log" 2>&1 &
pids+=($!)

echo "==> Research worker (fixture model)"
( cd services/research-worker && DESK_API_URL=http://127.0.0.1:8080 \
  DESK_RESEARCH_DSN="host=localhost dbname=desk_dev user=desk_research password=dev" \
  exec uv run --frozen research-worker --provider fixture ) >"$logs/research.log" 2>&1 &
pids+=($!)

echo "==> UI"
( cd apps/desk-web && pnpm install --frozen-lockfile >/dev/null && exec pnpm dev --host 127.0.0.1 --port 5173 ) >"$logs/web.log" 2>&1 &
pids+=($!)
for _ in $(seq 1 60); do curl -s -o /dev/null http://127.0.0.1:5173/ && break; sleep 1; done

echo
echo "Desk is up. Open this one-use sign-in link (valid 24 h):"
echo "  ${setup_url:-http://127.0.0.1:5173/setup?token=<see scripts/dev-seed.sh output>}"
echo "Logs: $logs/{api,worker,research,web}.log   Ctrl-C to stop everything."
wait
