#!/usr/bin/env bash
# Regenerates apps/desk-web/src/api/schema.d.ts and checks that the Python models load.
set -euo pipefail
cd "$(dirname "$0")/.."
(cd apps/desk-web && pnpm gen:api)
(cd services/research-worker && uv run --frozen python -c 'import research_worker.models')
echo "contract types ok"
