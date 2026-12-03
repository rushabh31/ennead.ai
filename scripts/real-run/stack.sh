#!/usr/bin/env bash
# Throwaway stack for a run against REAL Alpaca paper and Groq. Never live: DESK_LIVE_TRADING is unset.
# Usage: stack.sh up | worker fg|bg [extra env...] | worker-sim | research fixture|profile | stop
# State (tokens, logs, pids, db name) lives in $REAL_RUN_DIR (default .stack-state/real-run, git-ignored).
# Key files are passed by path or read inside the command; nothing here prints them. The research worker takes
# its model key from the environment only, so that one is visible to `ps` on this machine while it starts.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"; root="$(cd "$here/../.." && pwd)"
run="${REAL_RUN_DIR:-$root/.stack-state/real-run}"; mkdir -p "$run/sim"
deskctl="${DESKCTL:-$root/target/bd/debug/deskctl}"
sec="$root/deploy/secrets"
cmd="${1:-}"; shift || true
case "$cmd" in
up)
  # REAL_RUN_DB=<name> or REAL_RUN_EVIDENCE=1 reuses one durable database (scripts/real-run/evidence.py).
  read -r db steps < <(python3 "$here/evidence.py" plan) || exit 1
  echo "$db" >"$run/db"
  rm -f "$run/cookies.txt" "$run"/*.pid; : >"$run/worker.log"; : >"$run/research-profile.log"
  openssl rand -hex 32 >"$run/setup_token"; openssl rand -hex 32 >"$run/service_token"
  chmod 600 "$run/setup_token" "$run/service_token"
  case " $steps " in *" create "*) createdb -h localhost "$db" ;; esac
  # --seed is a no-op once R-1042 exists (deskctl seeds once), so an interrupted first `up` heals on the next one.
  DESK_FIXTURES_DIR="$root/fixtures" DESK_STRATEGIES_DIR="$root/strategies" \
    "$deskctl" migrate --load-reference --seed --setup-token-file "$run/setup_token" \
    --database-url "postgres://localhost:5432/$db" >"$run/migrate.log" 2>&1 || { tail -30 "$run/migrate.log"; exit 1; }
  case " $steps " in *" token "*) # a reused database: the seed stored no token, so register this run's one
    DESK_FIXTURES_DIR="$root/fixtures" "$deskctl" register-setup-token "$run/setup_token" \
      --database-url "postgres://localhost:5432/$db" >>"$run/migrate.log" 2>&1 || { tail -30 "$run/migrate.log"; exit 1; } ;;
  esac
  port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')"
  echo "http://127.0.0.1:$port" >"$run/base_url"
  nohup env -u DESK_LIVE_TRADING DESK_DATABASE_URL="postgres://desk_api:dev@localhost:5432/$db" \
    DESK_FIXTURES_DIR="$root/fixtures" DESK_STRATEGIES_DIR="$root/strategies" \
    DESK_SERVICE_TOKEN_FILE="$run/service_token" DESK_ALPACA_CHECK=worker DESK_WEB_DIR="$root/apps/desk-web/dist" \
    "$deskctl" serve --listen "127.0.0.1:$port" >"$run/api.log" 2>&1 &
  echo $! >"$run/api.pid"
  for _ in $(seq 300); do curl -fs "http://127.0.0.1:$port/v1/health" >/dev/null 2>&1 && break; sleep 0.1; done
  curl -fs "http://127.0.0.1:$port/v1/health" >/dev/null || { tail -30 "$run/api.log"; exit 1; }
  echo "db=$db url=http://127.0.0.1:$port"
  ;;
worker)
  how="${1:-fg}"; shift || true
  db="$(cat "$run/db")"
  envs=(DESK_DATABASE_URL="postgres://desk_worker:dev@localhost:5432/$db" DESK_SIM_STATE_DIR="$run/sim"
    DESK_FIXTURES_DIR="$root/fixtures" DESK_STRATEGIES_DIR="$root/strategies"
    DESK_GATEWAY=alpaca-paper DESK_RECONCILE_SECS=20 DESK_WORKER_ID=paper-e2e
    DESK_ALPACA_KEY_ID_FILE="$sec/alpaca_key_id" DESK_ALPACA_SECRET_FILE="$sec/alpaca_secret"
    DESK_ALPACA_SYMBOL_MAP="$(cat "$run/symbol_map")")
  for kv in "$@"; do # extra settings, but never the live flag or another gateway
    case "$kv" in DESK_LIVE_TRADING=*|DESK_GATEWAY=*) echo "refused: $kv" >&2; exit 2 ;; *) envs+=("$kv") ;; esac
  done
  if [ "$how" = bg ]; then
    nohup env -u DESK_LIVE_TRADING "${envs[@]}" "$deskctl" worker --gateway alpaca-paper >>"$run/worker.log" 2>&1 &
    echo $! >"$run/worker.pid"; echo "worker pid $(cat "$run/worker.pid")"
  else
    env -u DESK_LIVE_TRADING "${envs[@]}" "$deskctl" worker --gateway alpaca-paper 2>&1 | tee -a "$run/worker.log" | tail -15
  fi
  ;;
worker-sim)
  db="$(cat "$run/db")"
  nohup env -u DESK_LIVE_TRADING DESK_DATABASE_URL="postgres://desk_worker:dev@localhost:5432/$db" DESK_SIM_STATE_DIR="$run/sim" \
    DESK_FIXTURES_DIR="$root/fixtures" DESK_STRATEGIES_DIR="$root/strategies" DESK_RECONCILE_SECS=5 \
    "$deskctl" worker --gateway simulator >>"$run/worker.log" 2>&1 &
  echo $! >"$run/worker.pid"; echo "simulator worker pid $(cat "$run/worker.pid")"
  ;;
research)
  mode="${1:-fixture}"; db="$(cat "$run/db")"
  [ -f "$run/research.pid" ] && kill "$(cat "$run/research.pid")" 2>/dev/null || true
  cd "$root/services/research-worker"
  extra=()
  if [ "$mode" = profile ]; then
    extra=(DESK_AUTONOMOUS_TEAM=enabled DESK_PRICE_TABLE="$here/prices.json" DESK_ALLOW_MODEL_EGRESS=1 DESK_MODEL_KEY_GROQ="$(cat "$sec/model_groq")")
    [ -f "$sec/model_anthropic" ] && extra+=(DESK_MODEL_KEY_ANTHROPIC="$(cat "$sec/model_anthropic")")
  fi
  nohup env -u DESK_LIVE_TRADING DESK_FIXTURES_DIR="$root/fixtures" DESK_STRATEGIES_DIR="$root/strategies" \
    DESK_API_URL="$(cat "$run/base_url")" DESK_SERVICE_TOKEN_FILE="$run/service_token" \
    DESK_RESEARCH_DSN="host=localhost port=5432 dbname=$db user=desk_research password=dev" ${extra[@]+"${extra[@]}"} \
    .venv/bin/research-worker --provider "$mode" >>"$run/research-$mode.log" 2>&1 &
  echo $! >"$run/research.pid"; echo "research ($mode) pid $!"
  ;;
stop)
  for f in research.pid worker.pid api.pid; do [ -f "$run/$f" ] && kill "$(cat "$run/$f")" 2>/dev/null || true; done
  echo stopped
  ;;
*) echo "usage: stack.sh up | worker fg|bg | research fixture|profile | stop" >&2; exit 2 ;;
esac
