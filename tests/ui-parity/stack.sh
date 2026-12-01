#!/usr/bin/env bash
# A throwaway, non-Docker desk for driving the web app against the REAL backend.
#
#   tests/ui-parity/stack.sh up            start the stack, print its URLs, run until signalled
#   tests/ui-parity/stack.sh test [args]   run the Playwright stack suite (phase "off" with the operator flag
#                                          unset, then phase "live" with DESK_LIVE_TRADING=enabled), each on a
#                                          fresh stack; extra args go to `playwright test`
#   STACK_PHASE=off|live tests/ui-parity/stack.sh test [args]   only one phase
#
# Each start creates a fresh database `desk_ui_<pid>_<n>` (never desk_dev), migrates and seeds it
# (`deskctl migrate --load-reference --seed`), then starts on 127.0.0.1 with ephemeral ports: desk-api
# (serving the web app built WITHOUT mock mode, so same-origin), the account worker (simulator gateway)
# and the research worker (fixture model provider). Everything, processes and database, is removed on exit,
# also on failure. Needs PostgreSQL running with the dev roles from scripts/dev-db.sh, `uv sync --frozen` in
# services/research-worker and `pnpm install` in apps/desk-web.
#
# Target 2 (rulings §13): a fresh database seeds only the golden @3 mandate, so after start-up the script signs in
# with the one-use setup link, creates and activates a second paper mandate on "Event continuation" (a new mandate
# pins event-continuation@5, whose runnable_fixtures include earnings-session-t2) and hands the signed-in session to
# Playwright as $STACK_RUN_DIR/playwright-auth.json (the file e2e/stack/global-setup.ts reuses), because the link
# works once. If the server still pins @3 the script says so; STACK_REQUIRE_T2=1 makes that fatal. STACK_NO_T2=1 skips
# the step (the setup link is then left for Playwright).
#
# Env: DESKCTL (default target/be-live/debug/deskctl, built if missing), STACK_NO_BUILD=1 (skip cargo build),
#      STACK_NO_WEB_BUILD=1 (reuse the previous web build), STACK_NO_T2=1, STACK_REQUIRE_T2=1.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"
state="${STACK_STATE_DIR:-$root/tests/ui-parity/results/stack}"
deskctl="${DESKCTL:-$root/target/be-live/debug/deskctl}"
web_out="$state/web-dist"
pgurl="postgres://localhost:5432"
pids=()
dbs=()
seq=0

log() { echo "[stack] $*" >&2; }

stop_stack() {
  for pid in ${pids[@]+"${pids[@]}"}; do kill "$pid" 2>/dev/null || true; done
  for pid in ${pids[@]+"${pids[@]}"}; do
    for _ in $(seq 50); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
    kill -9 "$pid" 2>/dev/null || true
  done
  pids=()
  for db in ${dbs[@]+"${dbs[@]}"}; do dropdb --force --if-exists -h localhost "$db" 2>/dev/null || true; done
  dbs=()
  rm -rf "$state/run"
}
cleanup() { trap - EXIT INT TERM; stop_stack; }
trap cleanup EXIT
trap 'exit 130' INT TERM

free_port() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])'; }

build_binaries() {
  if [ -z "${STACK_NO_BUILD:-}" ]; then
    # one shared target directory, as for every other task; never `cargo clean`
    if pgrep -x cargo >/dev/null; then log "waiting for another cargo process to finish"; fi
    for _ in $(seq 360); do pgrep -x cargo >/dev/null || break; sleep 10; done
    (cd "$root" && CARGO_TARGET_DIR="$root/target/be-live" CARGO_BUILD_JOBS=2 cargo build -p deskctl --locked) >&2
  fi
  [ -x "$deskctl" ] || { echo "no deskctl at $deskctl" >&2; exit 1; }
  if [ -z "${STACK_NO_WEB_BUILD:-}" ]; then
    # the real build: VITE_MOCK is deliberately unset, so src/mocks is never installed
    (cd "$root/apps/desk-web" && env -u VITE_MOCK pnpm exec vite build --outDir "$web_out" --emptyOutDir --logLevel warn) >&2
  fi
  [ -f "$web_out/index.html" ] || { echo "no web build at $web_out" >&2; exit 1; }
}

# start_stack <live: 0|1>  -> sets STACK_URL, STACK_DB, STACK_SETUP_TOKEN_FILE, STACK_STATE
start_stack() {
  local live="$1" port db run
  seq=$((seq + 1))
  run="$state/run"
  rm -rf "$run"
  mkdir -p "$run/sim"
  db="desk_ui_$$_$seq"
  dbs+=("$db")
  port="$(free_port)"
  export DESK_FIXTURES_DIR="$root/fixtures" DESK_STRATEGIES_DIR="$root/strategies"
  openssl rand -hex 32 >"$run/setup_token"
  openssl rand -hex 32 >"$run/service_token"

  createdb -h localhost "$db"
  "$deskctl" migrate --load-reference --seed --setup-token-file "$run/setup_token" \
    --database-url "$pgurl/$db" >"$run/migrate.log" 2>&1 || { cat "$run/migrate.log" >&2; exit 1; }

  local flag=()
  if [ "$live" = 1 ]; then flag=(DESK_LIVE_TRADING=enabled); fi

  env DESK_DATABASE_URL="postgres://desk_api:dev@localhost:5432/$db" DESK_WEB_DIR="$web_out" \
    DESK_SERVICE_TOKEN_FILE="$run/service_token" ${flag[@]+"${flag[@]}"} \
    "$deskctl" serve --listen "127.0.0.1:$port" >"$run/api.log" 2>&1 &
  pids+=($!)
  local ok=""
  for _ in $(seq 300); do
    if curl -fs "http://127.0.0.1:$port/v1/health" >/dev/null 2>&1; then ok=1; break; fi
    kill -0 "${pids[${#pids[@]}-1]}" 2>/dev/null || break
    sleep 0.1
  done
  [ -n "$ok" ] || { echo "desk-api did not become healthy" >&2; tail -30 "$run/api.log" >&2; exit 1; }

  env DESK_DATABASE_URL="postgres://desk_worker:dev@localhost:5432/$db" DESK_SIM_STATE_DIR="$run/sim" \
    DESK_RECONCILE_SECS=1 ${flag[@]+"${flag[@]}"} \
    "$deskctl" worker --gateway simulator >"$run/worker.log" 2>&1 &
  pids+=($!)

  (
    cd "$root/services/research-worker"
    exec env DESK_API_URL="http://127.0.0.1:$port" DESK_SERVICE_TOKEN_FILE="$run/service_token" \
      DESK_RESEARCH_DSN="host=localhost port=5432 dbname=$db user=desk_research password=dev" \
      .venv/bin/research-worker --provider fixture
  ) >"$run/research.log" 2>&1 &
  pids+=($!)

  # healthy: the API answers ready, and the two workers are still alive a moment later
  for _ in $(seq 100); do
    curl -fs "http://127.0.0.1:$port/v1/health" | grep -q '"ready":true' && break
    sleep 0.1
  done
  sleep 1
  for pid in "${pids[@]}"; do
    kill -0 "$pid" 2>/dev/null || { echo "a stack process exited early; see $run/*.log" >&2; tail -20 "$run"/*.log >&2; exit 1; }
  done
  export STACK_URL="http://127.0.0.1:$port" STACK_DB="$db" STACK_SETUP_TOKEN_FILE="$run/setup_token" STACK_RUN_DIR="$run"
  export STACK_LIVE_FLAG="$live"
  log "up: $STACK_URL  database=$db  live_flag=$live  logs=$run"
}

# seed_t2_mandate: sign in through the setup link, create and activate an "Event continuation" paper mandate (pinned to
# event-continuation@5 by the server) and save the session as Playwright storage state. Reads STACK_URL,
# STACK_SETUP_TOKEN_FILE and STACK_RUN_DIR. Exit 3: the server pinned something other than @5.
seed_t2_mandate() {
  python3 -I - "$STACK_URL" "$STACK_SETUP_TOKEN_FILE" "$STACK_RUN_DIR/playwright-auth.json" <<'PY'
import http.cookiejar, json, sys, urllib.error, urllib.parse, urllib.request, uuid

base, token_file, auth_out = sys.argv[1:4]
jar = http.cookiejar.CookieJar()

class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None

opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar), NoRedirect)

def call(method, path, body=None, headers=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(base + path, data=data, method=method)
    if data is not None:
        req.add_header("Content-Type", "application/json")
    for k, v in (headers or {}).items():
        req.add_header(k, v)
    try:
        with opener.open(req) as r:
            raw = r.read()
            return r.status, (json.loads(raw) if raw else None)
    except urllib.error.HTTPError as e:
        raw = e.read()
        try:
            return e.code, json.loads(raw)
        except ValueError:
            return e.code, raw.decode(errors="replace")

token = open(token_file).read().strip()
status, _ = call("GET", "/setup?token=" + urllib.parse.quote(token))
if status != 303:
    sys.exit(f"setup link answered {status}")
status, me = call("GET", "/v1/me")
if status != 200:
    sys.exit(f"GET /v1/me answered {status} after the setup link")
paper = next(a for a in me["accounts"] if a["environment"] == "paper")
status, listed = call("GET", f"/v1/accounts/{paper['account_id']}/mandates")
seed = listed["items"][0]
fields = {k: seed[k] for k in ("capital", "planned_loss", "stress_limit", "daily_loss", "daily_model_budget", "authority")}
body = {**fields, "name": "Event-driven equities · Target 2", "strategy": "Event continuation"}
if seed.get("policy") is not None:
    body["policy"] = seed["policy"]
status, made = call("POST", f"/v1/accounts/{paper['account_id']}/mandates", body, {"Idempotency-Key": str(uuid.uuid4())})
if status not in (200, 201):
    sys.exit(f"createMandate answered {status}: {made}")
status, active = call(
    "POST",
    f"/v1/mandates/{made['mandate_id']}/activate",
    {"policy_digest": made["policy_digest"]},
    {"If-Match": f'"{made["revision"]}"', "Idempotency-Key": str(uuid.uuid4())},
)
if status not in (200, 201):
    sys.exit(f"activateMandate answered {status}: {active}")

# Playwright storage state (what e2e/stack/global-setup.ts reuses instead of the spent setup link)
cookies = [
    {
        "name": c.name,
        "value": c.value,
        "domain": c.domain.lstrip("."),
        "path": c.path or "/",
        "expires": c.expires if c.expires else -1,
        "httpOnly": bool(c.has_nonstandard_attr("HttpOnly") or c.has_nonstandard_attr("httponly")),
        "secure": bool(c.secure),
        "sameSite": "Lax",
    }
    for c in jar
]
with open(auth_out, "w") as f:
    json.dump({"cookies": cookies, "origins": []}, f)

pins = (active or made).get("strategy_version_ids") or made.get("strategy_version_ids") or []
fixtures = (active or made).get("runnable_fixtures") or []
print(f"[stack] Target 2 mandate {made['mandate_id']}: pins {pins}, runnable_fixtures {fixtures}", file=sys.stderr)
if "event-continuation@5" not in pins:
    sys.exit(3)
PY
}

# after start_stack: the @5 mandate (see the header); a missing @5 is fatal only with STACK_REQUIRE_T2=1
prepare_t2() {
  [ -n "${STACK_NO_T2:-}" ] && return 0
  local rc=0
  seed_t2_mandate || rc=$?
  if [ "$rc" = 3 ]; then
    log "the server pinned the new Event continuation mandate to something other than event-continuation@5; t2-fixture parity will not run on it"
    [ -n "${STACK_REQUIRE_T2:-}" ] && exit 1
  elif [ "$rc" != 0 ]; then
    echo "creating the Target 2 mandate failed (exit $rc)" >&2
    exit 1
  fi
}

cmd="${1:-up}"
[ $# -gt 0 ] && shift || true
mkdir -p "$state"
case "$cmd" in
  up)
    build_binaries
    start_stack "${STACK_LIVE_FLAG:-0}"
    prepare_t2
    echo "app:  $STACK_URL/"
    echo "api:  $STACK_URL/v1/health"
    echo "db:   $STACK_DB"
    if [ -n "${STACK_NO_T2:-}" ]; then
      echo "setup link (one use): $STACK_URL/setup?token=$(cat "$STACK_SETUP_TOKEN_FILE")"
    else
      echo "signed-in session (setup link already used): $STACK_RUN_DIR/playwright-auth.json"
    fi
    wait
    ;;
  test)
    build_binaries
    rc=0
    for phase in ${STACK_PHASE:-off live}; do
      live=0; [ "$phase" = live ] && live=1
      start_stack "$live"
      prepare_t2
      (cd "$root/apps/desk-web" && STACK_PHASE="$phase" pnpm exec playwright test -c playwright.stack.config.ts "$@") || rc=$?
      stop_stack
    done
    exit "$rc"
    ;;
  *)
    echo "usage: $0 up | test [playwright args]" >&2
    exit 2
    ;;
esac
