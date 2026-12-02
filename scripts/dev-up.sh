#!/usr/bin/env bash
# One command to run the whole desk locally (paper, simulator, fixture model).
#   scripts/dev-up.sh           start everything; keeps desk_dev data if it already exists
#   scripts/dev-up.sh --fresh   drop and recreate desk_dev first (destructive)
#   scripts/dev-up.sh --kill-stale   first stop a stale `deskctl serve` / vite holding 8080 / 5173
#   scripts/dev-up.sh --mock    only the UI with VITE_MOCK=1 (no database, no cargo, no backend)
# Ctrl-C stops all four processes. Logs go to .dev-logs/.
# Refuses to start if 8080 or 5173 is already in use (a stale process would answer the readiness probe).
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
export DATABASE_URL="${DATABASE_URL:-postgres://localhost:5432/desk_dev}"
export DESK_FIXTURES_DIR="${DESK_FIXTURES_DIR:-$PWD/fixtures}"
export DESK_STRATEGIES_DIR="${DESK_STRATEGIES_DIR:-$PWD/strategies}"
unset DESK_LIVE_TRADING   # paper only

fresh=0; kill_stale=0; mock=0
for arg in "$@"; do
  case "$arg" in
    --fresh) fresh=1 ;;
    --kill-stale) kill_stale=1 ;;
    --mock) mock=1 ;;
    *) echo "unknown option: $arg (use --fresh, --kill-stale, --mock)" >&2; exit 2 ;;
  esac
done
logs=.dev-logs; mkdir -p "$logs"

# Preflight: a process already listening on our ports would satisfy the readiness probe and hide a dead API.
check_port() {
  local port=$1 pid cmd started
  pid=$(lsof -nP -iTCP:"$port" -sTCP:LISTEN -t 2>/dev/null | head -1 || true)
  [ -n "$pid" ] || return 0
  cmd=$(ps -p "$pid" -o command= 2>/dev/null || echo "?")
  started=$(ps -p "$pid" -o lstart= 2>/dev/null || echo "?")
  if [ "$kill_stale" = 1 ] && printf '%s' "$cmd" | grep -Eq 'deskctl serve|vite'; then
    echo "stopping stale PID $pid on port $port ($cmd)"
    kill "$pid" 2>/dev/null || true
    for _ in 1 2 3 4 5 6 7 8 9 10; do kill -0 "$pid" 2>/dev/null || return 0; sleep 0.5; done
    echo "PID $pid did not exit; stop it yourself: kill -9 $pid" >&2; exit 1
  fi
  echo "port $port is held by PID $pid ($cmd, started $started); stop it with: kill $pid" >&2
  [ "$kill_stale" = 1 ] && echo "--kill-stale only stops deskctl serve / vite; this one is something else." >&2
  exit 1
}
if [ "$mock" = 1 ]; then check_port 5173; else check_port 8080; check_port 5173; fi

if [ "$mock" = 1 ]; then
  echo "==> UI (mock mode, no backend)"
  ( cd apps/desk-web && pnpm install --frozen-lockfile >/dev/null && VITE_MOCK=1 exec pnpm dev --host 127.0.0.1 --port 5173 ) >"$logs/web.log" 2>&1 &
  mock_pid=$!
  trap 'kill "$mock_pid" 2>/dev/null || true; wait 2>/dev/null || true' EXIT INT TERM HUP
  for _ in $(seq 1 60); do
    curl -s -o /dev/null http://127.0.0.1:5173/ && break
    kill -0 "$mock_pid" 2>/dev/null || { echo "UI died; tail of $logs/web.log:" >&2; tail -5 "$logs/web.log" >&2; exit 1; }
    sleep 1
  done
  echo "Mock UI: http://127.0.0.1:5173/   Ctrl-C to stop. Log: $logs/web.log"
  wait "$mock_pid"; exit 0
fi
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
trap cleanup EXIT INT TERM HUP

echo "==> API"
DESK_DATABASE_URL=postgres://desk_api:dev@localhost:5432/desk_dev "$deskctl" serve >"$logs/api.log" 2>&1 &
pids+=($!)
api_ready=0
for _ in $(seq 1 60); do
  kill -0 "${pids[0]}" 2>/dev/null || { echo "API died; tail of $logs/api.log:" >&2; tail -5 "$logs/api.log" >&2; exit 1; }
  if [ "$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:8080/v1/health || true)" = 200 ]; then api_ready=1; break; fi
  sleep 1
done
[ "$api_ready" = 1 ] || { echo "API not healthy after 60 s; tail of $logs/api.log:" >&2; tail -5 "$logs/api.log" >&2; exit 1; }

echo "==> Account worker (simulator)"
DESK_DATABASE_URL=postgres://desk_worker:dev@localhost:5432/desk_dev "$deskctl" worker --gateway simulator >"$logs/worker.log" 2>&1 &
pids+=($!)

echo "==> Research worker (fixture model)"
( cd services/research-worker && DESK_API_URL=http://127.0.0.1:8080 \
  DESK_RESEARCH_DSN="host=localhost dbname=desk_dev user=desk_research password=dev" \
  exec uv run --frozen research-worker --provider fixture ) >"$logs/research.log" 2>&1 &
pids+=($!)
research_pid=$!
for _ in $(seq 1 20); do
  if grep -q 'UNAUTHENTICATED' "$logs/research.log" 2>/dev/null; then
    echo "research worker got 401 UNAUTHENTICATED: service token mismatch with the API (stale process?). See $logs/research.log" >&2
    exit 1
  fi
  kill -0 "$research_pid" 2>/dev/null || { echo "research worker died; tail of $logs/research.log:" >&2; tail -5 "$logs/research.log" >&2; exit 1; }
  sleep 1
done

echo "==> UI"
( cd apps/desk-web && pnpm install --frozen-lockfile >/dev/null && exec pnpm dev --host 127.0.0.1 --port 5173 ) >"$logs/web.log" 2>&1 &
pids+=($!)
for _ in $(seq 1 60); do curl -s -o /dev/null http://127.0.0.1:5173/ && break; sleep 1; done

echo
echo "Desk is up. Open this one-use sign-in link (valid 24 h):"
echo "  ${setup_url:-http://127.0.0.1:5173/setup?token=<see scripts/dev-seed.sh output>}"
echo "Logs: $logs/{api,worker,research,web}.log   Ctrl-C to stop everything."
wait
