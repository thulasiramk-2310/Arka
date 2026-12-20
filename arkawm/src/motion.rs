//! Motion: one damped spring, stepped with the real time between frames. Shared by the compositor
//! (`src/`) and the desktop shell (`desk/`, which includes this file by path), so both move the same
//! way. The maths and the presets are the same as `desktop/nizho-motion/Motion.js` in the KDE build.
//!
//! The step is exact (a closed form, not Euler), so a stiff spring stays stable on a long frame and a
//! change of target keeps position AND speed: a thing that is redirected mid-flight does not lurch.
//!
//! Presets are stiffness `k` and damping `c` at mass 1 (WWDC 2023: k = (2 pi / d)^2, c = 4 pi (1 - bounce) / d):
//!   Quick     0.20 s, no bounce   small moves, minimise, close                    (settles in about 240 ms)
//!   Standard  0.30 s, no bounce   windows opening, panels, menus, edge reveals    (about 360 ms)
//!   Gentle    0.42 s, no bounce   large surfaces, the ring                        (about 500 ms)
//!   Release   0.40 s, bounce 0.12 only after a flick that had momentum            (about 330 ms)
//! "Settles" means: stays within 0.5 of a move of 100.
//!
//! Reduced motion: nothing moves; the change is a 150 ms cross-fade at the final place.

#![allow(dead_code)]

use std::time::{Duration, Instant};

/// A spring's stiffness and damping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Preset {
    pub k: f64,
    pub c: f64,
}

pub const QUICK: Preset = Preset { k: 987.0, c: 62.8 };
pub const STANDARD: Preset = Preset { k: 439.0, c: 41.9 };
pub const GENTLE: Preset = Preset { k: 224.0, c: 29.9 };
pub const RELEASE: Preset = Preset { k: 247.0, c: 27.6 };
/// Not a movement preset: a lively, damped wiggle for "no", about 8 Hz, gone in 300 ms. Start it with
/// `Spring::kick`.
pub const SHAKE: Preset = Preset { k: 2500.0, c: 25.0 };

/// Reduced motion: a cross-fade of this length, at the final place.
pub const REDUCED_MS: f64 = 150.0;

/// A stalled frame must not throw the spring.
const MAX_STEP: f64 = 0.1;

/// Whether the user asked for less motion: `NIZHO_REDUCED_MOTION=1` or `ARKAWM_MOTION=off` (or `reduced`).
/// The desktop shell also honours its own `look.motion = off` and the toolkit's animations switch.
pub fn reduced_motion() -> bool {
    reduced_from(std::env::var("NIZHO_REDUCED_MOTION").ok().as_deref(), std::env::var("ARKAWM_MOTION").ok().as_deref())
}

pub fn reduced_from(reduced: Option<&str>, motion: Option<&str>) -> bool {
    let on = |v: &str| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on");
    let off = |v: &str| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off" | "reduced");
    reduced.is_some_and(on) || motion.is_some_and(off)
}

/// A spring's state: where it is and how fast it is going.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Spring {
    pub x: f64,
    pub v: f64,
}

impl Spring {
    pub fn at(x: f64) -> Self {
        Spring { x, v: 0.0 }
    }

    /// Move `dt` seconds towards `target`. Exact for any `dt` up to 0.1 s (longer is cut to that).
    pub fn step(&mut self, target: f64, preset: Preset, dt: f64) {
        if !(dt > 0.0) {
            return;
        }
        let dt = dt.min(MAX_STEP);
        let (k, c) = (preset.k, preset.c);
        let w = k.sqrt();
        let z = c / (2.0 * w);
        let d0 = self.x - target;
        let v0 = self.v;
        let (d, v);
        if (z - 1.0).abs() < 0.002 {
            // critically damped (Quick, Standard, Gentle)
            let e = (-w * dt).exp();
            let b = v0 + w * d0;
            d = (d0 + b * dt) * e;
            v = (b - w * (d0 + b * dt)) * e;
        } else if z < 1.0 {
            // under-damped (Release, Shake)
            let wd = w * (1.0 - z * z).sqrt();
            let zw = z * w;
            let e = (-zw * dt).exp();
            let (cs, sn) = ((wd * dt).cos(), (wd * dt).sin());
            let cc = (v0 + zw * d0) / wd;
            let u = d0 * cs + cc * sn;
            d = e * u;
            v = e * (-zw * u + wd * (cc * cs - d0 * sn));
        } else {
            // over-damped
            let q = w * (z * z - 1.0).sqrt();
            let (r1, r2) = (-z * w + q, -z * w - q);
            let a = (v0 - r2 * d0) / (r1 - r2);
            let b = d0 - a;
            let (e1, e2) = ((r1 * dt).exp(), (r2 * dt).exp());
            d = a * e1 + b * e2;
            v = a * r1 * e1 + b * r2 * e2;
        }
        self.x = target + d;
        self.v = v;
    }

    /// Close enough to stop: within `eps` of the target (in the value's own units) and not moving faster
    /// than `eps` per time constant.
    pub fn at_rest(&self, target: f64, preset: Preset, eps: f64) -> bool {
        (self.x - target).abs() < eps && self.v.abs() < eps * preset.k.sqrt()
    }

    /// Give it a push (for the shake preset).
    pub fn kick(&mut self, speed: f64) {
        self.v += speed;
    }
}

/// A value that moves to a target with a spring. Changing the target keeps position and speed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anim {
    pub spring: Spring,
    pub target: f64,
    pub preset: Preset,
    /// The value's own unit that counts as arrived, for example 0.001 for a share, 0.2 for pixels.
    pub eps: f64,
    pub reduced: bool,
}

impl Anim {
    pub fn new(x: f64, preset: Preset, eps: f64) -> Self {
        Anim { spring: Spring::at(x), target: x, preset, eps, reduced: false }
    }

    pub fn value(&self) -> f64 {
        self.spring.x
    }

    pub fn velocity(&self) -> f64 {
        self.spring.v
    }

    pub fn moving(&self) -> bool {
        self.spring.x != self.target || self.spring.v != 0.0
    }

    /// Head for a new target with this preset. Position and speed carry on; nothing jumps.
    /// Reduced motion: it simply is there (the caller fades; see `Fade`).
    pub fn go(&mut self, target: f64, preset: Preset) {
        self.target = target;
        self.preset = preset;
        if self.reduced {
            self.spring = Spring::at(target);
        }
    }

    /// Put it somewhere at once, with no speed.
    pub fn jump(&mut self, x: f64) {
        self.spring = Spring::at(x);
        self.target = x;
    }

    /// Shift the value without touching the speed or the target: used when the thing's origin moves
    /// (a window given a new place) and what is on screen must stay where it was.
    pub fn shift(&mut self, by: f64) {
        self.spring.x += by;
    }

    /// Advance by `dt` seconds. True while it is still moving (draw another frame).
    pub fn advance(&mut self, dt: f64) -> bool {
        if !self.moving() {
            return false;
        }
        self.spring.step(self.target, self.preset, dt);
        if self.spring.at_rest(self.target, self.preset, self.eps) {
            self.spring = Spring::at(self.target);
            return false;
        }
        true
    }
}

/// Reduced motion's replacement for a move: a straight 150 ms cross-fade 0 to 1 at the final place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fade {
    elapsed: f64,
}

impl Fade {
    pub fn start() -> Self {
        Fade { elapsed: 0.0 }
    }

    pub fn advance(&mut self, dt: f64) -> bool {
        self.elapsed += dt.max(0.0);
        self.elapsed * 1000.0 < REDUCED_MS
    }

    pub fn value(&self) -> f64 {
        (self.elapsed * 1000.0 / REDUCED_MS).clamp(0.0, 1.0)
    }
}

/// Turns the time of each frame into the seconds since the one before. Prefer the screen's own
/// presentation timestamp (`stamp`, from the vblank event); when there is none, or it did not change
/// since the last frame, the monotonic clock fills in.
#[derive(Debug)]
pub struct FrameClock {
    last_stamp: Option<Duration>,
    last_instant: Option<Instant>,
}

impl Default for FrameClock {
    fn default() -> Self {
        FrameClock { last_stamp: None, last_instant: None }
    }
}

impl FrameClock {
    pub fn tick(&mut self, stamp: Option<Duration>, now: Instant) -> f64 {
        let by_clock = self.last_instant.map(|before| now.saturating_duration_since(before).as_secs_f64());
        let by_stamp = match (stamp, self.last_stamp) {
            (Some(s), Some(before)) if s > before => Some((s - before).as_secs_f64()),
            _ => None,
        };
        self.last_instant = Some(now);
        if stamp.is_some() {
            self.last_stamp = stamp;
        }
        // the first frame has nothing before it: no time passed
        by_stamp.or(by_clock).unwrap_or(0.0).min(MAX_STEP)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seconds until the spring, moving 0 to 100, stays within 0.5 of the target; steps of `dt`.
    fn settle_ms(preset: Preset, dt: f64) -> f64 {
        let mut s = Spring::at(0.0);
        let mut last_out = 0.0;
        let mut t = 0.0;
        while t < 3.0 {
            s.step(100.0, preset, dt);
            t += dt;
            if (s.x - 100.0).abs() >= 0.5 {
                last_out = t;
            }
        }
        last_out * 1000.0
    }

    fn near(got: f64, want: f64, tol: f64) {
        assert!((got - want).abs() <= want * tol, "got {got:.1} ms, wanted {want} ms within {:.0} %", tol * 100.0);
    }

    #[test]
    fn presets_settle_when_the_notes_say() {
        near(settle_ms(QUICK, 1.0 / 1000.0), 240.0, 0.10);
        near(settle_ms(STANDARD, 1.0 / 1000.0), 360.0, 0.10);
        near(settle_ms(GENTLE, 1.0 / 1000.0), 500.0, 0.10);
        near(settle_ms(RELEASE, 1.0 / 1000.0), 330.0, 0.10);
    }

    #[test]
    fn the_three_no_bounce_presets_never_overshoot() {
        for preset in [QUICK, STANDARD, GENTLE] {
            let mut s = Spring::at(0.0);
            for _ in 0..3000 {
                s.step(100.0, preset, 1.0 / 1000.0);
                assert!(s.x <= 100.0 + 1e-9, "overshot: {}", s.x);
            }
        }
    }

    #[test]
    fn release_overshoots_a_little_and_comes_back() {
        let mut s = Spring::at(0.0);
        let mut peak: f64 = 0.0;
        for _ in 0..3000 {
            s.step(100.0, RELEASE, 1.0 / 1000.0);
            peak = peak.max(s.x);
        }
        assert!(peak > 100.0 && peak < 106.0, "peak {peak}");
        assert!((s.x - 100.0).abs() < 0.01);
    }

    #[test]
    fn the_result_does_not_depend_on_the_frame_length() {
        for preset in [QUICK, STANDARD, GENTLE, RELEASE] {
            let run = |dt: f64| {
                let mut s = Spring { x: 0.0, v: 300.0 };
                for _ in 0..(0.24 / dt).round() as usize {
                    s.step(100.0, preset, dt);
                }
                s
            };
            let fine = run(0.24 / 240.0);
            for steps in [60.0, 30.0, 8.0, 3.0] {
                let coarse = run(0.24 / steps);
                assert!((fine.x - coarse.x).abs() < 1e-6, "x differs at {steps} steps: {} vs {}", fine.x, coarse.x);
                assert!((fine.v - coarse.v).abs() < 1e-4, "v differs at {steps} steps");
            }
        }
    }

    #[test]
    fn a_new_target_keeps_position_and_speed() {
        let mut a = Anim::new(0.0, STANDARD, 0.01);
        a.go(100.0, STANDARD);
        for _ in 0..10 {
            a.advance(1.0 / 120.0);
        }
        let (x, v) = (a.value(), a.velocity());
        assert!(x > 1.0 && v > 1.0);
        a.go(0.0, QUICK);
        assert_eq!((a.value(), a.velocity()), (x, v), "retargeting must not move or stop it");
        // one frame later the position follows the old speed, then bends back
        a.advance(1.0 / 240.0);
        assert!(a.value() > x - 1.0 && a.value() < x + 2.0);
        for _ in 0..240 {
            a.advance(1.0 / 120.0);
        }
        assert_eq!(a.value(), 0.0);
        assert!(!a.moving());
    }

    #[test]
    fn a_long_frame_is_cut_not_trusted() {
        let mut s = Spring::at(0.0);
        s.step(100.0, QUICK, 5.0);
        let mut t = Spring::at(0.0);
        t.step(100.0, QUICK, 0.1);
        assert_eq!(s, t);
        s.step(100.0, QUICK, -1.0);
        s.step(100.0, QUICK, f64::NAN);
        assert_eq!(s, t);
    }

    #[test]
    fn reduced_motion_jumps_and_fades() {
        let mut a = Anim::new(0.0, STANDARD, 0.01);
        a.reduced = true;
        a.go(100.0, STANDARD);
        assert_eq!(a.value(), 100.0);
        assert!(!a.advance(0.016));
        let mut f = Fade::start();
        assert_eq!(f.value(), 0.0);
        assert!(f.advance(0.1));
        assert!((f.value() - 100.0 / 150.0).abs() < 1e-9);
        assert!(!f.advance(0.06));
        assert_eq!(f.value(), 1.0);
    }

    #[test]
    fn the_setting_is_read_from_the_environment_values() {
        assert!(!reduced_from(None, None));
        assert!(reduced_from(Some("1"), None));
        assert!(reduced_from(None, Some("off")));
        assert!(reduced_from(None, Some("Reduced")));
        assert!(!reduced_from(Some("0"), Some("on")));
        assert!(!reduced_from(None, Some("")));
    }

    #[test]
    fn the_clock_prefers_the_screens_timestamp_and_falls_back() {
        let mut clock = FrameClock::default();
        let t0 = Instant::now();
        assert_eq!(clock.tick(Some(Duration::from_secs(10)), t0), 0.0);
        let dt = clock.tick(Some(Duration::from_millis(10_008)), t0 + Duration::from_millis(30));
        assert!((dt - 0.008).abs() < 1e-9, "uses the stamp, not the 30 ms the loop took");
        // the same stamp again (nothing was shown): the monotonic clock fills in
        let dt = clock.tick(Some(Duration::from_millis(10_008)), t0 + Duration::from_millis(46));
        assert!((dt - 0.016).abs() < 1e-9);
        // no stamp at all (nested window)
        let dt = clock.tick(None, t0 + Duration::from_millis(62));
        assert!((dt - 0.016).abs() < 1e-9);
        // a stall is cut
        assert_eq!(clock.tick(None, t0 + Duration::from_secs(9)), MAX_STEP);
    }
}
