//! The GPU-rendered HUD view (`HudView`).
use crate::i18n::tr;

use std::sync::Arc;
use std::time::Instant;
use unicode_segmentation::UnicodeSegmentation;

use gpui_kit::{
    BorderStyle, Bounds, ContentMask, Context, Corners, Edges, Font, FontWeight, Hsla, Pixels,
    TextAlign, Window, WrappedLine, canvas, div, img, point, prelude::*, px, quad, rgba, size,
};

use super::effects::{
    STANDARD_OUTER_CANVAS_PX, STANDARD_RING_CANVAS_PX, bar_color_for_mode, halo_meter_params,
    paint_capsule_surface, paint_enhanced_halo_meter, paint_horizon_meter, paint_refine_horizon,
    paint_waveform_bars, palette_for_wait, standard_halo_textures,
};
use super::icons::{
    paint_alert_icon, paint_mic_icon, paint_speaking_icon, paint_wait_spinner, paint_wand_icon,
};
use super::physics::{Spring1D, TimedEase1D, ease_in_out_sine};
use super::state::{
    HudMode, HudPresentation, HudSharedState, StatusIconKind, VisualStyleMode, WAVEFORM_BAR_COUNT,
};
use super::text_fit::{fit_hud_text, shape_styled_hud_lines};
use crate::{Bus, Event, audio::Levels, platform::HUD_SHADOW_PAD, trace};

// Each slot has a fixed font, size and width. Refit only when its content or appearance changes.
#[derive(Default)]
struct Label(Option<(String, Hsla, f32, Arc<WrappedLine>)>);
impl Label {
    fn shape(
        &mut self,
        text: &str,
        font: &Font,
        size: f32,
        width: f32,
        color: Hsla,
        window: &Window,
    ) -> Option<Arc<WrappedLine>> {
        let scale = window.scale_factor();
        if let Some((previous, tint, dpi, line)) = &self.0
            && previous == text
            && *tint == color
            && *dpi == scale
        {
            return Some(line.clone());
        }
        let fitted = fit_hud_text(
            text,
            HudPresentation::CompactRead,
            HudMode::ReadingPrepare,
            0,
            font,
            px(size),
            14.,
            width,
            1,
            window,
        );
        let line = Arc::new(
            shape_styled_hud_lines(
                &fitted.display,
                font,
                px(size),
                px(width),
                color,
                color,
                0,
                None,
                window,
            )
            .into_iter()
            .next()?,
        );
        self.0 = Some((text.into(), color, scale, line.clone()));
        Some(line)
    }
}

pub struct HudView {
    silence: Label,
    device: Label,
    countdown: Label,
    chip: Label,
    pub state: HudSharedState,
    pub levels: Levels,
    pub(super) epoch: u64,
    hide_after_clear: Option<Bus>,
    pub frame: u64,
    last_frame_at: Instant,
    static_lines: Option<Arc<[WrappedLine]>>,
    cache: Option<(
        String,
        HudPresentation,
        HudMode,
        usize,
        f32,
        f32,
        super::text_fit::FittedText,
    )>,

    // Capsule dimension animation (Spring for Enhanced, TimedEase for Standard)
    spring_w: Spring1D,
    spring_h: Spring1D,
    ease_w: TimedEase1D,
    ease_h: TimedEase1D,
}

impl HudView {
    pub fn new(epoch: u64) -> Self {
        Self {
            state: HudSharedState::new(),
            levels: Levels::default(),
            epoch,
            hide_after_clear: None,
            frame: 0,
            last_frame_at: Instant::now(),
            cache: None,
            silence: Label::default(),
            device: Label::default(),
            countdown: Label::default(),
            chip: Label::default(),
            static_lines: None,
            spring_w: Spring1D::new(40.0, 320.0, 28.0),
            spring_h: Spring1D::new(40.0, 320.0, 28.0),
            ease_w: TimedEase1D::new(40.0, 0.22),
            ease_h: TimedEase1D::new(40.0, 0.22),
        }
    }

    pub fn clear_for_hide(&mut self, epoch: u64, bus: Bus) {
        self.epoch = epoch;
        self.state = HudSharedState::new();
        self.cache = None;
        self.static_lines = None;
        self.levels = Levels::default();
        self.hide_after_clear = Some(bus);
    }

    fn hud_font(weight: FontWeight) -> Font {
        #[cfg(target_os = "macos")]
        let family = ".SystemUIFont";
        #[cfg(target_os = "windows")]
        let family = "Microsoft YaHei UI";
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let family = "sans-serif";

        Font {
            family: family.into(),
            weight,
            ..Default::default()
        }
    }
}

struct PreparedHudFrame {
    visible: bool,
    opacity: f32,
    translate_y: f32,
    scale: f32,
    capsule_w: f32,
    capsule_h: f32,
    capsule_radius: f32,
    pad_l: f32,
    pad_r: f32,
    gap: f32,

    style: VisualStyleMode,
    mode: HudMode,
    translate: bool,
    translucent: bool,
    t_sec: f32,

    show_status_icon: bool,
    status_icon: StatusIconKind,
    icon_breathe: bool,
    show_halo: bool,
    show_horizon: bool,
    show_refine: bool,
    show_waveform: bool,

    activity: f32,
    signal_present: bool,
    band_energy: [f32; 5],
    ripple_phase: f32,
    waveform_history: [f32; WAVEFORM_BAR_COUNT],

    text_lines: Arc<[WrappedLine]>,
    text_width: f32,
    text_height: f32,
    text_line_height: f32,
    text_centered: bool,

    silence_label_line: Option<Arc<WrappedLine>>,
    silence_label_w: f32,
    silence_device_line: Option<Arc<WrappedLine>>,
    silence_device_w: f32,

    countdown_line: Option<Arc<WrappedLine>>,
    countdown_w: f32,

    chip_line: Option<Arc<WrappedLine>>,
    chip_w: f32,
    chip_translate: bool,
}

impl Render for HudView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_frame_at.max(self.state.enter_at))
            .as_secs_f32()
            .min(0.05);
        self.last_frame_at = now;
        let epoch = self.epoch;
        let st = &mut self.state;
        if !st.visible {
            // A hidden surface keeps its last submitted pixels. Queue the native
            // hide from this empty frame, after GPUI has presented it. Registering
            // the callback at dismissal would run it *before* the empty draw.
            if let Some(bus) = self.hide_after_clear.take() {
                trace::detail(epoch, "hud_clear");
                window.on_next_frame(move |_, _| {
                    let _ = bus.try_send(Event::HudCleared(epoch));
                });
            }
            return div().size_full().into_any_element();
        }
        let t_sec = now.duration_since(st.enter_at).as_secs_f32();
        self.frame += 1;
        let seq = self.frame;
        let trace_frame = seq <= 3 || seq.is_multiple_of(120) || trace::all_frames();
        if trace_frame {
            trace::frame(epoch, || {
                format!("render {seq} {:?} {:?}", st.visual_style, st.mode)
            });
        }
        let prepared = {
            let (mut mic_snap, silent) = self.levels.read();
            let unit = |v: f32| if v.is_finite() { v.clamp(0., 1.) } else { 0. };
            mic_snap.activity = unit(mic_snap.activity);
            mic_snap.band_energy = mic_snap.band_energy.map(unit);
            st.mic_snapshot = mic_snap;
            if st.opening_silence_device.as_deref() != silent {
                st.opening_silence_device = silent.map(str::to_owned);
            }
            // Trigger ripple on crisp speech onset
            if mic_snap.activity > 0.28 && st.prev_activity <= 0.16 && st.halo_ripple_phase >= 0.85
            {
                st.halo_ripple_phase = 0.0;
            }
            if mic_snap.activity <= 0.16 || mic_snap.activity > 0.28 {
                st.prev_activity = mic_snap.activity;
            }
            if st.halo_ripple_phase < 1.0 {
                st.halo_ripple_phase = (st.halo_ripple_phase + dt * 1.45).min(1.0);
            }

            if st.has_reading_level {
                st.step_reading_waveform(dt);
            }
            // Compute enter/exit animation curves
            let (mut opacity, mut translate_y, mut scale) = (1.0f32, 0.0f32, 1.0f32);
            if st.exiting {
                let elapsed = st
                    .exit_at
                    .map(|t| now.duration_since(t).as_secs_f32())
                    .unwrap_or(1.0);
                let p = (elapsed * 1000.0 / super::EXIT_MS as f32).clamp(0.0, 1.0);
                let e = super::physics::cubic_bezier(p, 0., 0., 0.58, 1.);
                opacity = 1.0 - e;
                scale = 1.0 - 0.03 * e;
                translate_y = 0.;
                if p >= 1.0 {
                    st.visible = false;
                }
            } else {
                let elapsed = t_sec;
                let dur = st.enter_duration();
                if elapsed < dur {
                    let p = (elapsed / dur).clamp(0.0, 1.0);
                    let e = if st.visual_style == VisualStyleMode::Enhanced {
                        // Gentle slight-overshoot spring ease-out
                        1.0 - (-7.5 * p).exp() * (p * 5.2).cos()
                    } else {
                        super::physics::cubic_bezier(p, 0., 0., 0.58, 1.)
                    };
                    if st.visual_style == VisualStyleMode::Classic {
                        opacity = e;
                        translate_y = 6. * (1. - e);
                        scale = 0.98 + 0.02 * e;
                    } else {
                        opacity = (p / 0.65).clamp(0.0, 1.0);
                        translate_y = 7.0 * (1.0 - e);
                        scale = 0.965 + 0.035 * e;
                    }
                }
            }

            // Determine layout chrome metrics matching hud.css
            let is_caption = st.is_caption();
            let is_compact_read = st.is_compact_read() && st.mode != HudMode::Error;
            let is_icon_only = st.is_icon_only();
            let is_text_only = st.is_dictation_text_only();
            let show_silence = st.show_silence_notice();
            let text_opacity = if st.mode == HudMode::Recognizing && is_text_only {
                let p = 0.5 * (1.0 - (t_sec * std::f32::consts::PI / 1.4).cos());
                opacity * (1.0 - 0.22 * p)
            } else {
                opacity
            };
            let fade = |mut color: Hsla| {
                color.a *= text_opacity;
                color
            };

            let (pad_l, pad_r, pad_y, min_h, gap, radius) = if is_caption {
                (20.0, 20.0, 10.0, 0.0, 0.0, 14.0)
            } else if is_compact_read {
                (16.0, 16.0, 0.0, 36.0, 10.0, 18.0)
            } else if st.is_compact_read() && st.mode == HudMode::Error {
                (12.0, 16.0, 8.0, 40.0, 10.0, 20.0)
            } else if show_silence {
                (13.0, 13.0, 9.0, 40.0, 8.0, 20.0)
            } else if is_icon_only {
                (11.0, 11.0, 9.0, 40.0, 0.0, 20.0)
            } else if is_text_only {
                (14.0, 14.0, 9.0, 40.0, 10.0, 20.0)
            } else {
                (13.0, 18.0, 9.0, 40.0, 10.0, 20.0)
            };

            let show_status_icon = st.shows_status_icon();
            let show_halo = st.shows_recording_halo();
            let show_horizon = st.shows_stream_horizon();
            let show_refine = st.shows_refine_horizon();
            let show_waveform = st.shows_waveform_bars();

            let font_regular = Self::hud_font(FontWeight::NORMAL);
            let font_semi = Self::hud_font(FontWeight::SEMIBOLD);

            // Shape auxiliary chrome pieces (silence notice, countdown, intent chip)
            let width = |line: &Option<Arc<WrappedLine>>| {
                line.as_ref()
                    .map_or(0., |l| f32::from(l.unwrapped_layout.width).ceil())
            };
            let silence_label_line = if show_silence {
                self.silence.shape(
                    tr("暂未录到声音"),
                    &font_regular,
                    14.,
                    220.,
                    fade(rgba(0xffffffef).into()),
                    window,
                )
            } else {
                None
            };
            let silence_label_w = width(&silence_label_line);
            let silence_device_line = st
                .opening_silence_device
                .as_ref()
                .filter(|d| show_silence && !d.is_empty())
                .and_then(|dev| {
                    self.device.shape(
                        &format!("· {dev}"),
                        &font_regular,
                        12.,
                        120.,
                        fade(rgba(0xffffff9e).into()),
                        window,
                    )
                });
            let silence_device_w = width(&silence_device_line);
            let countdown_line = st.countdown_text().and_then(|(text, urgent)| {
                let color = if urgent { 0xf5a524ff } else { 0xffffff9e };
                self.countdown.shape(
                    &text,
                    &font_semi,
                    12.,
                    64.,
                    fade(rgba(color).into()),
                    window,
                )
            });
            let countdown_w = width(&countdown_line);
            let chip = st.intent_chip_text();
            let chip_translate = chip.as_ref().is_some_and(|(_, tr)| *tr);
            let chip_line = chip.and_then(|(text, _)| {
                let color = if chip_translate {
                    0xf9d67aff
                } else {
                    0xffffffa8
                };
                self.chip.shape(
                    &text,
                    &font_semi,
                    10.5,
                    160.,
                    fade(rgba(color).into()),
                    window,
                )
            });
            let chip_w = if chip_line.is_some() {
                width(&chip_line) + 14.
            } else {
                0.
            };

            // Calculate chrome width alongside text
            let mut chrome_w = pad_l + pad_r;
            let mut items = 0usize;
            {
                let mut add_item = |w: f32| {
                    if items > 0 {
                        chrome_w += gap;
                    }
                    chrome_w += w;
                    items += 1;
                };
                if show_status_icon {
                    add_item(if show_silence { 16.0 } else { 18.0 });
                }
                if show_halo {
                    add_item(18.0);
                }
                if show_waveform {
                    add_item((WAVEFORM_BAR_COUNT as f32) * 6.0 - 3.0);
                }
                if show_silence {
                    let sw = silence_label_w
                        + if silence_device_w > 0.0 {
                            7.0 + silence_device_w
                        } else {
                            0.0
                        };
                    add_item(sw);
                }
                if countdown_w > 0.0 {
                    add_item(countdown_w);
                }
                if chip_w > 0.0 {
                    add_item(chip_w);
                }
            }

            // Compute max capsule width & fit text using GPUI's exact logical viewport size
            let win_w = f32::from(window.viewport_size().width);
            let safe_win_cap = (win_w - 2.0 * HUD_SHADOW_PAD as f32).max(160.0);
            let max_capsule_w = if is_caption {
                (st.screen_width * 0.80).floor().min(safe_win_cap)
            } else if matches!(
                st.presentation,
                HudPresentation::Stream | HudPresentation::Batch
            ) {
                (st.screen_width * 0.50).floor().min(safe_win_cap)
            } else {
                452.0_f32.min(safe_win_cap)
            };

            let (font_size_f, line_height_f) = if is_caption {
                (26.0f32, 36.4f32)
            } else if st.mode == HudMode::Error {
                (14.0f32, 20.0f32)
            } else {
                (15.0f32, 22.0f32)
            };

            let mut text_lines = Arc::default();
            let mut text_width = 0.0f32;
            let mut text_height = 0.0f32;

            if st.has_visible_text() {
                let raw = st.raw_display_text();
                let extra_gap = if items > 0 { gap } else { 0.0 };
                let text_max_w = (max_capsule_w - chrome_w - extra_gap - 1.0).max(80.0);
                let total_chars = raw.graphemes(true).count();
                let pending_in = total_chars.saturating_sub(st.committed_chars);

                let scale = window.scale_factor();
                let fitted = if let Some((text, p, m, n, w, d, fit)) = &self.cache
                    && text == &raw
                    && *p == st.presentation
                    && *m == st.mode
                    && *n == pending_in
                    && *w == text_max_w
                    && *d == scale
                {
                    fit.clone()
                } else {
                    self.static_lines = None;
                    let fit = fit_hud_text(
                        &raw,
                        st.presentation,
                        st.mode,
                        pending_in,
                        &font_regular,
                        px(font_size_f),
                        line_height_f,
                        text_max_w,
                        2,
                        window,
                    );

                    self.cache = Some((
                        raw.clone(),
                        st.presentation,
                        st.mode,
                        pending_in,
                        text_max_w,
                        scale,
                        fit.clone(),
                    ));
                    fit
                };
                let is_placeholder = st.is_placeholder_text();
                let is_shimmer = st.mode == HudMode::Correcting && !is_compact_read && !is_caption;

                let base_color: Hsla = if st.mode == HudMode::Error {
                    rgba(0xfed6d6f7).into()
                } else if is_placeholder {
                    rgba(0xffffff80).into()
                } else if st.mode == HudMode::Refining && is_text_only {
                    rgba(0xffffffb3).into()
                } else if is_shimmer {
                    rgba(0xffffff8f).into()
                } else if is_caption {
                    rgba(0xfffffff2).into()
                } else {
                    rgba(0xffffffef).into()
                };
                let pending_color: Hsla = rgba(0xffffff7a).into();

                let shimmer = if is_shimmer {
                    let cycle = (t_sec % 1.65) / 1.65;
                    let wave_pos = if cycle < 0.82 {
                        let p = ease_in_out_sine(cycle / 0.82);
                        -0.25 + 1.50 * p
                    } else {
                        1.40 // calm breath before next sweep
                    };
                    let (tint, peak): (Hsla, Hsla) = if st.is_translate_optical() {
                        (rgba(0xfde68ad8).into(), rgba(0xfffbebff).into())
                    } else {
                        (rgba(0xdce2ffd0).into(), rgba(0xffffffff).into())
                    };
                    Some((wave_pos, fade(tint), fade(peak)))
                } else {
                    None
                };

                let reusable = !is_placeholder && shimmer.is_none() && text_opacity == 1.;
                text_lines = if reusable && let Some(lines) = &self.static_lines {
                    lines.clone()
                } else {
                    let pending = if is_placeholder || is_shimmer {
                        0
                    } else {
                        fitted.pending_chars
                    };
                    let shape = |wave, tail| {
                        shape_styled_hud_lines(
                            &fitted.display,
                            &font_regular,
                            px(font_size_f),
                            px(text_max_w),
                            fade(base_color),
                            fade(pending_color),
                            tail,
                            wave,
                            window,
                        )
                    };
                    let mut lines = shape(shimmer, pending);
                    if is_shimmer || pending > 0 {
                        // GPUI splits font runs on color changes. Keep glyph positions and
                        // wrapping identical to the measured text as the highlight moves.
                        let layout = if is_shimmer {
                            self.static_lines
                                .get_or_insert_with(|| shape(None, 0).into())
                                .clone()
                        } else {
                            // Only cache the final colored lines for streaming text.
                            shape(None, 0).into()
                        };
                        for (colored, measured) in lines.iter_mut().zip(layout.iter()) {
                            **colored = Arc::clone(measured);
                        }
                    }
                    let lines: Arc<[WrappedLine]> = lines.into();
                    if reusable {
                        self.static_lines = Some(lines.clone());
                    }
                    lines
                };
                text_width = fitted.width;
                text_height = fitted.height;
                if items > 0 {
                    chrome_w += gap;
                }
                chrome_w += text_width;
            }

            // Target capsule dimensions
            let mut target_w = chrome_w.min(max_capsule_w);
            if is_icon_only {
                target_w = 40.0;
            }
            let content_h = if text_height > 0.0 {
                text_height
            } else if show_silence {
                20.0
            } else if show_halo {
                22.0
            } else {
                18.0
            };
            let target_h = if is_compact_read {
                36.0
            } else if is_icon_only {
                40.0
            } else {
                (content_h + pad_y * 2.0).max(min_h)
            };

            // Monotonic floor width during streaming so partial revisions never jitter narrower
            let streaming = st.is_dictation_recording() && text_width > 0.0;
            if streaming {
                target_w = target_w.max(st.capsule_floor_width);
                target_w = target_w.min(max_capsule_w);
                st.capsule_floor_width = target_w;
            } else {
                st.capsule_floor_width = 0.0;
            }

            // Step size animation (Captions snap cleanly like VoiceX `fitCapsuleSize`)
            let (capsule_w, capsule_h) = if is_caption || st.snap_size_next {
                self.spring_w.snap(target_w);
                self.spring_h.snap(target_h);
                self.ease_w.snap(target_w);
                self.ease_h.snap(target_h);
                st.snap_size_next = false;
                (target_w, target_h)
            } else if st.visual_style == VisualStyleMode::Enhanced {
                self.spring_w.set_target(target_w);
                self.spring_h.set_target(target_h);
                let w = self.spring_w.step(dt);
                let h = self.spring_h.step(dt);
                self.ease_w.snap(w);
                self.ease_h.snap(h);
                (w, h)
            } else {
                self.ease_w.set_target(target_w);
                self.ease_h.set_target(target_h);
                let w = self.ease_w.step(dt);
                let h = self.ease_h.step(dt);
                self.spring_w.snap(w);
                self.spring_h.snap(h);
                (w, h)
            };

            let sizes_animating = !self.spring_w.is_settled()
                || !self.spring_h.is_settled()
                || !self.ease_w.is_settled()
                || !self.ease_h.is_settled();

            let active_frames = st.needs_animation_frame(t_sec) || sizes_animating;
            if st.visible && active_frames {
                window.request_animation_frame();
            }

            let icon_breathe = matches!(
                st.mode,
                HudMode::ReadingPrepare | HudMode::ReadingTranslate | HudMode::ReadingSpeak
            ) && !show_silence;

            PreparedHudFrame {
                visible: st.visible && !(is_caption && text_lines.is_empty()),
                opacity,
                translate_y,
                scale,
                capsule_w: capsule_w.max(36.0),
                capsule_h: capsule_h.max(32.0),
                capsule_radius: radius,
                pad_l,
                pad_r,
                gap,
                style: st.visual_style,
                mode: st.mode,
                translate: st.is_translate_optical(),
                translucent: st.translucent,
                t_sec,
                show_status_icon,
                status_icon: st.active_status_icon(),
                icon_breathe,
                show_halo,
                show_horizon,
                show_refine,
                show_waveform,
                activity: st.mic_snapshot.activity,
                signal_present: st.mic_snapshot.signal_present,
                band_energy: st.mic_snapshot.band_energy,
                ripple_phase: st.halo_ripple_phase,
                waveform_history: st.waveform_history,
                text_lines,
                text_width,
                text_height,
                text_line_height: line_height_f,
                text_centered: is_caption,
                silence_label_line,
                silence_label_w,
                silence_device_line,
                silence_device_w,
                countdown_line,
                countdown_w,
                chip_line,
                chip_w,
                chip_translate,
            }
        };

        // Compute optional exact CSS radial-gradient mist halo overlay for Standard mode
        let standard_halo_overlay = if prepared.visible
            && prepared.opacity > 0.005
            && prepared.show_halo
            && prepared.style == VisualStyleMode::Classic
        {
            let vp = window.viewport_size();
            let pad_bottom = HUD_SHADOW_PAD as f32;
            let max_safe_w = (f32::from(vp.width) - 2.0 * pad_bottom).max(40.0);
            let scaled_w = (prepared.capsule_w * prepared.scale).min(max_safe_w);
            let scaled_h = prepared.capsule_h * prepared.scale;
            let cap_x = f32::from(vp.width) * 0.5 - scaled_w * 0.5;
            let cap_y = f32::from(vp.height) - pad_bottom - scaled_h + prepared.translate_y;
            let radius = (prepared.capsule_radius * prepared.scale).min(scaled_h * 0.5);

            let is_centered_pill = prepared.silence_label_line.is_none()
                && prepared.text_lines.is_empty()
                && prepared.countdown_line.is_none()
                && prepared.chip_line.is_none();
            let halo_rel_x = if is_centered_pill {
                scaled_w * 0.5
            } else {
                let mut x = prepared.pad_l;
                if prepared.show_status_icon {
                    x += 18.0 + prepared.gap;
                }
                x + 9.0
            };
            let halo_rel_y = scaled_h * 0.5;

            let (ring_scale, ring_op, outer_scale, outer_op) =
                halo_meter_params(prepared.activity, prepared.signal_present);
            let textures = standard_halo_textures();
            let (outer_tex, ring_tex) = if prepared.translate {
                (
                    Arc::clone(&textures.gold_outer),
                    Arc::clone(&textures.gold_ring),
                )
            } else {
                (
                    Arc::clone(&textures.cool_outer),
                    Arc::clone(&textures.cool_ring),
                )
            };
            let outer_d = (STANDARD_OUTER_CANVAS_PX * outer_scale * prepared.scale).max(4.0);
            let ring_d = (STANDARD_RING_CANVAS_PX * ring_scale * prepared.scale).max(4.0);

            Some(
                div()
                    .absolute()
                    .left(px(cap_x))
                    .top(px(cap_y))
                    .w(px(scaled_w))
                    .h(px(scaled_h))
                    .rounded(px(radius))
                    .overflow_hidden()
                    .child(
                        img(outer_tex)
                            .absolute()
                            .left(px(halo_rel_x - outer_d * 0.5))
                            .top(px(halo_rel_y - outer_d * 0.5))
                            .w(px(outer_d))
                            .h(px(outer_d))
                            .rounded_full()
                            .opacity((outer_op * prepared.opacity).clamp(0.0, 1.0)),
                    )
                    .child(
                        img(ring_tex)
                            .absolute()
                            .left(px(halo_rel_x - ring_d * 0.5))
                            .top(px(halo_rel_y - ring_d * 0.5))
                            .w(px(ring_d))
                            .h(px(ring_d))
                            .rounded_full()
                            .opacity((ring_op * prepared.opacity).clamp(0.0, 1.0)),
                    ),
            )
        } else {
            None
        };

        // Classic uses GPUI images for the halo. Paint them between the surface and the text.
        let layered = standard_halo_overlay.is_some();
        let prepared = Arc::new(prepared);
        let surface = layered.then(|| {
            let frame = prepared.clone();
            canvas(
                move |_, _, _| frame,
                move |bounds, frame, window, _| {
                    paint_surface(bounds, &frame, window);
                },
            )
            .absolute()
            .size_full()
        });
        div()
            .relative()
            .size_full()
            .children(surface)
            .children(standard_halo_overlay)
            .child(
                canvas(
                    move |_bounds, _window, _cx| prepared,
                    move |bounds, frame, window, cx| {
                        if !frame.visible || frame.opacity <= 0.005 {
                            return;
                        }
                        let capsule = if layered {
                            capsule_bounds(bounds, &frame)
                        } else {
                            paint_surface(bounds, &frame, window)
                        };
                        paint_hud_frame(capsule, &frame, window, cx);
                        if trace_frame {
                            trace::frame(epoch, || {
                                format!(
                                    "paint {seq} {:.3} {:.2} {:.1} {:.1}",
                                    frame.opacity, frame.activity, frame.capsule_w, frame.capsule_h
                                )
                            });
                        }
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }
}

fn capsule_bounds(win_bounds: Bounds<Pixels>, f: &PreparedHudFrame) -> Bounds<Pixels> {
    let pad_bottom = HUD_SHADOW_PAD as f32;
    let max_safe_w = (f32::from(win_bounds.size.width) - 2.0 * pad_bottom).max(40.0);
    let scaled_w = (f.capsule_w * f.scale).min(max_safe_w);
    let scaled_h = f.capsule_h * f.scale;

    let cx_win = f32::from(win_bounds.origin.x) + f32::from(win_bounds.size.width) * 0.5;
    let bottom_win = f32::from(win_bounds.bottom()) - pad_bottom;

    let cap_x = cx_win - scaled_w * 0.5;
    let cap_y = bottom_win - scaled_h + f.translate_y;
    Bounds::new(
        point(px(cap_x), px(cap_y)),
        size(px(scaled_w), px(scaled_h)),
    )
}

fn paint_surface(
    bounds: Bounds<Pixels>,
    f: &PreparedHudFrame,
    window: &mut Window,
) -> Bounds<Pixels> {
    let capsule_bounds = capsule_bounds(bounds, f);
    let scaled_h = f32::from(capsule_bounds.size.height);
    let radius = (f.capsule_radius * f.scale).min(scaled_h * 0.5);

    // 1. Capsule surface, drop shadows, specular rim & ambient aura
    paint_capsule_surface(
        capsule_bounds,
        radius,
        f.mode,
        f.translate,
        f.translucent,
        f.style,
        f.activity,
        f.t_sec,
        f.opacity,
        window,
    );

    capsule_bounds
}

fn paint_hud_frame(
    capsule_bounds: Bounds<Pixels>,
    f: &PreparedHudFrame,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    let cap_x = f32::from(capsule_bounds.origin.x);
    let cap_y = f32::from(capsule_bounds.origin.y);
    let scaled_w = f32::from(capsule_bounds.size.width);
    let scaled_h = f32::from(capsule_bounds.size.height);
    // 2. Clip interior contents to capsule bounds so smooth width/height morphing never overflows
    window.with_content_mask(
        Some(ContentMask {
            bounds: capsule_bounds,
        }),
        |window| {
            // 2a. Non-layout optical overlay (bottom acoustic horizon / refine cruise beam)
            if f.show_horizon {
                paint_horizon_meter(
                    capsule_bounds,
                    f.activity,
                    f.signal_present,
                    f.band_energy,
                    f.translate,
                    f.style,
                    f.t_sec,
                    f.opacity,
                    window,
                );
            } else if f.show_refine {
                paint_refine_horizon(
                    capsule_bounds,
                    f.translate,
                    f.style,
                    f.t_sec,
                    f.opacity,
                    window,
                );
            }

            let center_y = cap_y + scaled_h * 0.5;
            let mut cursor_x = cap_x + f.pad_l;
            let mut painted_any = false;
            let advance_gap = |x: &mut f32, any: &mut bool| {
                if *any {
                    *x += f.gap;
                }
                *any = true;
            };

            // 2b. Status icon
            if f.show_status_icon {
                advance_gap(&mut cursor_x, &mut painted_any);
                let is_silence = f.silence_label_line.is_some();
                let icon_box = if is_silence { 16.0 } else { 18.0 };
                let ic_center = point(px(cursor_x + icon_box * 0.5), px(center_y));

                let (breathe_scale, breathe_op) = if f.icon_breathe {
                    let s = 0.5 - 0.5 * (f.t_sec * std::f32::consts::TAU / 1.6).cos();
                    (1.0 + 0.08 * s, 0.40 + 0.60 * s)
                } else {
                    (1.0, 1.0)
                };
                let op = f.opacity * breathe_op;

                let mut icon_col: Hsla = if is_silence {
                    rgba(0xd9b57dff).into()
                } else {
                    match f.mode {
                        HudMode::Recognizing | HudMode::Refining | HudMode::ReadingPrepare => {
                            rgba(0x4f8cffff).into()
                        }
                        HudMode::Correcting | HudMode::ReadingTranslate => rgba(0x8f9cffff).into(),
                        HudMode::Error => rgba(0xf87171ff).into(),
                        _ => rgba(0xffffffeb).into(),
                    }
                };
                icon_col.a *= op;

                match f.status_icon {
                    StatusIconKind::Mic => {
                        paint_mic_icon(ic_center, icon_box * breathe_scale, icon_col, window);
                    }
                    StatusIconKind::Wait => {
                        let (base, bright) = palette_for_wait(f.mode, f.translate);
                        paint_wait_spinner(
                            ic_center,
                            9.5,
                            f.t_sec,
                            base,
                            bright,
                            f.style == VisualStyleMode::Enhanced,
                            f.opacity,
                            window,
                        );
                    }
                    StatusIconKind::Speaking => {
                        paint_speaking_icon(ic_center, icon_box * breathe_scale, icon_col, window);
                    }
                    StatusIconKind::Wand => {
                        paint_wand_icon(ic_center, icon_box * breathe_scale, icon_col, window);
                    }
                    StatusIconKind::Alert => {
                        paint_alert_icon(ic_center, icon_box, icon_col, window);
                    }
                }
                cursor_x += icon_box;
            }

            // 2c. Hollow soft-halo microphone meter
            // Standard mode renders exact CSS radial-gradient mist textures as GPU `img()` layers;
            // Enhanced mode renders the jewel-like ring + 5-band harmonic contour + ripple here.
            if f.show_halo {
                advance_gap(&mut cursor_x, &mut painted_any);
                if f.style == VisualStyleMode::Enhanced {
                    let halo_cx = if f.silence_label_line.is_none()
                        && f.text_lines.is_empty()
                        && f.countdown_line.is_none()
                        && f.chip_line.is_none()
                    {
                        cap_x + scaled_w * 0.5
                    } else {
                        cursor_x + 9.0
                    };
                    paint_enhanced_halo_meter(
                        point(px(halo_cx), px(center_y)),
                        f.activity,
                        f.signal_present,
                        f.band_energy,
                        f.ripple_phase,
                        (scaled_h * 0.5)
                            .min(halo_cx - cap_x)
                            .min(cap_x + scaled_w - halo_cx)
                            - 1.,
                        f.translate,
                        f.t_sec,
                        f.opacity,
                        window,
                    );
                }
                cursor_x += 18.0;
            }

            // 2d. Reading 15-bar waveform
            if f.show_waveform {
                advance_gap(&mut cursor_x, &mut painted_any);
                let wf_w = (WAVEFORM_BAR_COUNT as f32) * 6.0 - 3.0;
                paint_waveform_bars(
                    point(px(cursor_x), px(center_y - 9.0)),
                    &f.waveform_history,
                    bar_color_for_mode(f.mode),
                    f.style,
                    f.opacity,
                    window,
                );
                cursor_x += wf_w;
            }

            // 2e. Main transcript / caption / error text
            if !f.text_lines.is_empty() {
                advance_gap(&mut cursor_x, &mut painted_any);
                let text_x = if f.text_centered {
                    cap_x + f.pad_l
                } else {
                    cursor_x
                };
                let text_box_w = if f.text_centered {
                    (scaled_w - f.pad_l - f.pad_r).max(20.0)
                } else {
                    f.text_width.max(10.0)
                };
                let mut line_y = center_y - f.text_height * 0.5;
                let align = if f.text_centered {
                    TextAlign::Center
                } else {
                    TextAlign::Left
                };
                for line in f.text_lines.iter() {
                    let wrapped_cnt = line.wrap_boundaries.len() + 1;
                    let h = wrapped_cnt as f32 * f.text_line_height;
                    let _ = line.paint(
                        point(px(text_x), px(line_y)),
                        px(f.text_line_height),
                        align,
                        Some(Bounds::new(
                            point(px(text_x), px(line_y)),
                            size(px(text_box_w), px(h)),
                        )),
                        window,
                        cx,
                    );
                    line_y += h;
                }
                cursor_x += f.text_width;
            }

            // 2f. Opening silence notice + truncated mic device name
            if let Some(label_line) = &f.silence_label_line {
                advance_gap(&mut cursor_x, &mut painted_any);
                let _ = label_line.paint(
                    point(px(cursor_x), px(center_y - 10.0)),
                    px(20.0),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
                cursor_x += f.silence_label_w;
                if let Some(dev_line) = &f.silence_device_line {
                    cursor_x += 7.0;
                    let _ = dev_line.paint(
                        point(px(cursor_x), px(center_y - 8.5)),
                        px(18.0),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                    cursor_x += f.silence_device_w;
                }
            }

            // 2g. Countdown (tabular-nums, urgent amber <= 10s)
            if let Some(cd_line) = &f.countdown_line {
                advance_gap(&mut cursor_x, &mut painted_any);
                let _ = cd_line.paint(
                    point(px(cursor_x), px(center_y - 7.5)),
                    px(15.0),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
                cursor_x += f.countdown_w;
            }

            // 2h. Intent / reading chip
            if let Some(chip_line) = &f.chip_line {
                advance_gap(&mut cursor_x, &mut painted_any);
                let chip_h = 18.0f32;
                let chip_bounds = Bounds::new(
                    point(px(cursor_x), px(center_y - chip_h * 0.5)),
                    size(px(f.chip_w), px(chip_h)),
                );
                let mut fill: Hsla = if f.chip_translate {
                    rgba(0xf9d67a24).into()
                } else {
                    rgba(0xffffff16).into()
                };
                fill.a *= f.opacity;
                window.paint_quad(quad(
                    chip_bounds,
                    Corners::all(px(9.0)),
                    fill,
                    Edges::default(),
                    Hsla::transparent_black(),
                    BorderStyle::Solid,
                ));
                let _ = chip_line.paint(
                    point(px(cursor_x + 7.0), px(center_y - 6.5)),
                    px(14.0),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        },
    );
}
