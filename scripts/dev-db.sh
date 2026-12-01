#!/usr/bin/env bash
# Creates the app roles, recreates desk_dev, applies migrations and loads reference data.
# Wave 1 agents never run this: re-creating desk_dev breaks other builds.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
export DATABASE_URL="${DATABASE_URL:-postgres://localhost:5432/desk_dev}"
export DESK_FIXTURES_DIR="${DESK_FIXTURES_DIR:-$PWD/fixtures}"
export DESK_STRATEGIES_DIR="${DESK_STRATEGIES_DIR:-$PWD/strategies}"

# This script drops and recreates a database; refuse to point it anywhere else.
db="${DATABASE_URL%%\?*}"; db="${db##*/}"
[ "$db" = desk_dev ] || { echo "DATABASE_URL must name desk_dev (got '$db')" >&2; exit 1; }
admin_url="${DATABASE_URL%/desk_dev*}/postgres"

pg_isready -q -d "$admin_url" || { echo "PostgreSQL is not running: brew services start postgresql@16" >&2; exit 1; }

for role in desk_api desk_worker desk_research; do
  psql -X -q -v ON_ERROR_STOP=1 -d "$admin_url" <<SQL
DO \$\$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '$role') THEN
    CREATE ROLE $role LOGIN PASSWORD 'dev' NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE;
  END IF;
END \$\$;
SQL
done

dropdb --if-exists --maintenance-db="$admin_url" desk_dev
createdb --maintenance-db="$admin_url" desk_dev

command -v sqlx >/dev/null || cargo install sqlx-cli --version '^0.8' --no-default-features --features postgres --locked
sqlx migrate run --source db/migrations --database-url "$DATABASE_URL"
cargo run -q -p deskctl --locked -- migrate --load-reference --database-url "$DATABASE_URL"
echo -n "strategy versions: "
psql -X -At -d "$DATABASE_URL" -c 'select count(*) from desk.strategy_version'
