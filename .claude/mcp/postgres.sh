#!/usr/bin/env bash
# Starts the Postgres MCP server. First (re)applies read-only grants for desk_mcp, because
# scripts/dev-db.sh drops desk_dev and the grants go with it. stdout belongs to MCP: log to stderr.
# After recreating desk_dev, reconnect the server (/mcp) to restore access.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
admin="postgres://localhost:5432/desk_dev"   # owner connection (current OS user)

if ! psql -X -q -v ON_ERROR_STOP=1 -d "$admin" >&2 <<'SQL'
DO $$
DECLARE s text;
BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'desk_mcp') THEN
    CREATE ROLE desk_mcp LOGIN PASSWORD 'dev' NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE;
  END IF;
  FOR s IN SELECT nspname FROM pg_namespace
            WHERE nspname NOT LIKE 'pg\_%' AND nspname <> 'information_schema' LOOP
    EXECUTE format('GRANT USAGE ON SCHEMA %I TO desk_mcp', s);
    EXECUTE format('GRANT SELECT ON ALL TABLES IN SCHEMA %I TO desk_mcp', s);
    EXECUTE format('ALTER DEFAULT PRIVILEGES IN SCHEMA %I GRANT SELECT ON TABLES TO desk_mcp', s);
  END LOOP;
  IF to_regprocedure('desk.current_tenant()') IS NOT NULL THEN
    GRANT EXECUTE ON FUNCTION desk.current_tenant() TO desk_mcp;
  END IF;
END $$;
ALTER ROLE desk_mcp SET default_transaction_read_only = on;
ALTER ROLE desk_mcp SET statement_timeout = '15s';
-- RLS stays enforced: the reader sees the seed tenant only.
ALTER ROLE desk_mcp IN DATABASE desk_dev SET desk.tenant_id = '00000000-0000-4000-8000-000000000001';
SQL
then
  echo "desk-postgres: cannot prepare desk_dev. Is PostgreSQL running and has 'make dev-db' been run?" >&2
  exit 1
fi

exec npx -y @bytebase/dbhub@2.1.0 --transport stdio --config "$here/dbhub.toml"
