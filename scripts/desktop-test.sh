#!/bin/sh
# Source from the workspace root. Resolve and check the test before moving focus.
prepare_desktop_test() {
  desktop_test_bin="${VOICEX_POST_EDIT_TEST_BINARY:-}"
  if [ -z "$desktop_test_bin" ]; then
    desktop_test_manifest="$(cargo test --locked -p voicex-desktop --lib --no-run --message-format=json-render-diagnostics)" || return 1
    desktop_test_bin="$(printf '%s\n' "$desktop_test_manifest" | uv run python -c '
import json, sys
binary, = [entry["executable"] for entry in map(json.loads, sys.stdin)
           if entry.get("executable") and entry["profile"]["test"]]
print(binary)
')" || return 1
    unset desktop_test_manifest
  fi
  for name in "$@"; do
    if ! "$desktop_test_bin" --list --ignored --exact "$name" | grep -Fx "$name: test" >/dev/null; then
      echo "Missing ignored desktop test: $name" >&2
      return 1
    fi
  done
}

run_desktop_test() {
  "$desktop_test_bin" "$1" --exact --ignored --nocapture --test-threads=1
}
