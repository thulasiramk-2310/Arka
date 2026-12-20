//! How one window moves: it opens from 0.94 and fades in (Standard), slides to a new place (Standard, and
//! keeps its speed when sent somewhere else mid-move), and shrinks and fades when put away (Quick).
//! Only what is drawn moves; the window's real place, and where clicks land, change at once.
//! Reduced motion: no scale and no slide; opening and coming back are a 150 ms cross-fade.

use crate::motion::{Anim, Fade, QUICK, STANDARD};

/// A window opens from this size.
pub const OPEN_SCALE: f64 = 0.94;

#[derive(Debug, Clone)]
pub struct WindowMotion {
    /// 0 just opened, 1 settled. Drives the fade and the scale.
    pub appear: Anim,
    /// Reduced motion's cross-fade, while it runs.
    pub fade: Option<Fade>,
    /// Where it is drawn compared with where it really is, in logical pixels.
    pub dx: Anim,
    pub dy: Anim,
    pub reduced: bool,
}

impl WindowMotion {
    fn blank(reduced: bool, appear_at: f64) -> Self {
        let mut appear = Anim::new(appear_at, STANDARD, 0.001);
        let (mut dx, mut dy) = (Anim::new(0.0, STANDARD, 0.2), Anim::new(0.0, STANDARD, 0.2));
        appear.reduced = reduced;
        dx.reduced = reduced;
        dy.reduced = reduced;
        WindowMotion { appear, fade: None, dx, dy, reduced }
    }

    /// A window that has just opened, waiting for its first picture; `appear_again` starts it.
    pub fn opening(reduced: bool) -> Self {
        Self::blank(reduced, 0.0)
    }

    /// Come in (a new window, or one brought back from being put away).
    pub fn appear_again(&mut self) {
        if self.reduced {
            self.appear.jump(1.0);
            self.fade = Some(Fade::start());
        } else {
            self.appear.jump(0.0);
            self.appear.go(1.0, STANDARD);
        }
    }

    /// The window was given a new place, `from` px away (old minus new, logical): keep drawing it where
    /// it was and let it travel. A move already under way keeps its speed.
    pub fn slide_from(&mut self, from: (i32, i32)) {
        if self.reduced || from == (0, 0) {
            return;
        }
        for (anim, by) in [(&mut self.dx, from.0), (&mut self.dy, from.1)] {
            anim.shift(by as f64);
            anim.go(0.0, STANDARD);
        }
    }

    /// Advance by `dt` seconds. True while anything still moves.
    pub fn advance(&mut self, dt: f64) -> bool {
        let mut busy = self.appear.advance(dt);
        busy |= self.dx.advance(dt);
        busy |= self.dy.advance(dt);
        if let Some(fade) = self.fade.as_mut() {
            if fade.advance(dt) {
                busy = true;
            } else {
                self.fade = None;
            }
        }
        busy
    }

    pub fn alpha(&self) -> f32 {
        match (self.fade, self.reduced) {
            (Some(fade), _) => fade.value() as f32,
            _ => (self.appear.value() * 1.6).clamp(0.0, 1.0) as f32,
        }
    }

    /// 0.94 to 1.
    pub fn scale(&self) -> f64 {
        if self.reduced {
            1.0
        } else {
            OPEN_SCALE + (1.0 - OPEN_SCALE) * self.appear.value().clamp(0.0, 1.0)
        }
    }

    pub fn offset(&self) -> (i32, i32) {
        (self.dx.value().round() as i32, self.dy.value().round() as i32)
    }

    pub fn is_still(&self) -> bool {
        !self.appear.moving() && !self.dx.moving() && !self.dy.moving() && self.fade.is_none()
    }
}

/// A window that was just put away, drawn for a moment longer as it shrinks and fades (Quick).
pub struct Ghost {
    pub window: smithay::desktop::Window,
    /// Where it was drawn when it left, logical.
    pub loc: smithay::utils::Point<i32, smithay::utils::Logical>,
    pub bar: Option<(smithay::utils::Rectangle<i32, smithay::utils::Logical>, smithay::backend::renderer::element::memory::MemoryRenderBuffer)>,
    /// 1 on the way out, 0 gone.
    pub left: Anim,
    pub fade: Option<Fade>,
}

impl Ghost {
    pub fn new(
        window: smithay::desktop::Window,
        loc: smithay::utils::Point<i32, smithay::utils::Logical>,
        bar: Option<(smithay::utils::Rectangle<i32, smithay::utils::Logical>, smithay::backend::renderer::element::memory::MemoryRenderBuffer)>,
        reduced: bool,
    ) -> Self {
        let mut left = Anim::new(1.0, QUICK, 0.001);
        left.reduced = reduced;
        left.go(0.0, QUICK);
        Ghost { window, loc, bar, left, fade: reduced.then(Fade::start) }
    }

    pub fn advance(&mut self, dt: f64) -> bool {
        match self.fade.as_mut() {
            Some(fade) => fade.advance(dt),
            None => self.left.advance(dt),
        }
    }

    pub fn alpha(&self) -> f32 {
        match self.fade {
            Some(fade) => 1.0 - fade.value() as f32,
            None => self.left.value().clamp(0.0, 1.0) as f32,
        }
    }

    pub fn scale(&self) -> f64 {
        if self.fade.is_some() {
            1.0
        } else {
            OPEN_SCALE + (1.0 - OPEN_SCALE) * self.left.value().clamp(0.0, 1.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(m: &mut WindowMotion, ms: u32) {
        for _ in 0..ms {
            m.advance(0.001);
        }
    }

    #[test]
    fn a_new_window_grows_from_094_and_fades_in() {
        let mut m = WindowMotion::opening(false);
        m.appear_again();
        assert_eq!((m.scale() * 100.0).round(), 94.0);
        assert_eq!(m.alpha(), 0.0);
        run(&mut m, 700);
        assert_eq!(m.scale(), 1.0);
        assert_eq!(m.alpha(), 1.0);
        assert!(m.is_still());
    }

    #[test]
    fn a_window_sent_somewhere_new_slides_and_keeps_its_speed_when_redirected() {
        let mut m = WindowMotion::opening(false);
        m.appear_again();
        run(&mut m, 500);
        m.slide_from((300, 0));
        assert_eq!(m.offset(), (300, 0));
        run(&mut m, 100);
        let (x, v) = (m.dx.value(), m.dx.velocity());
        assert!(x < 300.0 && x > 0.0 && v < 0.0);
        // sent on again: what is on screen must not jump, nor stop
        m.slide_from((-50, 0));
        assert_eq!((m.dx.value(), m.dx.velocity()), (x - 50.0, v));
        run(&mut m, 600);
        assert_eq!(m.offset(), (0, 0));
        assert!(m.is_still());
    }

    #[test]
    fn reduced_motion_only_cross_fades() {
        let mut m = WindowMotion::opening(true);
        m.appear_again();
        assert_eq!(m.scale(), 1.0);
        assert_eq!(m.alpha(), 0.0);
        m.slide_from((300, 40));
        assert_eq!(m.offset(), (0, 0));
        run(&mut m, 75);
        assert!((m.alpha() - 0.5).abs() < 0.02);
        run(&mut m, 100);
        assert_eq!(m.alpha(), 1.0);
        assert!(m.is_still());
    }
}
