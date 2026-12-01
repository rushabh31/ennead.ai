#!/usr/bin/env bash
# Fails if test-only features/crates (testkit, wiremock) reach any release binary's dependency tree.
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")/.."
bad=0
for pkg in deskctl desk-api account-worker; do
  out="$(cargo tree -p "$pkg" -e features --locked --target all)"
  if echo "$out" | grep -Eq 'testkit|wiremock'; then
    echo "FAIL: $pkg release dependency tree contains testkit or wiremock:" >&2
    echo "$out" | grep -E 'testkit|wiremock' >&2
    bad=1
  else
    echo "ok: $pkg"
  fi
done
exit $bad
