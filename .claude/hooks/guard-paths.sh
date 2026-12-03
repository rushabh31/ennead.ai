#!/usr/bin/env bash
# PreToolUse guard for Edit/Write/MultiEdit/NotebookEdit.
# deny: files that must never change. ask: files that change only with the lead's say-so.
set -euo pipefail
input=$(cat)
file=$(jq -r '.tool_input.file_path // .tool_input.notebook_path // empty' <<<"$input")
[ -z "$file" ] && exit 0
root="${CLAUDE_PROJECT_DIR:-$(pwd)}"
rel="${file#"$root"/}"

decide() {
  jq -n --arg d "$1" --arg r "$2" \
    '{hookSpecificOutput:{hookEventName:"PreToolUse",permissionDecision:$d,permissionDecisionReason:$r}}'
  exit 0
}

case "$rel" in
  docs/requirements/*)
    decide deny "docs/requirements/** is the read-only spec input. Report gaps instead of editing it." ;;
  apps/desk-web/src/styles/vector.css)
    decide deny "vector.css is a byte-for-byte copy of the prototype CSS (sha256-checked). Never edit it." ;;
  apps/desk-web/src/styles/ennead.css|docs/design/ennead-reference.html|apps/desk-web/src/styles/ennead7.css|docs/design/ennead-v7-reference.html|apps/desk-web/src/styles/ennead8.css|docs/design/ennead-v8-reference.html|apps/desk-web/src/styles/ennead10.css|docs/design/ennead-v10-reference.html)
    decide deny "The Ennead reference and its extracted stylesheet are sha256-checked copies. Never edit them." ;;
  .env|*/.env|.env.*|*/.env.*|secrets/*|*/secrets/*)
    decide deny "Secrets files are off-limits." ;;
  Cargo.lock|apps/desk-web/pnpm-lock.yaml|services/research-worker/uv.lock)
    decide deny "Lock files change only through the package manager, and only when the user asks." ;;
  db/migrations/*.sql)
    # Every migration already in the repo is frozen: installs store each applied file's checksum.
    # A new file (the next free number) is allowed without asking.
    if [ -e "$root/$rel" ]; then
      decide ask "Existing migrations are frozen (an applied file's checksum must not change). Put the change in a new migration with the next free number. Edit anyway?"
    fi
    exit 0 ;;
  contracts/*)
    # 2026-11-30: the user asked for this prompt to be approved automatically ("Make this edit to
    # desk-api.v1.yaml? ... Edit anyway?"). Contract edits no longer ask. To restore the prompt:
    # decide ask "contracts/** is read-only outside Wave 2 task I (additive fixes only). Edit anyway?"
    exit 0 ;;
  Cargo.toml|*/Cargo.toml|apps/desk-web/package.json|services/research-worker/pyproject.toml|rust-toolchain.toml)
    decide ask "Dependency manifests are frozen by the plan. Edit anyway?" ;;
esac
exit 0
