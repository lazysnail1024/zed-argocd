#!/usr/bin/env sh
set -eu

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PAYLOAD="$(cat || true)"

# Only run on normal turn completion and never loop after a forced continuation.
SHOULD_RUN="$(printf '%s' "$PAYLOAD" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    print("0")
    raise SystemExit(0)
if d.get("terminationReason", "NO_TOOL_CALL") != "NO_TOOL_CALL" or d.get("continuationActive"):
    print("0")
else:
    print("1")
' 2>/dev/null || echo 0)"

if [ "$SHOULD_RUN" != "1" ]; then
  printf '{}\n'
  exit 0
fi

emit_continue() {
  printf '%s' "$1" | python3 -c '
import json, sys
msg = sys.stdin.read().strip()
print(json.dumps({"decision": "continue", "reason": msg}))
'
}

STATUS="$(git -C "$REPO_ROOT" status --porcelain 2>/dev/null || true)"
if [ -z "$STATUS" ]; then
  printf '{}\n'
  exit 0
fi
export PATH="$HOME/.cargo/bin:$PATH"
XTASK="$REPO_ROOT/target/debug/examples/xtask"
FAILS=""
NL="
"

if [ -x "$XTASK" ]; then
  if ! OUT="$(cd "$REPO_ROOT" && "$XTASK" lint-repo 2>&1)"; then
    FAILS="$OUT"
  fi
elif command -v cargo >/dev/null 2>&1; then
  if ! OUT="$(cd "$REPO_ROOT" && cargo xtask lint-repo 2>&1)"; then
    FAILS="$OUT"
  fi
fi

if printf '%s' "$STATUS" | grep -q '\.rs$' && command -v cargo >/dev/null 2>&1; then
  if ! FOUT="$(cd "$REPO_ROOT" && cargo fmt --all -- --check 2>&1)"; then
    if [ -n "$FAILS" ]; then
      FAILS="$FAILS${NL}cargo fmt --all -- --check failed:${NL}$FOUT"
    else
      FAILS="cargo fmt --all -- --check failed:${NL}$FOUT"
    fi
  fi
fi

if [ -z "$FAILS" ]; then
  printf '{}\n'
else
  emit_continue "Automatic lint/format check failed in zed-argocd:
$FAILS

Please fix these issues before finishing."
fi
