#!/bin/sh
# Tests for ./ennead (design section 9.2). Plain sh, a stub docker first on PATH, no network.
# Each case runs a copy of the script in a fresh temporary root with copies of the compose files
# only: the real deploy/.env and deploy/secrets are never read or touched.
#   sh tests/cli/test_ennead.sh
# Checks are single-quoted on purpose: `check` evaluates them later.
# shellcheck disable=SC2016,SC2034,SC2163
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
PTY="python3 $HERE/pty_run.py"
PAPER_ID=PKTESTPAPERID123
PAPER_SECRET=papersecretXYZ789
LIVE_ID=AKTESTLIVEID456
LIVE_SECRET=livesecretQRS321
PASS=0
FAIL=0
BASE_PATH=$PATH

ok() { PASS=$((PASS + 1)); }
bad() { FAIL=$((FAIL + 1)); printf 'FAIL [%s] %s\n' "$CASE" "$*"; }
check() { if eval "$1"; then ok; else bad "$2"; fi; }
has() { grep -q -- "$2" "$1" 2>/dev/null; }
count() { grep -c -- "$2" "$1" 2>/dev/null || true; }

# A fresh root: ennead, the compose files and release.lock; stubs first on PATH.
setup() {
  CASE=$1
  T=$(cd "$(mktemp -d "${TMPDIR:-/tmp}/ennead-test.XXXXXX")" && pwd)
  R="$T/root"
  mkdir -p "$R/deploy" "$T/bin"
  cp "$REPO/ennead" "$R/"
  cp "$REPO"/deploy/compose*.yaml "$REPO/deploy/release.lock" "$R/deploy/"
  cp "$HERE"/stub/* "$T/bin/"
  STUB_DIR=$T
  : >"$T/calls.log"
  : >"$T/env.log"
  unset STUB_INFO_RC STUB_COMPOSE_VERSION STUB_PORT_HOLDER STUB_LIVE_CONTAINER STUB_WORKDIRS \
    STUB_BUILD_OUT STUB_BUILD_RC STUB_LIVECHECK_RC STUB_UP_OUT STUB_UP_RC STUB_MIGRATE_LOG \
    STUB_HEALTH_RC STUB_ON_PAPER STUB_FLAG STUB_SWITCH_OUT STUB_RUNNING STUB_LSOF
  export STUB_DIR
  PATH="$T/bin:$BASE_PATH"
  export PATH
}
teardown() { [ -n "${KEEP:-}" ] || rm -rf "$T"; }

# An install that ran `paper` before (keys saved, desk on Alpaca paper).
existing_install() {
  mkdir -m 700 "$R/deploy/secrets"
  for f in db_admin db_api db_worker db_research service_token setup_token; do echo "s-$f" >"$R/deploy/secrets/$f"; done
  printf '%s' "$PAPER_ID" >"$R/deploy/secrets/alpaca_key_id"
  printf '%s' "$PAPER_SECRET" >"$R/deploy/secrets/alpaca_secret"
  printf 'DESK_IMAGE=desk:local\nRESEARCH_IMAGE=desk-research:local\nPG_IMAGE=postgres:16@sha256:aa\nALPACA_DATA_PAPER_KEY_ID_FILE=./secrets/alpaca_key_id\nALPACA_DATA_PAPER_SECRET_FILE=./secrets/alpaca_secret\n' >"$R/deploy/.env"
  chmod 600 "$R/deploy/.env"
  export STUB_ON_PAPER=1
}
# Plus live set up (the five file-name lines and the live key files).
live_install() {
  existing_install
  printf '%s' "$LIVE_ID" >"$R/deploy/secrets/alpaca_live_key_id"
  printf '%s' "$LIVE_SECRET" >"$R/deploy/secrets/alpaca_live_secret"
  printf 'ALPACA_PAPER_KEY_ID_FILE=./secrets/alpaca_key_id\nALPACA_LIVE_KEY_ID_FILE=./secrets/alpaca_live_key_id\nALPACA_LIVE_SECRET_FILE=./secrets/alpaca_live_secret\nALPACA_DATA_LIVE_KEY_ID_FILE=./secrets/alpaca_live_key_id\nALPACA_DATA_LIVE_SECRET_FILE=./secrets/alpaca_live_secret\n' >>"$R/deploy/.env"
}

run() { (cd "$T" && sh "$R/ennead" "$@") </dev/null >"$T/out" 2>&1; echo $? >"$T/rc"; }
run_tty() { (cd "$T" && $PTY "$@") >"$T/out" 2>&1; echo $? >"$T/rc"; }
rc() { cat "$T/rc"; }
compose_calls() { grep '^compose ' "$T/calls.log" | grep -v '^compose version'; }
no_down_v() { ! grep -q 'down -v' "$T/calls.log"; }
no_up() { ! grep -q '^compose .* up ' "$T/calls.log"; }
every_compose_has() { # pattern
  n=$(compose_calls | grep -vc -- "$1")
  [ "$n" -eq 0 ] && [ "$(compose_calls | wc -l)" -gt 0 ]
}
line_of() { grep -n -- "$2" "$1" | head -1 | cut -d: -f1; }

# ---- paper -----------------------------------------------------------------------------------

setup "first run"
export STUB_PORT_HOLDER="research-desk/api research-desk-api-1"
run_tty "Key id: " "$PAPER_ID" "Secret: " "$PAPER_SECRET" -- sh "$R/ennead" paper
check '[ "$(rc)" = 0 ]' "exit 0 (got $(rc)): $(tail -5 "$T/out")"
b=$(line_of "$T/calls.log" '^build '); i=$(line_of "$T/calls.log" '^run .* init$')
u=$(line_of "$T/calls.log" '^compose .* up -d --build'); s=$(line_of "$T/calls.log" 'register-setup-token')
check '[ -n "$b" ] && [ -n "$i" ] && [ -n "$u" ] && [ -n "$s" ] && [ "$b" -lt "$i" ] && [ "$i" -lt "$u" ] && [ "$u" -lt "$s" ]' "build, init, up, register in order"
check 'every_compose_has "-f $R/deploy/compose.yaml -f $R/deploy/compose.build.yaml -f $R/deploy/compose.paper-broker.yaml"' "all three paper overlays on every compose call"
check '! has "$T/calls.log" compose.live.yaml' "no live overlay"
check 'has "$T/calls.log" "connection save-paper-setup"' "saves the paper setup"
check 'has "$T/calls.log" "connection switch --to alpaca"' "switches to alpaca"
check 'has "$T/out" "setup?token="' "prints the sign-in link"
check '! has "$T/calls.log" "^browser"' "paper starts no browser"
check 'has "$T/out" "Alpaca PAPER account"' "what happens next"
check '! has "$T/out" init-token' "init output is discarded"
check 'has "$R/deploy/.env" "^ALPACA_DATA_PAPER_KEY_ID_FILE=./secrets/alpaca_key_id$"' "data key file name"
for v in "$PAPER_ID" "$PAPER_SECRET"; do
  check '! has "$T/calls.log" "$v" && ! has "$T/env.log" "$v" && ! has "$T/out" "$v" && ! has "$R/deploy/.env" "$v"' "typed key never leaks"
done
check '[ "$(cat "$R/deploy/secrets/alpaca_key_id")" = "$PAPER_ID" ] && [ "$(cat "$R/deploy/secrets/alpaca_secret")" = "$PAPER_SECRET" ]' "key files hold the values"
check 'no_down_v' "no down -v"
teardown

setup "rerun keeps the install"
existing_install
run paper
check '[ "$(rc)" = 0 ]' "exit 0 without a terminal (got $(rc)): $(tail -3 "$T/out")"
check '! has "$T/calls.log" " init$"' "no init"
check '! has "$T/out" "Key id"' "no key prompt"
check 'every_compose_has "compose.paper-broker.yaml"' "same overlay list"
check 'has "$T/calls.log" "connection switch --to alpaca"' "a rerun switches again (the API answers changed: false)"
check '! has "$T/calls.log" compose.model-egress.yaml' "no model overlay without a model key"
printf 'MODEL_GROQ_KEY_FILE=./secrets/model_groq\n' >>"$R/deploy/.env"
: >"$T/calls.log"
run paper
check 'every_compose_has "compose.model-egress.yaml"' "a model key in .env keeps the model overlay"
run paper; run paper
for k in DESK_IMAGE ALPACA_DATA_PAPER_KEY_ID_FILE ALPACA_DATA_PAPER_SECRET_FILE; do
  check '[ "$(count "$R/deploy/.env" "^$k=")" = 1 ]' "one $k line after three runs"
done
check 'no_down_v' "no down -v"
teardown

setup "caller's environment never reaches docker"
existing_install
vars=$(grep -ho '\${[A-Z_]*' "$REPO"/deploy/compose*.yaml | tr -d '${' | sort -u)
for v in $vars COMPOSE_PROFILES COMPOSE_ENV_FILES COMPOSE_PROJECT_NAME COMPOSE_FILE; do export "$v=from-shell"; done
export DESK_LIVE_TRADING=enabled
run paper
for v in $vars COMPOSE_PROFILES COMPOSE_ENV_FILES COMPOSE_PROJECT_NAME COMPOSE_FILE; do
  check '! grep -q "^$v=" "$T/env.log"' "$v reached docker"
  unset "$v"
done
teardown

setup "no terminal for the key"
mkdir -m 700 "$R/deploy/secrets"; printf 'DESK_IMAGE=desk:local\n' >"$R/deploy/.env"
run paper
check '[ "$(rc)" != 0 ] && has "$T/out" "needs you at a terminal"' "refuses without a terminal"
check 'no_up' "no up"
teardown

setup "half an install"
printf 'DESK_IMAGE=desk:local\n' >"$R/deploy/.env"
run paper
check '[ "$(rc)" != 0 ] && has "$T/out" "deploy/secrets is missing"' "names the missing secrets"
check '! has "$T/calls.log" " init$"' "no init"
teardown

setup "docker not installed"
mkdir "$T/nodocker"
for tool in dirname uname mktemp rm grep sort head chmod mv stty tee cat od tr df awk ps id cmp sh; do
  ln -s "$(command -v "$tool")" "$T/nodocker/$tool"
done
(cd "$T" && PATH="$T/nodocker" "$T/nodocker/sh" "$R/ennead" paper) </dev/null >"$T/out" 2>&1; echo $? >"$T/rc"
check '[ "$(rc)" != 0 ] && has "$T/out" "Docker is not installed"' "not installed message"
teardown

# One row of design section 7: the canned failure gives its message and a non-zero exit.
err() { # name, expected message, STUB_X=value...
  setup "$1"
  want=$2
  shift 2
  existing_install
  case $CASE in switch*) unset STUB_ON_PAPER ;; esac
  for e in "$@"; do export "$e"; done
  run paper
  check '[ "$(rc)" != 0 ]' "non-zero exit"
  check 'has "$T/out" "$want"' "message '$want' (got: $(tail -3 "$T/out"))"
}
err "docker not running" "Docker is installed but not running" STUB_INFO_RC=1; teardown
err "compose too old" "Update Docker Desktop" STUB_COMPOSE_VERSION=2.19.1; teardown
err "port held by another container" "Port 8080 is in use by the container some-web-1" "STUB_PORT_HOLDER=other/web some-web-1"; teardown
err "port held by a process" "Port 8080 is in use by PID 4242" STUB_LSOF=4242; teardown
err "other copy running" "Another copy of the desk is running from /elsewhere" STUB_WORKDIRS=/elsewhere/deploy; teardown
err "out of disk in the build" "Docker ran out of disk space" STUB_BUILD_RC=1 "STUB_BUILD_OUT=write /x: no space left on device"; teardown
err "port taken at up" "Port 8080 is in use" STUB_UP_RC=1 "STUB_UP_OUT=Bind for 127.0.0.1:8080 failed: port is already allocated"; teardown
err "modified migration" "cannot be upgraded" STUB_UP_RC=1 "STUB_MIGRATE_LOG=migration 35 was previously applied but has been modified"; teardown
err "password mismatch" "belongs to another install" STUB_UP_RC=1 "STUB_MIGRATE_LOG=password authentication failed for user postgres"; teardown
err "demo database" "stays demo" "STUB_MIGRATE_LOG=This database holds the demo session. Back it up."; teardown
err "unknown up failure" "Run ./ennead logs for more" STUB_UP_RC=1 "STUB_UP_OUT=something odd"; teardown
err "switch keeps failing" "Alpaca refused the key" "STUB_SWITCH_OUT=The account worker has not read the paper account in the last 2 minutes."
check '[ "$(count "$T/calls.log" "connection switch")" = 6 ]' "six tries"
teardown
err "switch refused, open positions" "Close everything at the simulator" "STUB_SWITCH_OUT=Order routing cannot change while the account has 1 open position."
check '[ "$(count "$T/calls.log" "connection switch")" = 1 ]' "no retry"
teardown

# ---- reset -----------------------------------------------------------------------------------

setup "reset without a terminal"
existing_install
run reset
check '[ "$(rc)" != 0 ] && no_down_v && ! has "$T/calls.log" " down"' "no down at all"
teardown

setup "reset with a wrong phrase"
existing_install
run_tty "> " "delete my desk data" -- sh "$R/ennead" reset
check '[ "$(rc)" != 0 ] && no_down_v && ! has "$T/calls.log" " down"' "no down at all"
teardown

setup "reset with the phrase"
existing_install
run_tty "> " "DELETE MY DESK DATA" -- sh "$R/ennead" reset
check '[ "$(rc)" = 0 ] && has "$T/calls.log" "^compose .* down -v$"' "down -v ran"
teardown

for c in "env|live trading set up" "container|A live worker exists" "workdir|made from another copy"; do
  setup "reset refused: ${c%%|*}"
  case ${c%%|*} in
    env) live_install ;;
    container) existing_install; export STUB_LIVE_CONTAINER=abc123 ;;
    workdir) existing_install; export STUB_WORKDIRS=/elsewhere/deploy ;;
  esac
  run_tty "> " "DELETE MY DESK DATA" -- sh "$R/ennead" reset
  check '[ "$(rc)" != 0 ] && has "$T/out" "${c#*|}"' "refused with '${c#*|}'"
  check '! has "$T/calls.log" " down"' "no down"
  teardown
done

# ---- live install: reruns and companions -----------------------------------------------------

setup "paper rerun on a live install without RESTART"
live_install
run paper
check '[ "$(rc)" != 0 ] && no_up' "no terminal: no up"
run_tty "> " "restart" -- sh "$R/ennead" paper
check '[ "$(rc)" != 0 ] && no_up' "wrong word: no up"
teardown

setup "companions on a live install keep the flag"
live_install
printf 'DESK_LIVE_TRADING=enabled\n' >>"$R/deploy/.env"
before=$(grep '^DESK_LIVE_TRADING' "$R/deploy/.env")
run_tty "> " RESTART -- sh "$R/ennead" paper
check '[ "$(rc)" = 0 ]' "paper with RESTART (got $(rc)): $(tail -3 "$T/out")"
run status
check 'has "$T/out" "^Mode: paper$"' "status mode line (no live worker running)"
export STUB_RUNNING=account-worker-live STUB_FLAG=on
run status
check 'has "$T/out" "live orders allowed by the operator flag"' "status with live worker and flag on"
run open
check 'has "$T/calls.log" "register-setup-token"' "open registers a token"
run stop
check '[ "$(rc)" != 0 ] && has "$T/out" "stop account-worker-live" && ! has "$T/calls.log" " down"' "stop without a terminal refuses and prints the direct command"
run_tty "> " STOP -- sh "$R/ennead" stop
check 'has "$T/calls.log" "^compose .* down$" && no_down_v' "stop with STOP runs down"
check '[ "$(grep "^DESK_LIVE_TRADING" "$R/deploy/.env")" = "$before" ] && [ "$(count "$R/deploy/.env" "^DESK_LIVE_TRADING")" = 1 ]' "flag line unchanged"
check 'every_compose_has "compose.live.yaml --profile live"' "live overlay and profile on every compose call"
teardown

setup "live off"
live_install
printf 'DESK_LIVE_TRADING=enabled\n' >>"$R/deploy/.env"
run live off
check '[ "$(rc)" = 0 ] && ! has "$R/deploy/.env" DESK_LIVE_TRADING' "flag line removed"
check 'has "$T/calls.log" "^compose .*compose.live.yaml --profile live up -d$"' "recreates with the live overlay"
teardown

# ---- live ------------------------------------------------------------------------------------

live_answers() { # flag answer
  run_tty "Live key id: " "$LIVE_ID" "Live secret: " "$LIVE_SECRET" "> " "$1" -- sh "$R/ennead" live
}
for answer in "" "ENABLE LIVE ORDER" "enable live orders" "ENABLE LIVE ORDERS"; do
  setup "live, flag answer '$answer'"
  existing_install
  live_answers "$answer"
  check '[ "$(rc)" = 0 ]' "exit 0 (got $(rc)): $(tail -3 "$T/out")"
  check 'has "$T/calls.log" "^compose .*compose.live.yaml --profile live up -d --build$"' "live worker started"
  if [ "$answer" = "ENABLE LIVE ORDERS" ]; then
    check '[ "$(count "$R/deploy/.env" "^DESK_LIVE_TRADING=")" = 1 ] && has "$R/deploy/.env" "^DESK_LIVE_TRADING=enabled$"' "exactly one flag line"
  else
    check '! has "$R/deploy/.env" DESK_LIVE_TRADING' "no flag line"
  fi
  for k in ALPACA_PAPER_KEY_ID_FILE ALPACA_LIVE_KEY_ID_FILE ALPACA_LIVE_SECRET_FILE ALPACA_DATA_LIVE_KEY_ID_FILE ALPACA_DATA_LIVE_SECRET_FILE; do
    check '[ "$(count "$R/deploy/.env" "^$k=")" = 1 ]' "one $k line"
  done
  for v in "$LIVE_ID" "$LIVE_SECRET"; do
    check '! has "$T/calls.log" "$v" && ! has "$T/env.log" "$v" && ! has "$T/out" "$v" && ! has "$R/deploy/.env" "$v"' "typed live key never leaks"
  done
  check '! has "$T/calls.log" "live-access"' "never calls live access"
  teardown
done

setup "live without a terminal"
existing_install
run live
check '[ "$(rc)" != 0 ] && has "$T/out" "needs you at a terminal"' "refuses"
check '! has "$R/deploy/.env" DESK_LIVE_TRADING && ! has "$T/calls.log" " up "' "no flag, no up"
teardown

setup "live with the paper key as live key"
existing_install
printf '%s' "$PAPER_ID" >"$R/deploy/secrets/alpaca_live_key_id"
printf '%s' x >"$R/deploy/secrets/alpaca_live_secret"
run_tty -- sh "$R/ennead" live
check '[ "$(rc)" != 0 ] && has "$T/out" "That is your paper key"' "refused"
check '[ ! -s "$T/calls.log" ]' "no docker call at all"
teardown

setup "live when live-check fails"
existing_install
export STUB_LIVECHECK_RC=1
cp "$R/deploy/.env" "$T/env.before"
live_answers "ENABLE LIVE ORDERS"
check '[ "$(rc)" != 0 ] && has "$T/out" "Nothing was started"' "stops"
check 'cmp -s "$T/env.before" "$R/deploy/.env"' ".env unchanged"
check 'no_up' "no up"
teardown

setup "live on a live install already flagged"
live_install
printf 'DESK_LIVE_TRADING=enabled\n' >>"$R/deploy/.env"
run_tty "> " RESTART -- sh "$R/ennead" live
check '[ "$(rc)" = 0 ] && has "$T/out" "already allowed by the operator flag"' "says it is on and asks nothing more"
check '[ "$(count "$R/deploy/.env" "^DESK_LIVE_TRADING=")" = 1 ]' "one flag line"
teardown

printf '%s passed, %s failed\n' "$PASS" "$FAIL"
[ "$FAIL" -eq 0 ]
