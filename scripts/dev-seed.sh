#!/usr/bin/env bash
# Seeds desk_dev (workspace, run R-1042) and prints a one-use setup URL for `pnpm dev`.
# Run scripts/dev-db.sh first. Safe to repeat: the data is seeded once, the URL is new each time.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
export DATABASE_URL="${DATABASE_URL:-postgres://localhost:5432/desk_dev}"
export DESK_FIXTURES_DIR="${DESK_FIXTURES_DIR:-$PWD/fixtures}"
export DESK_STRATEGIES_DIR="${DESK_STRATEGIES_DIR:-$PWD/strategies}"

# Only development and throwaway integration databases.
db="${DATABASE_URL%%\?*}"; db="${db##*/}"
case "$db" in
  desk_dev | desk_it_*) ;;
  *) echo "DATABASE_URL must name desk_dev or desk_it_* (got '$db')" >&2; exit 1 ;;
esac

token_file="$(mktemp)"   # mode 0600
trap 'rm -f "$token_file"' EXIT
openssl rand -hex 32 >"$token_file"

cargo run -q -p deskctl --locked -- migrate --load-reference --seed
cargo run -q -p deskctl --locked -- register-setup-token "$token_file"

echo "Sign in once (valid 24 h), with the API and \`pnpm dev\` running:"
echo "http://127.0.0.1:5173/setup?token=$(cat "$token_file")"
