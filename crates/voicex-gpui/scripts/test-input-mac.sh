#!/bin/bash
# Use only on an idle test desktop with F8 free. This sends real F8 and Esc events.
set -eu
cd "$(dirname "$0")/.."
app="${LAB_APP:?run through lab.py input}/Contents/MacOS/voicex-gpui"
: "${LAB_SPEECH:?provide a synthetic PCM16 WAV}" "${LAB_EXPECT:?provide a unique substring}"
mode=receiver
gesture=push_to_talk
for flag in "$@"; do
  case "$flag" in
    --tap) gesture=hands_free ;;
    --new-copy) mode=copy ;;
    *) echo "Usage: $0 [--tap] [--new-copy]" >&2; exit 2 ;;
  esac
done
if pgrep -x voicex-gpui >/dev/null; then
  echo 'Exit the other Lab instance before testing' >&2
  exit 1
fi
dir="$(mktemp -d "$HOME/voicex-input.XXXXXX")"
echo "Test directory $dir"
swiftc scripts/InputProbe.swift -o "$dir/editor"
"$dir/editor" "$mode" "$dir" "$gesture" &
receiver=$!
for i in {1..60}; do
  if [[ -e "$dir/ready" ]]; then break; fi
  if ! kill -0 "$receiver" 2>/dev/null; then wait "$receiver"; exit 1; fi
  sleep 0.1
done
test -e "$dir/ready"
LAB_EDITOR_PID="$receiver" HOME="$dir" "$app" --hidden --input-test > "$dir/lab.log" 2>&1 &
lab=$!
for i in {1..60}; do
  trace=("$dir/Library/Application Support/com.voicex.gpui-lab"/trace-*-"$lab".tsv)
  if [[ -f "$trace" ]] && grep -q 'exclusive_hotkey true' "$trace"; then break; fi
  if ! kill -0 "$lab" 2>/dev/null; then wait "$lab"; exit 1; fi
  sleep 0.1
done
grep -q 'exclusive_hotkey true' "$trace"
"$dir/editor" source "$dir" "$gesture" &
source_pid=$!
result=0
while kill -0 "$receiver" 2>/dev/null && kill -0 "$lab" 2>/dev/null; do
  if grep -Eq $'\t2\t(input_sent|injection_failed|injection_clipboard_refused)' "$trace"; then
    touch "$dir/decided"
    break
  fi
  sleep 0.05
done
wait "$source_pid" || result=1
wait "$receiver" || result=1
wait "$lab" || result=1
grep -E $'\t(start |target |cancel|key_up|asr_result|input_|dictation_saved|exit)' "$trace"
test "$result" = 0
grep -Fq $'\t2\t'"target Some(($source_pid, 0))" "$trace"
grep -q $'\t1\tcancel' "$trace"
if [[ "$gesture" = hands_free ]]; then
  grep -q $'\t1\thands_free' "$trace"
fi
test "$(grep -c $'\t2\tstart hotkey' "$trace")" = 1
test "$(grep -c $'\t2\tui_submit' "$trace")" = 1
grep -q $'\t2\trender 1 .* HandsFree$' "$trace"
grep -Fq $'\t2\t'"$gesture" "$trace"
grep -Fq $'\t0\thistory_mode assistant_'"$gesture" "$trace"
grep -Fq $'\t2\t'"input_target Some($receiver)" "$trace"
grep -Fq $'\t2\tinput_sent' "$trace"
# After dispatch, the batch HUD must fade without opening the local preview.
# Check event order, not a wall-clock deadline on a busy test machine.
awk -F '\t' '
  $2 != 2 { next }
  $3 == "input_sent" { sent = $1 }
  sent && $3 ~ /^render .* Idle$/ { preview = 1 }
  sent && $3 == "hud_clear" { cleared = $1 }
  cleared && $3 ~ /^hidden visible=false / { hidden = $1 }
  END {
    if (preview || !hidden) {
      print "Expected HUD exit without a second transcript after input"
      exit 1
    }
    printf "HUD cleared %.1f ms and hidden %.1f ms after dispatch\n", (cleared-sent)/1000, (hidden-sent)/1000
  }
' "$trace"
grep -q '^PASS offline dictation' "$dir/lab.log"
echo "PASS cancel, $gesture, switch A to B, one paste ($mode), save and reopen"
