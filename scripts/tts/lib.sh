#!/usr/bin/env bash
RUN_ID="$(uuidgen | tr -d '-' | tr 'A-Z' 'a-z' | cut -c1-12)"

# --- output ------------------------------------------------------------------

info()    { printf '\033[36m==>\033[0m %s\n' "$*"; }
pass()    { printf '\033[32mPASS\033[0m %s\n' "$*"; }
fail()    { printf '\033[31mFAIL\033[0m %s\n' "$*"; }
note()    { printf '     %s\n' "$*"; }
_SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
INJECT_CLICK="$_SCRIPT_DIR/cgevent_click.py"
# `timeout(1)` is not on every macOS; the AppleScript-level bound is the one
# that always applies, this is just a backstop for osascript itself wedging.
if command -v timeout >/dev/null 2>&1; then _timeout() { timeout "$@"; }
elif command -v gtimeout >/dev/null 2>&1; then _timeout() { gtimeout "$@"; }
else _timeout() { shift; "$@"; }
fi

osa() {
  local secs="$1"
  { echo "with timeout of $secs seconds"; cat; echo "end timeout"; } \
    | _timeout "$(( secs + 5 ))" osascript 2>/dev/null
}

osa1() { printf '%s\n' "$2" | osa "$1"; }

# Wait until an application is up and answering AppleEvents.
#
# Launching is not the same as being scriptable: `open -a` returns as soon as
# the process exists, well before it will answer.
app_ready() {
  local app="$1" deadline=$(( $(date +%s) + ${2:-40} ))
  while [ "$(date +%s)" -le "$deadline" ]; do
    if [ -n "$(osa1 5 "tell application \"$app\" to return name")" ]; then
      return 0
    fi
    sleep 1
  done
  note "$app never became scriptable"
  return 1
}

click_front_window_center() {
  local process_name="$1" geometry x y
  geometry="$(osa 10 <<APPLESCRIPT
tell application "System Events" to tell process "$process_name"
  set p to position of front window
  set s to size of front window
  return (item 1 of p as text) & "," & (item 2 of p as text) & "," & ¬
         (item 1 of s as text) & "," & (item 2 of s as text)
end tell
APPLESCRIPT
)"
  case "$geometry" in
    *,*,*,*) ;;
    *) note "could not read $process_name window geometry; skipping the focus click"; return 1 ;;
  esac

  x="$(echo "$geometry" | awk -F, '{print int($1 + $3 / 2)}')"
  y="$(echo "$geometry" | awk -F, '{print int($2 + $4 / 2)}')"
  uv run python "$INJECT_CLICK" --at "$x,$y"
  sleep 0.5
}
