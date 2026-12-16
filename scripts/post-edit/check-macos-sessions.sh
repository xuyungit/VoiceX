#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
. scripts/desktop-test.sh
test_name=post_edit::platform::macos_tests::live_macos_session_scenarios
prepare_desktop_test "$test_name"
fixture_dir="$(mktemp -d "${TMPDIR:-/tmp}/voicex-post-edit-sessions.XXXXXX")"
trap 'rm -rf "$fixture_dir"' EXIT
swiftc -swift-version 5 scripts/post-edit/session-fixture.swift -o "$fixture_dir/fixture"
VOICEX_POST_EDIT_SESSION_FIXTURE="$fixture_dir/fixture" run_desktop_test "$test_name"
