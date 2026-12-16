#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
. scripts/desktop-test.sh
test_name=post_edit::platform::macos_tests::live_macos_dispatch_samples
prepare_desktop_test "$test_name"
fixture_dir="$(mktemp -d "${TMPDIR:-/tmp}/voicex-post-edit-dispatch.XXXXXX")"
trap 'rm -rf "$fixture_dir"' EXIT
output="${1:-$fixture_dir/dispatch-samples.json}"
case "$output" in /*) ;; *) output="$PWD/$output" ;; esac
mkdir -p "$(dirname "$output")"
swiftc -swift-version 5 scripts/post-edit/session-fixture.swift -o "$fixture_dir/fixture"
VOICEX_POST_EDIT_SESSION_FIXTURE="$fixture_dir/fixture" VOICEX_POST_EDIT_DISPATCH_SAMPLES="$output" run_desktop_test "$test_name"
uv run python scripts/post-edit/summarize.py dispatch "$output"
