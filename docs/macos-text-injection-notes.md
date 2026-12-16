# macOS Text Injection Notes

## 2026-12-16 · GPUI and the shared desktop injector

The current [injector](../crates/voicex-desktop/src/injector/clipboard.rs) uses paired
Core Graphics events with the Space key code. Each event carries up to 20 UTF-16
units. In this branch, choosing simulated typing for an identified local
Mac app also enables long text and ordinary LF-separated paragraphs. Each
scalar and its trailing LFs stay together. Plan the entire input before
posting. A leading LF, an oversized group, CR, tabs and other unsupported
controls route the whole input to paste. Never post Return or replay a prefix.

Known terminals, remote bridges and unidentified destinations keep the
single-line, 500-character limit for typing. A failed clipboard snapshot
can switch to typing only before dispatch, for a verified local destination
and within the same limit. Partial snapshots are refused. An explicit
keep-clipboard override still skips backup and restore.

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

These PID-targeted tests do not establish behavior in ChatGPT, other input
methods, the global HID path or remote desktops. The earlier branch already
routed multiline input to paste. The forced failures therefore do not identify
the cause of an incident on that path. Check `input_stage typing_multiline`,
`typing` or `paste` after policy resolution. A `posted` result only confirms
dispatch. With 4,000 characters the controls could take hundreds of milliseconds
longer to finish editing.
