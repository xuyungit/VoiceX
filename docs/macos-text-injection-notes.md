# macOS Text Injection Notes

## 2026-12-29 · Paste multiline results in one operation

In simulated typing mode the [injector](../crates/voicex-desktop/src/injector/clipboard.rs)
checks the entire final string before posting a key. LF, CR, U+2028 or U+2029
routes the whole string through the existing clipboard paste path, whether
the text came directly from recognition or was polished. Tabs and other
control characters also require paste. Visual word wrapping has no effect.
The decision requires no editor detection. Never post Return or replay a prefix.

Ordinary local Mac apps still support long single lines. Each simulated Space
key press carries up to 20 UTF-16 units, with a matching key release.

Known terminals, remote bridges and unidentified destinations keep the
single-line, 500-character limit for typing. A failed clipboard snapshot
can switch to typing only before dispatch, for a verified local destination
and within the same limit. Partial snapshots are refused. An explicit
keep-clipboard override still skips backup and restore.

In an isolated Chromium editor with `<p>` paragraphs, typing a chunk containing
a newline left the caret before the chunk's final character. Later chunks
were inserted before it. Two such chunks left two displaced characters in
reverse order at the end. Moving LF to the chunk end displaced the newline
itself. Adding 25 ms between chunks did not fix the error. With `<div>` blocks
the same input arrived intact. A single plain-text paste event preserved all
20 tested newline positions in a ProseMirror editor with `<p>` paragraphs.
These were isolated editor tests with synthetic text.

Check for `input_stage paste_multiline` followed by `input_stage paste` when
typing switches to paste. A `posted` result only confirms dispatch.

## 2026-12-16 · Earlier multiline typing experiment

An isolated Mac experiment forced the keyboard path for multiline samples.
The receivers were an AppKit text view, a WebKit textarea and a WebKit
contenteditable element. The probe targeted the receiver PID and compared
the resulting UTF-16 content against the source after replacing a selection.

| Experiment | Exact matches |
| --- | --- |
| Fixed chunks, five LF placements per receiver | 9/15 |
| Repeat the six failures with 25 ms between chunks | 0/6 |
| Move the boundary back so each LF stays with preceding text | 15/15 |
| One paste from an isolated pasteboard per sample | 15/15 |

One failing sample started with 19 ordinary Chinese characters, then 甲,
then LF and the next paragraph. All three receivers lost content from the
event starting with LF. The same paragraph survived when the preceding
character moved into that event. The separate typing trial also passed
63 content and single-undo checks across the three controls. It avoids
leading LF without inserting invisible characters or posting Return.

The integrated Rust injector passed 69 typing checks across these controls
(20 LF positions, one long paragraph sample, and 1,000 and 4,000 characters
with emoji per control). All matched exactly, undid in one step and left the
isolated clipboard untouched. Three explicit paste checks and three paste
decisions using simulated terminal or remote identities also passed.

These PID-targeted tests did not cover Chromium, ChatGPT, other input
methods, the global HID path or remote desktops. With 4,000 characters
the controls could take hundreds of milliseconds longer to finish editing.
