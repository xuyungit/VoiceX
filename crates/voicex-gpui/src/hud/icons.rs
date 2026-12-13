//! Crisp GPU vector icons built with `PathBuilder` + `paint_quad` (zero external SVG dependencies).

use std::f32::consts::{PI, TAU};

use gpui_kit::{
    BorderStyle, Bounds, BoxShadow, Corners, Edges, Hsla, LineCap, LineJoin, PathBuilder,
    PathStyle, Pixels, Point, StrokeOptions, Window, point, px, quad, size,
};

fn p(origin: Point<Pixels>, scale: f32, x: f32, y: f32) -> Point<Pixels> {
    point(origin.x + px(x * scale), origin.y + px(y * scale))
}

fn stroke_round(width: f32) -> PathStyle {
    PathStyle::Stroke(StrokeOptions {
        line_width: width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        miter_limit: 4.0,
    })
}

/// Microphone icon (used for opening silence notice).
pub fn paint_mic_icon(center: Point<Pixels>, icon_size: f32, color: Hsla, window: &mut Window) {
    let s = icon_size / 24.0;
    let origin = point(
        center.x - px(icon_size * 0.5),
        center.y - px(icon_size * 0.5),
    );

    // Capsule head (outline rounded rect)
    let cap_bounds = Bounds::new(p(origin, s, 9.0, 2.5), size(px(6.0 * s), px(11.0 * s)));
    window.paint_quad(quad(
        cap_bounds,
        Corners::all(px(3.0 * s)),
        Hsla::transparent_black(),
        Edges::all(px(1.9 * s)),
        color,
        BorderStyle::Solid,
    ));

    // Cradle arc + stem + base
    let mut pb = PathBuilder::default().with_style(stroke_round(1.9 * s));
    let arc_cx = 12.0;
    let arc_cy = 10.5;
    let arc_r = 6.0;
    let steps = 16;
    for i in 0..=steps {
        let a = PI * (i as f32 / steps as f32); // 0..PI (bottom half, +y is down)
        let x = arc_cx + arc_r * a.cos();
        let y = arc_cy + arc_r * a.sin();
        let pt = p(origin, s, x, y);
        if i == 0 {
            pb.move_to(pt);
        } else {
            pb.line_to(pt);
        }
    }
    pb.move_to(p(origin, s, 12.0, 16.5));
    pb.line_to(p(origin, s, 12.0, 21.0));
    pb.move_to(p(origin, s, 8.8, 21.0));
    pb.line_to(p(origin, s, 15.2, 21.0));

    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

/// Text-to-speech icon: compact page lines + speaker + dual sound waves.
pub fn paint_speaking_icon(
    center: Point<Pixels>,
    icon_size: f32,
    color: Hsla,
    window: &mut Window,
) {
    let s = icon_size / 24.0;
    let origin = point(
        center.x - px(icon_size * 0.5),
        center.y - px(icon_size * 0.5),
    );

    // Document outline (left portion)
    let mut pb = PathBuilder::default().with_style(stroke_round(1.8 * s));
    pb.move_to(p(origin, s, 12.0, 3.5));
    pb.line_to(p(origin, s, 4.5, 3.5));
    pb.line_to(p(origin, s, 4.5, 20.5));
    pb.line_to(p(origin, s, 14.5, 20.5));
    pb.line_to(p(origin, s, 14.5, 18.0));
    // Two text lines inside page
    pb.move_to(p(origin, s, 7.2, 14.2));
    pb.line_to(p(origin, s, 11.2, 14.2));
    pb.move_to(p(origin, s, 7.2, 17.2));
    pb.line_to(p(origin, s, 12.0, 17.2));
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }

    // Speaker cone (filled)
    let mut cone = PathBuilder::fill();
    cone.move_to(p(origin, s, 8.2, 8.2));
    cone.line_to(p(origin, s, 11.0, 8.2));
    cone.line_to(p(origin, s, 15.0, 4.8));
    cone.line_to(p(origin, s, 15.0, 14.8));
    cone.line_to(p(origin, s, 11.0, 11.4));
    cone.line_to(p(origin, s, 8.2, 11.4));
    cone.close();
    if let Ok(path) = cone.build() {
        window.paint_path(path, color);
    }

    // Two acoustic arcs radiating to the right
    let mut waves = PathBuilder::default().with_style(stroke_round(1.7 * s));
    for (r, half_angle) in [(3.2f32, 0.78f32), (6.0f32, 0.88f32)] {
        let steps = 10;
        for i in 0..=steps {
            let a = -half_angle + (2.0 * half_angle) * (i as f32 / steps as f32);
            let pt = p(origin, s, 15.2 + r * a.cos(), 9.8 + r * a.sin());
            if i == 0 {
                waves.move_to(pt);
            } else {
                waves.line_to(pt);
            }
        }
    }
    if let Ok(path) = waves.build() {
        window.paint_path(path, color);
    }
}

/// Magic wand + three 4-point sparkles (compact read LLM stage).
pub fn paint_wand_icon(center: Point<Pixels>, icon_size: f32, color: Hsla, window: &mut Window) {
    let s = icon_size / 24.0;
    let origin = point(
        center.x - px(icon_size * 0.5),
        center.y - px(icon_size * 0.5),
    );

    // Diagonal wand shaft
    let mut shaft = PathBuilder::default().with_style(stroke_round(2.4 * s));
    shaft.move_to(p(origin, s, 4.2, 19.8));
    shaft.line_to(p(origin, s, 16.2, 7.8));
    if let Ok(path) = shaft.build() {
        window.paint_path(path, color);
    }

    // Bright wand tip cap
    let mut tip = PathBuilder::default().with_style(stroke_round(2.4 * s));
    tip.move_to(p(origin, s, 13.8, 10.2));
    tip.line_to(p(origin, s, 16.5, 7.5));
    if let Ok(path) = tip.build() {
        let mut bright = color;
        bright.l = (bright.l + 0.16).min(1.0);
        window.paint_path(path, bright);
    }

    // Three 4-point sparkles
    for (cx, cy, r) in [
        (7.5f32, 5.2f32, 2.7f32),
        (19.0, 4.5, 2.4),
        (19.2, 15.8, 2.5),
    ] {
        let mut star = PathBuilder::fill();
        let inner = r * 0.30;
        for i in 0..8 {
            let a = (i as f32) * (PI * 0.25);
            let rad = if i % 2 == 0 { r } else { inner };
            let pt = p(origin, s, cx + rad * a.cos(), cy + rad * a.sin());
            if i == 0 {
                star.move_to(pt);
            } else {
                star.line_to(pt);
            }
        }
        star.close();
        if let Ok(path) = star.build() {
            window.paint_path(path, color);
        }
    }
}

/// Circular alert icon (error state).
pub fn paint_alert_icon(center: Point<Pixels>, icon_size: f32, color: Hsla, window: &mut Window) {
    let s = icon_size / 24.0;
    let origin = point(
        center.x - px(icon_size * 0.5),
        center.y - px(icon_size * 0.5),
    );

    // Outer ring
    let ring_bounds = Bounds::new(p(origin, s, 2.5, 2.5), size(px(19.0 * s), px(19.0 * s)));
    window.paint_quad(quad(
        ring_bounds,
        Corners::all(px(9.5 * s)),
        Hsla::transparent_black(),
        Edges::all(px(2.0 * s)),
        color,
        BorderStyle::Solid,
    ));

    // Exclamation bar
    let mut bar = PathBuilder::default().with_style(stroke_round(2.1 * s));
    bar.move_to(p(origin, s, 12.0, 7.2));
    bar.line_to(p(origin, s, 12.0, 13.4));
    if let Ok(path) = bar.build() {
        window.paint_path(path, color);
    }

    // Bottom dot
    let dot_r = 1.25 * s;
    let dot_bounds = Bounds::new(
        p(origin, s, 12.0 - 1.25, 16.8 - 1.25),
        size(px(dot_r * 2.0), px(dot_r * 2.0)),
    );
    window.paint_quad(quad(
        dot_bounds,
        Corners::all(px(dot_r)),
        color,
        Edges::default(),
        Hsla::transparent_black(),
        BorderStyle::Solid,
    ));
}

/// Dual-pole luminous rotating wait ring (`icon-wait` in `hud.css`).
///
/// Reproduces the two-pole conic-gradient ring (2.1s/turn) in Standard mode,
/// and elevates it with soft Metal bloom and tapered luminous comet heads in Enhanced mode.
pub fn paint_wait_spinner(
    center: Point<Pixels>,
    radius: f32,
    t_sec: f32,
    base_color: Hsla,
    bright_color: Hsla,
    enhanced: bool,
    opacity: f32,
    window: &mut Window,
) {
    let phase = (t_sec / 2.1) * TAU;

    // Subtle ambient halo behind the ring in Enhanced mode
    if enhanced {
        let halo_r = radius * 1.1;
        let halo_bounds = Bounds::new(
            point(center.x - px(halo_r), center.y - px(halo_r)),
            size(px(halo_r * 2.0), px(halo_r * 2.0)),
        );
        let mut glow = base_color;
        glow.a = 0.24 * opacity;
        window.paint_drop_shadows(
            halo_bounds,
            Corners::all(px(halo_r)),
            &[BoxShadow::new(px(0.0), px(0.0), glow).blur_radius(px(6.0))],
        );
    }

    // Faint continuous ring track
    let track_bounds = Bounds::new(
        point(center.x - px(radius), center.y - px(radius)),
        size(px(radius * 2.0), px(radius * 2.0)),
    );
    let mut track_col = base_color;
    track_col.a *= 0.24 * opacity;
    window.paint_quad(quad(
        track_bounds,
        Corners::all(px(radius)),
        Hsla::transparent_black(),
        Edges::all(px(if enhanced { 1.8 } else { 1.6 })),
        track_col,
        BorderStyle::Solid,
    ));

    // Two opposing luminous comet arcs (180 degrees apart)
    let segments = if enhanced { 22 } else { 16 };
    let arc_span = 2.05f32; // ~118 degrees each pole
    for pole in 0..2 {
        let pole_offset = phase + pole as f32 * PI;
        for i in 0..segments {
            let f0 = i as f32 / segments as f32;
            let f1 = (i + 1) as f32 / segments as f32;
            let f_mid = 0.5 * (f0 + f1);
            // Smooth bell peaking near 70deg of each 180deg lobe (head-heavy comet in Enhanced)
            let intensity = if enhanced {
                f_mid.powf(1.85)
            } else {
                (PI * f_mid).sin().max(0.0).powf(1.3)
            };

            let a0 = pole_offset + f0 * arc_span;
            let a1 = pole_offset + f1 * arc_span;

            let col = Hsla {
                h: bright_color.h,
                s: base_color.s + (bright_color.s - base_color.s) * intensity,
                l: base_color.l + (bright_color.l - base_color.l) * intensity,
                a: (0.08 + 0.88 * intensity) * opacity,
            };

            let width = if enhanced {
                1.2 + 1.15 * intensity
            } else {
                1.85
            };

            let mut seg = PathBuilder::default().with_style(stroke_round(width));
            seg.move_to(point(
                center.x + px(radius * a0.cos()),
                center.y + px(radius * a0.sin()),
            ));
            seg.line_to(point(
                center.x + px(radius * a1.cos()),
                center.y + px(radius * a1.sin()),
            ));
            if let Ok(path) = seg.build() {
                window.paint_path(path, col);
            }
        }

        // Crisp specular spark at comet head in Enhanced mode
        if enhanced {
            let head_a = pole_offset + arc_span;
            let hx = center.x + px(radius * head_a.cos());
            let hy = center.y + px(radius * head_a.sin());
            let dot_r = 1.6f32;
            let mut spark = bright_color;
            spark.l = 0.98;
            spark.a = 0.95 * opacity;
            window.paint_quad(quad(
                Bounds::new(
                    point(hx - px(dot_r), hy - px(dot_r)),
                    size(px(dot_r * 2.0), px(dot_r * 2.0)),
                ),
                Corners::all(px(dot_r)),
                spark,
                Edges::default(),
                Hsla::transparent_black(),
                BorderStyle::Solid,
            ));
        }
    }
}
