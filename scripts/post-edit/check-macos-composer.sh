#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
. scripts/desktop-test.sh
test_name=post_edit::platform::macos_tests::live_chromium_composer
prepare_desktop_test "$test_name"
fixture_dir="$(mktemp -d "${TMPDIR:-/tmp}/voicex-composer.XXXXXX")"
fixture_pid=""
cleanup() {
  if [ -n "$fixture_pid" ]; then kill "$fixture_pid" 2>/dev/null || true; wait "$fixture_pid" 2>/dev/null || true; fi
  rm -rf "$fixture_dir"
}
trap cleanup EXIT
for scenario in ${VOICEX_POST_EDIT_COMPOSER_SCENARIOS:-enter button pseudo slate rewrite shift-enter mixed chip}; do
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" \
    --user-data-dir="$fixture_dir/$scenario" --no-first-run --no-default-browser-check \
    --force-renderer-accessibility "file://$PWD/scripts/post-edit/composer-fixture.html#$scenario" \
    > "$fixture_dir/$scenario.log" 2>&1 &
  fixture_pid=$!
  sleep 3
  VOICEX_POST_EDIT_FIXTURE_PID="$fixture_pid" VOICEX_POST_EDIT_COMPOSER_SCENARIO="$scenario" \
    run_desktop_test "$test_name"
  kill "$fixture_pid" 2>/dev/null || true
  wait "$fixture_pid" 2>/dev/null || true
  fixture_pid=""
done
