//! Pixel-exact CJK/Emoji safe HUD text fitting & per-character shimmer coloring
//! backed directly by GPUI's CoreText `TextSystem`.

use gpui_kit::{Font, Hsla, Pixels, SharedString, TextRun, Window, WrappedLine, px};
use unicode_segmentation::UnicodeSegmentation;

use super::state::{HudMode, HudPresentation};

const ELLIPSIS: &str = "\u{2026}";

const CAPTION_FONT_SIZE: f32 = 26.;
const CAPTION_LINE_RATIO: f32 = 1.4;

#[derive(Clone)]
pub struct FittedText {
    pub display: String,
    pub width: f32,
    pub height: f32,
    pub font_size: Pixels,
    pub line_height: f32,
    pub pending_chars: usize,
}

/// Measure how many wrapped lines `text` occupies at `max_width` and its bounding width.
fn measure_wrapped(
    text: &str,
    font: &Font,
    font_size: Pixels,
    max_width: Pixels,
    window: &Window,
) -> (usize, f32) {
    if text.is_empty() {
        return (0, 0.0);
    }
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color: gpui_kit::white(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let Ok(lines) = window.text_system().shape_text(
        SharedString::from(text.to_string()),
        font_size,
        &[run],
        Some(max_width),
        None,
    ) else {
        return (1, 0.0);
    };

    let mut total_lines = 0usize;
    let mut widest = 0.0f32;
    for line in &lines {
        total_lines += line.wrap_boundaries.len() + 1;
        // If wrapped, the rendered width reaches max_width; otherwise the unwrapped width.
        let line_w = if line.wrap_boundaries.is_empty() {
            f32::from(line.unwrapped_layout.width)
        } else {
            f32::from(max_width)
        };
        widest = widest.max(line_w);
    }
    (total_lines, widest)
}

/// Fold paragraph breaks for display, keeping the pending color on the same graphemes.
fn reflow_stream(text: &str, pending: usize) -> (String, usize) {
    let committed = text.graphemes(true).count().saturating_sub(pending);
    let mut display = String::with_capacity(text.len());
    let mut visible_pending = 0;
    for (i, grapheme) in text.graphemes(true).enumerate() {
        if grapheme.trim().is_empty() {
            if display.ends_with(' ') {
                continue;
            }
            display.push(' ');
        } else {
            display.push_str(grapheme);
        }
        visible_pending += usize::from(i >= committed);
    }
    (display, visible_pending)
}

/// Keep the complete current cue on screen, including when a provider can
/// only report a whole request. Shrink before dropping any spoken words.
fn fit_caption(
    text: &str,
    font: &Font,
    width: Pixels,
    max_lines: usize,
    window: &Window,
) -> FittedText {
    let display = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let measure = |size: f32| measure_wrapped(&display, font, px(size), width, window);
    let mut size = CAPTION_FONT_SIZE;
    let (mut lines, mut widest) = measure(size);
    if lines > max_lines {
        // Search whole pixel sizes once per caption, using the same shaping as paint.
        let (mut low, mut high) = (1, CAPTION_FONT_SIZE as usize - 1);
        while low < high {
            let mid = (low + high).div_ceil(2);
            if measure(mid as f32).0 <= max_lines {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        size = low as f32;
        (lines, widest) = measure(size);
    }
    let line_height = size * CAPTION_LINE_RATIO;
    FittedText {
        display,
        width: widest.ceil(),
        height: lines as f32 * line_height,
        font_size: px(size),
        line_height,
        pending_chars: 0,
    }
}

/// Fit transcript and pending text within the HUD.
pub fn fit_hud_text(
    raw_text: &str,
    presentation: HudPresentation,
    mode: HudMode,
    pending_chars_in: usize,
    font: &Font,
    font_size: Pixels,
    line_height: f32,
    max_width: f32,
    max_lines: usize,
    window: &Window,
) -> FittedText {
    if raw_text.is_empty() {
        return FittedText {
            font_size,
            line_height,
            display: String::new(),
            width: 0.0,
            height: 0.0,
            pending_chars: 0,
        };
    }

    let max_width = max_width.max(40.0);
    if presentation == HudPresentation::Caption && mode != HudMode::Error {
        return fit_caption(raw_text, font, px(max_width), max_lines, window);
    }
    let measure = |text: &str| measure_wrapped(text, font, font_size, px(max_width), window);
    let is_batch = presentation == HudPresentation::Batch && mode != HudMode::Error;
    let is_stream = presentation == HudPresentation::Stream && mode != HudMode::Error;
    let mut pending = if is_stream && mode != HudMode::Refining {
        pending_chars_in
    } else {
        0
    };
    let mut normalized = if is_batch {
        raw_text.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        raw_text.to_string()
    };

    let (mut lines, mut widest) = measure(&normalized);
    // A suffix starting with a hard break would put the ellipsis on its own line.
    // Reflow before truncating: the complete transcript may now fit.
    if is_stream && lines > max_lines && raw_text.contains(['\r', '\n']) {
        (normalized, pending) = reflow_stream(raw_text, pending);
        (lines, widest) = measure(&normalized);
    }
    if lines <= max_lines {
        return FittedText {
            font_size,
            line_height,
            pending_chars: normalized.graphemes(true).take(pending).count(),
            display: normalized,
            width: widest.ceil(),
            height: (lines.max(1) as f32) * line_height,
        };
    }

    let chars: Vec<&str> = normalized.graphemes(true).collect();
    let fit_edge = |prefix: bool, target_lines: usize| -> String {
        let build = |count: usize| -> String {
            if prefix {
                let s: String = chars[..count].concat();
                format!("{}{ELLIPSIS}", s.trim_end())
            } else {
                let start = chars.len().saturating_sub(count);
                let s: String = chars[start..].concat();
                format!("{ELLIPSIS}{s}")
            }
        };
        let mut lo = 0usize;
        let mut hi = chars.len();
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let candidate = build(mid);
            let (cnt, _) = measure(&candidate);
            if cnt <= target_lines {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        build(lo)
    };

    let display = if is_batch {
        format!("{}\n{}", fit_edge(true, 1), fit_edge(false, 1))
    } else {
        fit_edge(mode == HudMode::Error || max_lines == 1, max_lines)
    };

    let (final_lines, final_w) = measure(&display);
    let shown_chars = display.graphemes(true).count().saturating_sub(1); // exclude leading ellipsis

    FittedText {
        display,
        width: final_w.ceil().min(max_width),
        height: (final_lines.clamp(1, 2) as f32) * line_height,
        font_size,
        line_height,
        pending_chars: pending.min(shown_chars),
    }
}

/// Shape fitted text into `WrappedLine`s with either:
/// - Solid color (normal / refining / error / placeholder)
/// - Dual committed/pending colors (streaming dictation)
/// - Per-character luminous shimmer wave (polishing / correcting!)
pub fn shape_styled_hud_lines(
    text: &str,
    font: &Font,
    font_size: Pixels,
    max_width: Pixels,
    base_color: Hsla,
    pending_color: Hsla,
    pending_chars: usize,
    shimmer: Option<(f32, Hsla, Hsla)>, // (wave_pos -0.3..1.3, halo_tint, peak_white)
    window: &Window,
) -> Vec<WrappedLine> {
    if text.is_empty() {
        return Vec::new();
    }

    let runs: Vec<TextRun> = if let Some((wave_pos, tint_color, peak_color)) = shimmer {
        let total_chars = text.graphemes(true).count().max(1);
        let mut out = Vec::with_capacity(total_chars);
        for (idx, ch) in text.graphemes(true).enumerate() {
            let len = ch.len();
            if ch == "\n" {
                out.push(TextRun {
                    len,
                    font: font.clone(),
                    color: base_color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
                continue;
            }
            let u = if total_chars <= 1 {
                0.5
            } else {
                idx as f32 / (total_chars - 1) as f32
            };
            // Gaussian-like highlight band sweeping left-to-right across the text
            let dist = (u - wave_pos).abs();
            let color = if dist < 0.08 {
                let k = 1.0 - dist / 0.08;
                lerp_hsla(tint_color, peak_color, k * k)
            } else if dist < 0.24 {
                let k = 1.0 - (dist - 0.08) / 0.16;
                lerp_hsla(base_color, tint_color, k * k)
            } else {
                base_color
            };
            out.push(TextRun {
                len,
                font: font.clone(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
        out
    } else if pending_chars > 0 {
        let total_chars = text.graphemes(true).count();
        let committed_count = total_chars.saturating_sub(pending_chars);
        let split_byte = text
            .grapheme_indices(true)
            .nth(committed_count)
            .map(|(idx, _)| idx)
            .unwrap_or(text.len());
        let mut out = Vec::with_capacity(2);
        if split_byte > 0 {
            out.push(TextRun {
                len: split_byte,
                font: font.clone(),
                color: base_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
        if split_byte < text.len() {
            out.push(TextRun {
                len: text.len() - split_byte,
                font: font.clone(),
                color: pending_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
        out
    } else {
        vec![TextRun {
            len: text.len(),
            font: font.clone(),
            color: base_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }]
    };

    window
        .text_system()
        .shape_text(
            SharedString::from(text.to_string()),
            font_size,
            &runs,
            Some(max_width),
            None,
        )
        .map(|small| small.into_vec())
        .unwrap_or_default()
}

pub fn lerp_hsla(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let t = t.clamp(0.0, 1.0);
    // Shortest-path hue interpolation when both colors are saturated
    let h = if a.s < 0.01 {
        b.h
    } else if b.s < 0.01 {
        a.h
    } else {
        let mut dh = b.h - a.h;
        if dh > 0.5 {
            dh -= 1.0;
        } else if dh < -0.5 {
            dh += 1.0;
        }
        (a.h + dh * t).rem_euclid(1.0)
    };
    Hsla {
        h,
        s: a.s + (b.s - a.s) * t,
        l: a.l + (b.l - a.l) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

#[cfg(all(test, feature = "settings-ui-tests"))]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    async fn captions_keep_the_whole_playing_piece_on_wide_and_narrow_screens(
        cx: &mut TestAppContext,
    ) {
        cx.add_empty_window().update(|window, _| {
            let font = Font::default();
            let fit = |text: &str, width| {
                fit_hud_text(
                    text,
                    HudPresentation::Caption,
                    HudMode::ReadingSpeak,
                    0,
                    &font,
                    px(26.),
                    36.4,
                    width,
                    2,
                    window,
                )
            };
            let short = fit("前一段。\r\n\r\n当前朗读 👩‍🔬", 1200.);
            assert_eq!(short.display, "前一段。 当前朗读 👩‍🔬");
            assert_eq!(short.font_size, px(CAPTION_FONT_SIZE));
            let text = "中文".repeat(crate::tts::reading::CAPTION_PIECE_LIMIT / 2);
            let (_, full_width) =
                measure_wrapped(&text, &font, px(CAPTION_FONT_SIZE), px(10000.), window);
            // Test fonts and native fonts have different glyph widths.
            for (width, shrink) in [(full_width / 1.8, false), (full_width / 6., true)] {
                let fitted = fit(&text, width);
                assert_eq!(fitted.display, text);
                let (rows, _) = measure_wrapped(&text, &font, fitted.font_size, px(width), window);
                assert!(rows <= 2);
                assert_eq!(fitted.height, rows as f32 * fitted.line_height);
                assert_eq!(fitted.font_size < px(CAPTION_FONT_SIZE), shrink);
            }
        });
    }

    #[gpui_kit::test]
    async fn stream_reflows_paragraphs_only_when_they_overflow(cx: &mut TestAppContext) {
        cx.add_empty_window().update(|window, _| {
            let fit = |text: &str, pending| {
                fit_hud_text(
                    text,
                    HudPresentation::Stream,
                    HudMode::PushToTalk,
                    pending,
                    &Font::default(),
                    px(15.),
                    22.,
                    120.,
                    2,
                    window,
                )
            };
            assert_eq!(fit("第一行\n第二行", 0).display, "第一行\n第二行");

            let short = fit("甲\r\n \r\n👩‍🔬", 4);
            assert_eq!(short.display, "甲 👩‍🔬");
            assert_eq!(short.pending_chars, 2);

            let prefix = "文".repeat(40);
            let long = fit(&format!("{prefix}\n\n最新一句"), 4);
            assert_eq!(long.display, fit(&format!("{prefix} 最新一句"), 4).display);
            assert!(long.display.starts_with("…文"));
            assert!(long.display.ends_with("文 最新一句"));
            assert_eq!(long.height, 44.);
            assert_eq!(long.pending_chars, 4);
        });
    }
}
