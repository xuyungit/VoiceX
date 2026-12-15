//! GPU optical effects for VoiceX GPUI HUD.
//!
//! Every effect supports both:
//! - `VisualStyleMode::Classic`: faithful 1:1 reproduction of VoiceX's CSS HUD
//! - `VisualStyleMode::Enhanced`: Metal-accelerated optical upgrade with
//!   analytical Gaussian blooms, specular hardware rims, 5-band acoustic aurora,
//!   voice-onset halo ripples, and direction-aware comet beams.

use std::f32::consts::TAU;
use std::sync::{Arc, OnceLock};

use gpui_kit::{
    BorderStyle, Bounds, BoxShadow, Corners, Edges, Hsla, LineCap, LineJoin, PathBuilder,
    PathStyle, Pixels, Point, RenderImage, Size, StrokeOptions, Window, linear_color_stop,
    linear_gradient, point, px, quad, rgba, size,
};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;

use super::physics::ease_refine_cruise;
use super::state::{HudMode, VisualStyleMode, WAVEFORM_BAR_COUNT};

#[derive(Clone, Copy)]
pub struct OpticalPalette {
    pub core: Hsla,
    pub bright: Hsla,
    pub glow: Hsla,
    pub subtle: Hsla,
}

pub fn palette_for_dictation(translate: bool) -> OpticalPalette {
    if translate {
        // Scheme T2 Champagne Gold
        OpticalPalette {
            core: rgba(0xf9d67aff).into(),
            bright: rgba(0xfffbebff).into(),
            glow: rgba(0xfde68aff).into(),
            subtle: rgba(0xeeba52ff).into(),
        }
    } else {
        // Cool Moonlight Silver-White
        OpticalPalette {
            core: rgba(0xf0f4f8ff).into(),
            bright: rgba(0xffffffff).into(),
            glow: rgba(0xebf4ffff).into(),
            subtle: rgba(0xdbeafeff).into(),
        }
    }
}

pub fn palette_for_wait(mode: HudMode, translate: bool) -> (Hsla, Hsla) {
    if translate {
        (rgba(0xeeba52ff).into(), rgba(0xfff5d4ff).into())
    } else if mode == HudMode::Correcting {
        (rgba(0x8f9cffff).into(), rgba(0xe4e8ffff).into())
    } else {
        (rgba(0x4f8cffff).into(), rgba(0xdaecffff).into())
    }
}

pub fn bar_color_for_mode(mode: HudMode) -> Hsla {
    match mode {
        HudMode::Recognizing | HudMode::Refining | HudMode::ReadingPrepare => {
            rgba(0x4f8cffff).into()
        }
        HudMode::Correcting | HudMode::ReadingTranslate => rgba(0x8f9cffff).into(),
        _ => rgba(0xffffffeb).into(),
    }
}

const FAR_SHADOW_ALPHA: f32 = 0.34;
const NEAR_SHADOW_ALPHA: f32 = 0.28;
const TRANSLUCENT_ALPHA: f32 = 0.88;

fn capsule_fill(hex: u32, translucent: bool, opacity: f32) -> Hsla {
    let mut color = rgba(hex);
    if translucent {
        // GPUI also paints both black shadows underneath the capsule. Account for
        // their combined coverage so the interior transmits the same background
        // as the original CSS surface. Blur softens the shadow near the edges.
        let through_shadows = (1.0 - FAR_SHADOW_ALPHA) * (1.0 - NEAR_SHADOW_ALPHA);
        color.a = 1.0 - (1.0 - TRANSLUCENT_ALPHA) / through_shadows;
        // Preserve the premultiplied tint when lowering the fill alpha.
        let gain = TRANSLUCENT_ALPHA / color.a;
        color.r *= gain;
        color.g *= gain;
        color.b *= gain;
    }
    color.a *= opacity;
    color.into()
}

/// Paint the dark capsule container, shadows, specular top rim, and mode-aware ambient aura.
pub fn paint_capsule_surface(
    capsule_bounds: Bounds<Pixels>,
    radius: f32,
    mode: HudMode,
    translate: bool,
    translucent: bool,
    style: VisualStyleMode,
    activity: f32,
    t_sec: f32,
    opacity: f32,
    window: &mut Window,
) {
    let corners = Corners::all(px(radius));
    let is_error = mode == HudMode::Error;

    // 1. Compact, dark drop shadows.
    // Never place a large-radius bright drop shadow outside the capsule: GPUI clamps
    // shadow quads to a square bounding box, so bright wide-blur glows clip visibly
    // as a faint pulsating square against teal/light wallpapers!
    let shadows = [
        BoxShadow::new(
            px(0.0),
            px(4.0),
            Hsla {
                h: 0.0,
                s: 0.0,
                l: 0.0,
                a: FAR_SHADOW_ALPHA * opacity,
            },
        )
        .blur_radius(px(14.0)),
        BoxShadow::new(
            px(0.0),
            px(1.0),
            Hsla {
                h: 0.0,
                s: 0.0,
                l: 0.0,
                a: NEAR_SHADOW_ALPHA * opacity,
            },
        )
        .blur_radius(px(3.0)),
    ];

    window.paint_drop_shadows(capsule_bounds, corners, &shadows);

    // 2. Capsule fill surface
    let fill = |hex| capsule_fill(hex, translucent, opacity);
    let surface_bg = if style == VisualStyleMode::Enhanced {
        let (top, bottom) = if is_error {
            (0x3a1c1fff, 0x2a1215ff)
        } else {
            (0x222429ff, 0x16171aff)
        };
        linear_gradient(
            180.0,
            linear_color_stop(fill(top), 0.0),
            linear_color_stop(fill(bottom), 1.0),
        )
    } else {
        fill(if is_error { 0x341a1cff } else { 0x1b1c1fff }).into()
    };

    let hairline_alpha = if style == VisualStyleMode::Enhanced {
        0.13 * opacity
    } else {
        0.09 * opacity
    };
    let hairline = if style == VisualStyleMode::Enhanced && translate && !is_error {
        let mut c: Hsla = rgba(0xfde68aff).into();
        c.a = 0.22 * opacity;
        c
    } else if style == VisualStyleMode::Enhanced && is_error {
        let mut c: Hsla = rgba(0xf87171ff).into();
        c.a = 0.25 * opacity;
        c
    } else {
        Hsla {
            h: 0.0,
            s: 0.0,
            l: 1.0,
            a: hairline_alpha,
        }
    };

    window.paint_quad(quad(
        capsule_bounds,
        corners,
        surface_bg,
        Edges::all(px(1.0)),
        hairline,
        BorderStyle::Solid,
    ));

    // 3. Enhanced hardware specular top bevel + inner rim reflection
    if style == VisualStyleMode::Enhanced {
        let mut top_bevel = if translate && !is_error {
            let mut c: Hsla = rgba(0xfff5d4ff).into();
            c.a = 0.16 * opacity;
            c
        } else {
            Hsla {
                h: 0.6,
                s: 0.15,
                l: 0.96,
                a: 0.15 * opacity,
            }
        };
        if is_error {
            top_bevel = rgba(0xfecacaff).into();
            top_bevel.a = 0.14 * opacity;
        }
        let mut inset_shadows = vec![
            BoxShadow::new(px(0.0), px(1.0), top_bevel)
                .blur_radius(px(1.5))
                .inset(),
        ];

        // Mode-aware subtle interior edge glow (strictly clipped inside the rounded capsule,
        // so it adds richness without EVER creating an exterior square halo!)
        let inner_aura = if is_error {
            let mut c: Hsla = rgba(0xf87171ff).into();
            c.a = 0.18 * opacity;
            Some(c)
        } else if translate {
            let mut c: Hsla = rgba(0xf5c45eff).into();
            c.a = (0.10 + 0.14 * activity) * opacity;
            Some(c)
        } else if mode == HudMode::Correcting || mode == HudMode::ReadingTranslate {
            let pulse = 0.5 + 0.5 * (t_sec * 3.0).sin();
            let mut c: Hsla = rgba(0x8f9cffff).into();
            c.a = (0.10 + 0.10 * pulse) * opacity;
            Some(c)
        } else if matches!(
            mode,
            HudMode::Recognizing | HudMode::Refining | HudMode::ReadingPrepare
        ) {
            let pulse = 0.5 + 0.5 * (t_sec * 2.6).sin();
            let mut c: Hsla = rgba(0x4f8cffff).into();
            c.a = (0.08 + 0.08 * pulse) * opacity;
            Some(c)
        } else if matches!(mode, HudMode::PushToTalk | HudMode::HandsFree) && activity > 0.04 {
            let mut c: Hsla = rgba(0xdbeafeff).into();
            c.a = (0.12 * activity) * opacity;
            Some(c)
        } else {
            None
        };
        if let Some(aura) = inner_aura {
            inset_shadows.push(
                BoxShadow::new(px(0.0), px(0.0), aura)
                    .blur_radius(px(8.0))
                    .inset(),
            );
        }

        window.paint_inset_shadows(capsule_bounds, corners, &inset_shadows);

        // During AI polishing, sweep a subtle hairline specular highlight along the top bevel
        if mode == HudMode::Correcting {
            let cycle = (t_sec % 1.65) / 1.65;
            if cycle < 0.82 {
                let p = super::physics::ease_in_out_sine(cycle / 0.82);
                let w = f32::from(capsule_bounds.size.width);
                let beam_w = (w * 0.28).clamp(36.0, 120.0);
                let span = w - 2. * radius;
                if span <= 0. {
                    return;
                }
                let beam_w = beam_w.min(span);
                let bx = f32::from(capsule_bounds.origin.x) + radius + (span - beam_w) * p;
                let by = f32::from(capsule_bounds.origin.y) + 0.5;
                let pal = palette_for_dictation(translate);
                paint_center_faded_bar(
                    point(px(bx), px(by)),
                    size(px(beam_w), px(1.2)),
                    pal.bright,
                    0.42 * opacity,
                    window,
                );
            }
        }
    }
}

/// Exact procedural BGRA textures reproducing VoiceX's CSS `radial-gradient` hollow halo
/// (`hud.css:654-700`) pixel-for-pixel for Standard mode.
pub struct StandardHaloTextures {
    pub cool_outer: Arc<RenderImage>,
    pub cool_ring: Arc<RenderImage>,
    pub gold_outer: Arc<RenderImage>,
    pub gold_ring: Arc<RenderImage>,
}

/// Generates a 96x96 straight-BGRA `RenderImage` from radial gradient stops `(css_pct_0_to_1, [r, g, b, a_0_to_1])`.
/// `canvas_over_css_box` is `texture_diameter / css_box_diameter` (> 1.0 so the outer transparent stop
/// reaches 0.0 alpha strictly inside the circular texture, eliminating any square edge clip!).
fn build_radial_texture(stops: &[(f32, [f32; 4])], canvas_over_css_box: f32) -> Arc<RenderImage> {
    const DIM: u32 = 96;
    let mut img = RgbaImage::new(DIM, DIM);
    let half = (DIM as f32 - 1.0) * 0.5;

    for y in 0..DIM {
        for x in 0..DIM {
            let dx = (x as f32 - half) / half;
            let dy = (y as f32 - half) / half;
            // CSS `radial-gradient(circle, ...)` defaults to `farthest-corner` = sqrt(2) * (css_box / 2).
            let r_canvas = (dx * dx + dy * dy).sqrt();
            let r = (r_canvas * canvas_over_css_box) / std::f32::consts::SQRT_2;

            let rgba = if r_canvas >= 1.0 {
                [0.0, 0.0, 0.0, 0.0]
            } else if r <= stops[0].0 {
                stops[0].1
            } else if r >= stops[stops.len() - 1].0 {
                stops[stops.len() - 1].1
            } else {
                let mut col = stops[stops.len() - 1].1;
                for w in stops.windows(2) {
                    let (r0, c0) = w[0];
                    let (r1, c1) = w[1];
                    if r <= r1 {
                        let t = ((r - r0) / (r1 - r0).max(1e-5)).clamp(0.0, 1.0);
                        col = [
                            c0[0] + (c1[0] - c0[0]) * t,
                            c0[1] + (c1[1] - c0[1]) * t,
                            c0[2] + (c1[2] - c0[2]) * t,
                            c0[3] + (c1[3] - c0[3]) * t,
                        ];
                        break;
                    }
                }
                col
            };

            // GPUI RenderImage expects straight BGRA byte order (`[B, G, R, A]`)
            let b = (rgba[2].clamp(0.0, 255.0)).round() as u8;
            let g = (rgba[1].clamp(0.0, 255.0)).round() as u8;
            let red = (rgba[0].clamp(0.0, 255.0)).round() as u8;
            let a = (rgba[3].clamp(0.0, 1.0) * 255.0).round() as u8;
            img.put_pixel(x, y, image::Rgba([b, g, red, a]));
        }
    }

    Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(img), 1)))
}

/// Texture canvas diameters (at scale = 1.0) large enough that CSS `farthest-corner`
/// outer fade stops reach 0.0 alpha strictly before the texture edge.
pub const STANDARD_OUTER_CANVAS_PX: f32 = 44.0; // CSS 38px box -> 76% * sqrt(2) = 40.8px
pub const STANDARD_RING_CANVAS_PX: f32 = 38.0; // CSS 30px box -> 86% * sqrt(2) = 36.5px

pub fn standard_halo_textures() -> &'static StandardHaloTextures {
    static CACHE: OnceLock<StandardHaloTextures> = OnceLock::new();
    let outer_ratio = STANDARD_OUTER_CANVAS_PX / 38.0;
    let ring_ratio = STANDARD_RING_CANVAS_PX / 30.0;
    CACHE.get_or_init(|| StandardHaloTextures {
        // hud.css:657-662
        cool_outer: build_radial_texture(
            &[
                (0.00, [235.0, 244.0, 255.0, 0.26]),
                (0.52, [225.0, 238.0, 255.0, 0.10]),
                (0.76, [225.0, 238.0, 255.0, 0.00]),
                (1.00, [225.0, 238.0, 255.0, 0.00]),
            ],
            outer_ratio,
        ),
        // hud.css:670-677 (dim hollow core -> bright feathered halo band at 44% -> fades to 0% at 86%)
        cool_ring: build_radial_texture(
            &[
                (0.00, [232.0, 242.0, 255.0, 0.10]),
                (0.24, [232.0, 242.0, 255.0, 0.14]),
                (0.44, [244.0, 248.0, 255.0, 0.78]),
                (0.66, [235.0, 244.0, 255.0, 0.22]),
                (0.86, [235.0, 244.0, 255.0, 0.00]),
                (1.00, [235.0, 244.0, 255.0, 0.00]),
            ],
            ring_ratio,
        ),
        // hud.css:683-688
        gold_outer: build_radial_texture(
            &[
                (0.00, [253.0, 230.0, 138.0, 0.36]),
                (0.52, [238.0, 186.0, 82.0, 0.14]),
                (0.76, [238.0, 186.0, 82.0, 0.00]),
                (1.00, [238.0, 186.0, 82.0, 0.00]),
            ],
            outer_ratio,
        ),
        // hud.css:692-699
        gold_ring: build_radial_texture(
            &[
                (0.00, [253.0, 230.0, 138.0, 0.12]),
                (0.24, [253.0, 230.0, 138.0, 0.18]),
                (0.44, [255.0, 244.0, 206.0, 0.84]),
                (0.66, [238.0, 186.0, 82.0, 0.28]),
                (0.86, [238.0, 186.0, 82.0, 0.00]),
                (1.00, [238.0, 186.0, 82.0, 0.00]),
            ],
            ring_ratio,
        ),
    })
}

/// Computes exact VoiceX `hud.ts` `paintHaloMeter` scale & opacity curves.
pub fn halo_meter_params(activity: f32, signal_present: bool) -> (f32, f32, f32, f32) {
    let lit = signal_present || activity > 0.0;
    let act = if lit { activity.clamp(0.0, 1.0) } else { 0.0 };
    if !lit {
        (0.28, 0.10, 0.26, 0.0)
    } else {
        (
            0.34 + 0.74 * act.powf(0.86),
            0.20 + 0.80 * act.powf(0.98),
            0.34 + 0.74 * act.powf(0.85),
            0.08 + 0.90 * act.powf(1.08),
        )
    }
}

/// Enhanced-mode hollow soft-halo microphone meter (jewel-like glowing ring + radial bloom
/// + 5-band organic orbital contour + voice-onset expanding ripple).
/// Note: Standard mode renders the exact CSS `radial-gradient` mist textures via `img()` in `view.rs`.
pub fn paint_enhanced_halo_meter(
    center: Point<Pixels>,
    activity: f32,
    signal_present: bool,
    band_energy: [f32; 5],
    ripple_phase: f32,
    max_radius: f32,
    translate: bool,
    t_sec: f32,
    opacity: f32,
    window: &mut Window,
) {
    let pal = palette_for_dictation(translate);
    let lit = signal_present || activity > 0.0;
    let act = if lit { activity.clamp(0.0, 1.0) } else { 0.0 };
    let (ring_scale, ring_op, outer_scale, outer_op) = halo_meter_params(activity, signal_present);

    // 1. Soft radial bloom inside capsule
    let outer_r = 15.0 * outer_scale;
    if outer_op > 0.01 {
        let mut bloom = pal.glow;
        bloom.a = (if translate { 0.40 } else { 0.28 }) * outer_op * opacity;
        let b = Bounds::new(
            point(center.x - px(outer_r * 0.65), center.y - px(outer_r * 0.65)),
            size(px(outer_r * 1.3), px(outer_r * 1.3)),
        );
        window.paint_drop_shadows(
            b,
            Corners::all(px(outer_r * 0.65)),
            &[BoxShadow::new(px(0.0), px(0.0), bloom).blur_radius(px(outer_r * 0.85))],
        );
    }

    // 2. Crisp jewel-like glowing hollow ring
    let base_ring_r = 12.0 * ring_scale;
    let breathe = if !lit {
        0.0
    } else {
        (t_sec * 3.8).sin() * 0.35 + band_energy[2] * 1.4
    };
    let ring_r = (base_ring_r + breathe).max(3.2);

    let ring_bounds = Bounds::new(
        point(center.x - px(ring_r), center.y - px(ring_r)),
        size(px(ring_r * 2.0), px(ring_r * 2.0)),
    );
    let mut ring_glow = pal.core;
    ring_glow.a = 0.48 * ring_op * opacity;
    window.paint_drop_shadows(
        ring_bounds,
        Corners::all(px(ring_r)),
        &[BoxShadow::new(px(0.0), px(0.0), ring_glow).blur_radius(px(6.0))],
    );

    let mut inner_tint = pal.glow;
    inner_tint.a = 0.13 * ring_op * opacity;
    let mut stroke_col = pal.bright;
    stroke_col.a = (if translate { 0.88 } else { 0.82 }) * ring_op * opacity;
    let ring_thickness = 2.0 + 1.2 * act;
    window.paint_quad(quad(
        ring_bounds,
        Corners::all(px(ring_r)),
        inner_tint,
        Edges::all(px(ring_thickness)),
        stroke_col,
        BorderStyle::Solid,
    ));

    // 3. 5-band organic orbital luminous contour & voice-onset expanding ripple
    if lit {
        let pts = 32;
        let mut pb = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
            line_width: 1.35,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            miter_limit: 4.0,
        }));
        for i in 0..=pts {
            let angle = (i as f32 / pts as f32) * TAU;
            let harmonic = (angle * 2.0 + t_sec * 4.5).sin() * band_energy[1] * 1.1
                + (angle * 3.0 - t_sec * 6.0).cos() * band_energy[2] * 0.9
                + (angle * 5.0 + t_sec * 8.0).sin() * band_energy[3] * 0.6;
            let r = (ring_r + harmonic * act).max(2.5);
            let pt = point(
                center.x + px(r * angle.cos()),
                center.y + px(r * angle.sin()),
            );
            if i == 0 {
                pb.move_to(pt);
            } else {
                pb.line_to(pt);
            }
        }
        if let Ok(path) = pb.build() {
            let mut col = pal.bright;
            col.a = (0.35 + 0.55 * act) * opacity;
            window.paint_path(path, col);
        }

        if ripple_phase < 1.0 && max_radius > ring_r + 2. {
            let ease = 1.0 - (1.0 - ripple_phase).powi(3);
            let rip_r = ring_r + 2.0 + ease * (max_radius - ring_r - 2.).min(13.);
            let rip_alpha = (1.0 - ripple_phase).powi(2) * 0.42 * opacity;
            let mut rip_col = pal.core;
            rip_col.a = rip_alpha;
            window.paint_quad(quad(
                Bounds::new(
                    point(center.x - px(rip_r), center.y - px(rip_r)),
                    size(px(rip_r * 2.0), px(rip_r * 2.0)),
                ),
                Corners::all(px(rip_r)),
                Hsla::transparent_black(),
                Edges::all(px(1.2)),
                rip_col,
                BorderStyle::Solid,
            ));
        }
    }
}

/// Bottom acoustic horizon meter (`horizon-meter` in `hud.css`).
///
/// Centered at the capsule's bottom edge, fixed max width (84px Standard / 108px Enhanced)
/// so growing text never distorts its visual scale.
pub fn paint_horizon_meter(
    capsule_bounds: Bounds<Pixels>,
    activity: f32,
    signal_present: bool,
    band_energy: [f32; 5],
    translate: bool,
    style: VisualStyleMode,
    t_sec: f32,
    opacity: f32,
    window: &mut Window,
) {
    let pal = palette_for_dictation(translate);
    let lit = signal_present || activity > 0.0;
    let act = if lit { activity.clamp(0.0, 1.0) } else { 0.0 };
    if !lit {
        return;
    }

    let cap_w = f32::from(capsule_bounds.size.width);
    let max_slot = (cap_w - 28.0).max(24.0);
    let base_w = if style == VisualStyleMode::Enhanced {
        max_slot.min(112.0)
    } else {
        max_slot.min(84.0)
    };

    let scale_x = 0.16 + 0.84 * act.powf(0.9);
    let line_op = (0.18 + 0.82 * act.powf(1.05)) * opacity;
    let glow_op = (0.08 + 0.92 * act.powf(1.1)) * opacity;

    let active_w = (base_w * scale_x).max(12.0);
    let cx = f32::from(capsule_bounds.origin.x) + cap_w * 0.5;
    let bottom_y = f32::from(capsule_bounds.bottom());

    // 1. Soft elliptical bottom glow via Metal Gaussian drop shadow
    let glow_bounds = Bounds::new(
        point(px(cx - active_w * 0.44), px(bottom_y - 4.5)),
        size(px(active_w * 0.88), px(5.0)),
    );
    let mut glow_col = pal.glow;
    glow_col.a = (if translate { 0.52 } else { 0.36 }) * glow_op;
    window.paint_drop_shadows(
        glow_bounds,
        Corners::all(px(2.5)),
        &[BoxShadow::new(px(0.0), px(-1.0), glow_col).blur_radius(px(
            if style == VisualStyleMode::Enhanced {
                11.0
            } else {
                8.0
            },
        ))],
    );

    // 2. Center-bright horizontal horizon line
    paint_center_faded_bar(
        point(px(cx - active_w * 0.5), px(bottom_y - 4.5)),
        size(px(active_w), px(2.0)),
        pal.bright,
        line_op,
        window,
    );

    // 3. Enhanced-only: live 5-band acoustic aurora filament gently rising from the horizon
    if style == VisualStyleMode::Enhanced && act > 0.03 {
        let samples = 28;
        let ribbon_w = (base_w * (0.36 + 0.64 * scale_x)).min(max_slot);
        let x0 = cx - ribbon_w * 0.5;
        let baseline_y = bottom_y - 3.5;

        let mut pb = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
            line_width: 1.6,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            miter_limit: 4.0,
        }));
        for i in 0..=samples {
            let u = i as f32 / samples as f32; // 0..1
            let x = x0 + ribbon_w * u;
            // Smooth Hann envelope so ends taper cleanly to 0 height
            let env = (std::f32::consts::PI * u).sin().max(0.0).powf(1.6);
            // Symmetric mapping of 5 vocal bands across the ribbon + traveling micro-wave
            let band_idx = ((u * 4.0).round() as usize).min(4);
            let sym_band = 0.5 * (band_energy[band_idx] + band_energy[4 - band_idx]);
            let wave = 0.55
                + 0.45 * (u * TAU * 2.5 - t_sec * 9.5).sin() * 0.5
                + 0.35 * (u * TAU * 4.0 + t_sec * 13.0).cos() * 0.5;
            let amp = (1.2 + 7.0 * (0.45 * act + 0.55 * sym_band) * wave) * env;
            let pt = point(px(x), px(baseline_y - amp));
            if i == 0 {
                pb.move_to(pt);
            } else {
                pb.line_to(pt);
            }
        }
        if let Ok(path) = pb.build() {
            let mut col = pal.core;
            col.a = (0.28 + 0.62 * act) * opacity;
            window.paint_path(path, col);
        }
    }
}

/// Post-recording batch ASR refinement cruising light bar (`refine-horizon` in `hud.css`).
pub fn paint_refine_horizon(
    capsule_bounds: Bounds<Pixels>,
    translate: bool,
    style: VisualStyleMode,
    t_sec: f32,
    opacity: f32,
    window: &mut Window,
) {
    let pal = palette_for_dictation(translate);
    let cap_w = f32::from(capsule_bounds.size.width);
    let track_w = (cap_w - 28.0).clamp(32.0, 144.0);
    let x0 = f32::from(capsule_bounds.origin.x) + (cap_w - track_w) * 0.5;
    let bottom_y = f32::from(capsule_bounds.bottom());

    // 1. Subtle faded rail track
    paint_center_faded_bar(
        point(px(x0), px(bottom_y - 4.0)),
        size(px(track_w), px(1.5)),
        pal.subtle,
        (if translate { 0.22 } else { 0.16 }) * opacity,
        window,
    );

    // 2. Oscillating cruise position (1.35s per leg, alternate)
    let period = 1.35f32;
    let phase_2 = (t_sec % (period * 2.0)) / period;
    let (forward, leg_t) = if phase_2 <= 1.0 {
        (true, phase_2)
    } else {
        (false, 2.0 - phase_2)
    };
    let eased = ease_refine_cruise(leg_t);
    // Velocity factor (peaks mid-cruise, compresses near ends in Enhanced mode)
    let speed = (std::f32::consts::PI * leg_t).sin().max(0.0);

    let beam_w = if style == VisualStyleMode::Enhanced {
        track_w * (0.28 + 0.20 * speed)
    } else {
        track_w * 0.42
    };
    let travel = (track_w - beam_w).max(0.0);
    let bx = x0 + travel * eased;

    // Glow beneath beam
    let glow_bounds = Bounds::new(
        point(px(bx + beam_w * 0.1), px(bottom_y - 5.0)),
        size(px(beam_w * 0.8), px(5.0)),
    );
    let mut glow_col = pal.glow;
    glow_col.a = (if translate { 0.56 } else { 0.40 }) * opacity;
    window.paint_drop_shadows(
        glow_bounds,
        Corners::all(px(2.5)),
        &[BoxShadow::new(px(0.0), px(-1.0), glow_col).blur_radius(px(
            if style == VisualStyleMode::Enhanced {
                11.0
            } else {
                8.0
            },
        ))],
    );

    if style == VisualStyleMode::Enhanced {
        // Direction-aware seamless comet beam: a single continuous gradient split at
        // the luminous peak, with the peak organically gliding across the beam as it
        // slows down and reverses at each end (zero seam, zero turnaround jump).
        let signed_vel = if forward { speed } else { -speed };
        let peak_frac = (0.5 + 0.28 * signed_vel).clamp(0.22, 0.78);
        paint_asymmetric_faded_bar(
            point(px(bx), px(bottom_y - 4.6)),
            size(px(beam_w), px(2.2)),
            peak_frac,
            pal.bright,
            0.96 * opacity,
            window,
        );
    } else {
        paint_center_faded_bar(
            point(px(bx), px(bottom_y - 4.5)),
            size(px(beam_w), px(2.0)),
            pal.bright,
            0.92 * opacity,
            window,
        );
    }
}

/// 15-bar scrolling reading waveform (`waveform-bars` in `hud.css`).
pub fn paint_waveform_bars(
    origin: Point<Pixels>,
    history: &[f32; WAVEFORM_BAR_COUNT],
    color: Hsla,
    style: VisualStyleMode,
    opacity: f32,
    window: &mut Window,
) {
    let bar_w = 3.0f32;
    let gap = 3.0f32;
    let total_h = 18.0f32;
    let last_idx = (WAVEFORM_BAR_COUNT - 1).max(1) as f32;

    for (i, &level) in history.iter().enumerate() {
        let age = i as f32 / last_idx;
        let lift = 0.84 + age * 0.24;
        let normalized = (level * lift).clamp(0.0, 1.0);
        let scale = (0.16 + normalized * 0.90).clamp(0.16, 1.0);
        let bar_op = (0.18 + normalized * 0.72 + age * 0.08).clamp(0.18, 1.0) * opacity;

        let h = (total_h * scale).max(2.8);
        let x = f32::from(origin.x) + i as f32 * (bar_w + gap);
        let y = f32::from(origin.y) + (total_h - h) * 0.5;
        let bounds = Bounds::new(point(px(x), px(y)), size(px(bar_w), px(h)));

        if style == VisualStyleMode::Enhanced && normalized > 0.35 {
            let mut glow = color;
            glow.a = (normalized - 0.30) * 0.45 * opacity;
            window.paint_drop_shadows(
                bounds,
                Corners::all(px(1.5)),
                &[BoxShadow::new(px(0.0), px(0.0), glow).blur_radius(px(5.0))],
            );
        }

        let fill = if style == VisualStyleMode::Enhanced {
            let mut top = color;
            top.l = (top.l + 0.12).min(1.0);
            top.a = bar_op;
            let mut bot = color;
            bot.a = bar_op * 0.78;
            linear_gradient(
                180.0,
                linear_color_stop(top, 0.0),
                linear_color_stop(bot, 1.0),
            )
        } else {
            let mut c = color;
            c.a = bar_op;
            c.into()
        };

        window.paint_quad(quad(
            bounds,
            Corners::all(px(1.5)),
            fill,
            Edges::default(),
            Hsla::transparent_black(),
            BorderStyle::Solid,
        ));
    }
}

/// Paints a sleek horizontal bar that smoothly fades from transparent → bright center → transparent.
fn paint_center_faded_bar(
    origin: Point<Pixels>,
    sz: Size<Pixels>,
    color: Hsla,
    alpha: f32,
    window: &mut Window,
) {
    paint_asymmetric_faded_bar(origin, sz, 0.5, color, alpha, window);
}

/// Paints a single seamless horizontal bar fading from transparent at both ends
/// to a bright luminous peak at `peak_frac` (`0.0..1.0`), with pixel-aligned seam join.
fn paint_asymmetric_faded_bar(
    origin: Point<Pixels>,
    sz: Size<Pixels>,
    peak_frac: f32,
    color: Hsla,
    alpha: f32,
    window: &mut Window,
) {
    let total_w = f32::from(sz.width);
    if total_w <= 1.0 || alpha <= 0.005 {
        return;
    }
    let left_w = (total_w * peak_frac.clamp(0.1, 0.9)).round();
    let right_w = (total_w - left_w).max(0.0);

    let mut transparent = color;
    transparent.a = 0.0;
    let mut solid = color;
    solid.a = alpha.clamp(0.0, 1.0);

    let r = px(f32::from(sz.height) * 0.5);

    // Left half: transparent -> bright peak (square right edge for seamless join)
    if left_w > 0.5 {
        window.paint_quad(quad(
            Bounds::new(origin, size(px(left_w), sz.height)),
            Corners {
                top_left: r,
                bottom_left: r,
                top_right: px(0.0),
                bottom_right: px(0.0),
            },
            linear_gradient(
                90.0,
                linear_color_stop(transparent, 0.0),
                linear_color_stop(solid, 1.0),
            ),
            Edges::default(),
            Hsla::transparent_black(),
            BorderStyle::Solid,
        ));
    }

    // Right half: bright peak -> transparent (square left edge for seamless join)
    if right_w > 0.5 {
        window.paint_quad(quad(
            Bounds::new(
                point(origin.x + px(left_w), origin.y),
                size(px(right_w), sz.height),
            ),
            Corners {
                top_left: px(0.0),
                bottom_left: px(0.0),
                top_right: r,
                bottom_right: r,
            },
            linear_gradient(
                90.0,
                linear_color_stop(solid, 0.0),
                linear_color_stop(transparent, 1.0),
            ),
            Edges::default(),
            Hsla::transparent_black(),
            BorderStyle::Solid,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translucent_surface_matches_the_css_fill_over_black_and_white() {
        let dark = 0x1b1c1fff;
        let solid = gpui_kit::Rgba::from(capsule_fill(dark, false, 1.0));
        assert_eq!(solid.a, 1.0);
        let fill = gpui_kit::Rgba::from(capsule_fill(dark, true, 1.0));
        for background in [0.0, 1.0] {
            let under = background * (1.0 - FAR_SHADOW_ALPHA) * (1.0 - NEAR_SHADOW_ALPHA);
            let actual = under * (1.0 - fill.a) + fill.a * fill.r;
            let expected = background * 0.12 + solid.r * 0.88;
            assert!((actual - expected).abs() < 0.001);
        }
    }
}
