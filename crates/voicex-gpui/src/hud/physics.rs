//! Spring Physics (Enhanced mode) & CSS Cubic-Bezier (Standard mode).

/// Continuous-velocity damped spring for fluid Dynamic-Island-like capsule morphing.
#[derive(Debug, Clone, Copy)]
pub struct Spring1D {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping: f32,
}

impl Spring1D {
    pub fn new(initial: f32, stiffness: f32, damping: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            stiffness,
            damping,
        }
    }

    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() < 0.15 && self.velocity.abs() < 0.5
    }

    /// Sub-stepped semi-implicit Euler integration (stable at 60Hz–240Hz).
    pub fn step(&mut self, dt: f32) -> f32 {
        let dt = dt.max(0.0);
        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            return self.value;
        }
        if dt > 2.0 {
            self.snap(self.target);
            return self.value;
        }
        let substeps = (dt * 240.).ceil().max(1.) as u32;
        let sub_dt = dt / substeps as f32;
        for _ in 0..substeps {
            let force = -self.stiffness * (self.value - self.target) - self.damping * self.velocity;
            self.velocity += force * sub_dt;
            self.value += self.velocity * sub_dt;
        }
        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
        }
        self.value
    }
}

/// Evaluates CSS `cubic-bezier(0.2, 0.8, 0.2, 1.0)` (VoiceX Standard HUD transition).
pub fn ease_voicex_standard(t: f32) -> f32 {
    cubic_bezier(t, 0.2, 0.8, 0.2, 1.0)
}

/// Evaluates CSS `cubic-bezier(0.37, 0.0, 0.63, 1.0)` (VoiceX shimmer & sine ease-in-out).
pub fn ease_in_out_sine(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    0.5 * (1.0 - (std::f32::consts::PI * t).cos())
}

/// Evaluates CSS `cubic-bezier(0.45, 0.05, 0.55, 0.95)` (VoiceX refine beam cruise).
pub fn ease_refine_cruise(t: f32) -> f32 {
    cubic_bezier(t, 0.45, 0.05, 0.55, 0.95)
}

pub fn cubic_bezier(x: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    // Newton-Raphson solve for parameter u given x(u) = x
    let mut u = x;
    for _ in 0..6 {
        let cx = bezier_sample(u, x1, x2) - x;
        let dx = bezier_deriv(u, x1, x2);
        if dx.abs() < 1e-6 {
            break;
        }
        u = (u - cx / dx).clamp(0.0, 1.0);
    }
    bezier_sample(u, y1, y2)
}

fn bezier_sample(u: f32, p1: f32, p2: f32) -> f32 {
    let inv = 1.0 - u;
    3.0 * inv * inv * u * p1 + 3.0 * inv * u * u * p2 + u * u * u
}

fn bezier_deriv(u: f32, p1: f32, p2: f32) -> f32 {
    let inv = 1.0 - u;
    3.0 * inv * inv * p1 + 6.0 * inv * u * (p2 - p1) + 3.0 * u * u * (1.0 - p2)
}

/// Standard mode timed transition replicating CSS `transition: width 220ms cubic-bezier(0.2, 0.8, 0.2, 1)`.
#[derive(Debug, Clone, Copy)]
pub struct TimedEase1D {
    pub value: f32,
    start: f32,
    pub target: f32,
    elapsed: f32,
    duration: f32,
}

impl TimedEase1D {
    pub fn new(initial: f32, duration: f32) -> Self {
        Self {
            value: initial,
            start: initial,
            target: initial,
            elapsed: duration,
            duration,
        }
    }

    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.start = value;
        self.target = value;
        self.elapsed = self.duration;
    }

    pub fn set_target(&mut self, target: f32) {
        if (target - self.target).abs() > 0.5 {
            self.start = self.value;
            self.target = target;
            self.elapsed = 0.0;
        }
    }

    pub fn is_settled(&self) -> bool {
        self.elapsed >= self.duration
    }

    pub fn step(&mut self, dt: f32) -> f32 {
        if self.elapsed >= self.duration {
            self.value = self.target;
            return self.value;
        }
        self.elapsed = (self.elapsed + dt.max(0.0)).min(self.duration);
        let p = ease_voicex_standard(self.elapsed / self.duration);
        self.value = self.start + (self.target - self.start) * p;
        self.value
    }
}
