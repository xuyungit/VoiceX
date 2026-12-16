use crate::i18n::tr;
pub mod effects;
pub mod icons;
pub mod physics;
#[cfg(target_os = "macos")]
pub mod recovery;
pub mod state;
pub mod text_fit;
pub mod view;

use crate::injector::InjectionOutcome;
use state::{HudMode, HudSharedState};
use unicode_segmentation::UnicodeSegmentation;

pub const EXIT_MS: u64 = 180;
// Match updateBatchPreview in the original batch HUD.
pub const BATCH_PREVIEW_MS: u64 = 150;

/// ASR uses UTF-8 byte offsets. The HUD trims leading whitespace and draws
/// whole grapheme clusters. A cluster crossing the boundary remains pending.
pub fn transcript(state: &mut HudSharedState, event: crate::asr::AsrEvent) {
    let visible = event.text.trim_start();
    let boundary = event
        .committed_len
        .saturating_sub(event.text.len() - visible.len());
    state.committed_chars = visible
        .grapheme_indices(true)
        .take_while(|(offset, text)| offset + text.len() <= boundary)
        .count();
    state.partial_text = event.text;
}

fn preview_text(state: &mut HudSharedState, text: &str) {
    state.partial_text = text.graphemes(true).take(160).collect();
    state.committed_chars = state.partial_text.graphemes(true).count();
}

pub fn begin_correction(state: &mut HudSharedState, text: &str) {
    state.mode = HudMode::Correcting;
    state.batch_preview_visible = false;
    if state.presentation == state::HudPresentation::Batch {
        preview_text(state, text);
    }
}

pub fn end_correction(state: &mut HudSharedState, text: &str) {
    // Only update an already-open capsule. Never expand on dispatch.
    if state.presentation == state::HudPresentation::Batch && !state.batch_preview_visible {
        state.mode = HudMode::Recognizing;
        return;
    }
    state.mode = HudMode::Idle;
    if state.presentation == state::HudPresentation::Stream {
        transcript(state, crate::asr::AsrEvent::committed(text.to_owned()));
    } else if state.batch_preview_visible {
        preview_text(state, text);
    }
}

/// Return the main-window status and when to clear this session's surface.
pub fn finish_dictation(
    state: &mut HudSharedState,
    outcome: InjectionOutcome,
    text: &str,
) -> (&'static str, u64) {
    use InjectionOutcome::*;
    let message = match outcome {
        Dispatched => {
            // As in the original HUD, fade the current frame. Dispatch never
            // opens a transcript preview or restarts an existing one.
            state.start_exit();
            return (tr("文字已发送 · 请在目标应用确认"), EXIT_MS);
        }
        NotAttempted => {
            // Button and file recognition have no external destination.
            state.mode = HudMode::Idle;
            state.batch_preview_visible = true;
            if state.presentation == state::HudPresentation::Stream {
                transcript(state, crate::asr::AsrEvent::committed(text.to_owned()));
            } else {
                preview_text(state, text);
            }
            return (tr("识别完成 · 可在历史中复制文字"), 1800);
        }
        ClipboardSnapshotRefused => tr("无法备份剪贴板，听写已存入历史记录"),
        Failed => tr("文字未能完整输入，已保存到历史记录"),
    };
    state.mode = HudMode::Error;
    state.error_message = message.into();
    (message, 2700)
}

#[cfg(test)]
mod tests {
    use super::*;
    use state::HudPresentation;

    #[test]
    fn stream_uses_visible_graphemes_and_keeps_the_tail_during_correction() {
        use crate::asr::AsrEvent;
        let mut hud = HudSharedState::new();
        let prefix = "  中文👩‍🔬e\u{301}";
        transcript(
            &mut hud,
            AsrEvent::interim(format!("{prefix}待"), prefix.len()),
        );
        assert_eq!(hud.committed_chars, 4);
        transcript(&mut hud, AsrEvent::interim("e\u{301}待".into(), 1));
        assert_eq!(hud.committed_chars, 0);
        let long = "语".repeat(180) + "末句";
        transcript(&mut hud, AsrEvent::committed(long.clone()));
        begin_correction(&mut hud, &long);
        assert!(hud.raw_display_text().ends_with("末句"));
        end_correction(&mut hud, "校正");
        assert_eq!(hud.raw_display_text(), "校正");
        finish_dictation(&mut hud, InjectionOutcome::NotAttempted, &long);
        assert_eq!(hud.raw_display_text(), long);
    }

    fn recognizing() -> HudSharedState {
        let mut state = HudSharedState::new();
        state.presentation = HudPresentation::Batch;
        state.mode = HudMode::Recognizing;
        state.start_enter();
        state
    }

    #[test]
    fn dispatch_fades_without_revealing_the_transcript() {
        let mut hud = recognizing();
        let (_, delay) = finish_dictation(&mut hud, InjectionOutcome::Dispatched, "听写结果");
        assert_eq!(delay, EXIT_MS);
        assert!(hud.exiting && !hud.has_visible_text());
        assert_eq!(hud.mode, HudMode::Recognizing);
    }

    #[test]
    fn fast_correction_stays_compact_and_slow_correction_reuses_its_preview() {
        for visible in [false, true] {
            let mut state = recognizing();
            begin_correction(&mut state, "原始识别文字");
            assert!(!state.has_visible_text());
            state.batch_preview_visible = visible;
            assert_eq!(state.has_visible_text(), visible);
            end_correction(&mut state, "结果");
            if !visible {
                assert_eq!(state.mode, HudMode::Recognizing);
            }
            finish_dictation(&mut state, InjectionOutcome::Dispatched, "结果");
            assert!(state.exiting);
            assert_eq!(state.has_visible_text(), visible);
            if visible {
                assert_eq!(state.raw_display_text(), "结果");
            }
        }
    }

    #[test]
    fn local_preview_and_injection_failures_remain_readable() {
        use InjectionOutcome::*;
        for outcome in [NotAttempted, Failed, ClipboardSnapshotRefused] {
            let mut hud = recognizing();
            let (notice, delay) = finish_dictation(&mut hud, outcome, "听写结果");
            assert!(!hud.exiting && hud.has_visible_text() && delay > EXIT_MS);
            let expected = if outcome == NotAttempted {
                "听写结果"
            } else {
                notice
            };
            assert_eq!(hud.raw_display_text(), expected);
        }
    }
}
