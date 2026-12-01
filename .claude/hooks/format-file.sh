#!/usr/bin/env bash
# PostToolUse: format only the file that was just edited. Never fails the edit.
input=$(cat)
file=$(jq -r '.tool_input.file_path // empty' <<<"$input")
[ -z "$file" ] || [ ! -f "$file" ] && exit 0
export PATH="$HOME/.cargo/bin:$PATH"
root="${CLAUDE_PROJECT_DIR:-$(pwd)}"

case "$file" in
  *.rs)
    rustfmt --edition 2021 "$file" >/dev/null 2>&1 || true ;;
  "$root"/services/research-worker/*.py)
    ruff="$root/services/research-worker/.venv/bin/ruff"
    if [ -x "$ruff" ]; then
      (cd "$root/services/research-worker" && "$ruff" format -q "$file" && "$ruff" check -q --fix "$file") >/dev/null 2>&1 || true
    fi ;;
esac
exit 0
