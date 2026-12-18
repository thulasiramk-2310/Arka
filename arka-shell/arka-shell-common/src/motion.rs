//! One place for how ArkaOS apps move.
//!
//! Durations (all ease-out cubic): [`FAST`] for hovers and small state changes, [`BASE`] for
//! most transitions, [`ROLL`] for things that travel or roll in. The setup's page change has its
//! own slower pace (below), slowed on purpose: a quick slide made it feel rushed on real hardware.
//!
//! Motion is on only when GTK allows animations AND kdeglobals `[KDE] AnimationDurationFactor`
//! is not 0 (the key Settings > Appearance > "Reduce motion" writes). When it is reduced the app
//! sets `gtk-enable-animations=false` on its GtkSettings (and back to true when it is turned off), which stops stack transitions,
//! `adw::TimedAnimation` and libadwaita's own animations.
//!
//! The setup's page change: the old page fades away, the ridge marker travels (see the OOBE's
//! ridge.rs), then the new page builds in piece by piece, title first, each part 70 ms after
//! the one before. Everything is opacity and a small margin change, which the CPU-only renderer
//! can handle.

use std::cell::Cell;
use std::time::Duration;

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use adw::prelude::*;

/// Hovers, toggles, small state changes (ms).
pub const FAST: u32 = 150;
/// Most transitions (ms).
pub const BASE: u32 = 180;
/// Things that travel or roll in (ms).
pub const ROLL: u32 = 250;
/// The easing every ArkaOS animation uses.
pub const EASING: adw::Easing = adw::Easing::EaseOutCubic;

const EXIT_MS: u32 = 240;
const ENTER_MS: u32 = 560;
const STAGGER_MS: u64 = 70;
const RISE_PX: i32 = 22;

/// kdeglobals says animations are off: `[KDE] AnimationDurationFactor` is 0. Missing, 0.5,
/// 1 or anything that is not a number leave them on.
pub fn reduced_from_kdeglobals(text: &str) -> bool {
    let mut section = "";
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix('[') {
            section = rest.strip_suffix(']').unwrap_or("");
        } else if let Some((k, v)) = line.split_once('=') {
            if section == "KDE" && k.trim() == "AnimationDurationFactor" {
                return parse_factor(v) == Some(0.0);
            }
        }
    }
    false
}

/// The factor as a number; None for anything else.
pub fn parse_factor(v: &str) -> Option<f64> {
    v.trim().parse::<f64>().ok().filter(|f| f.is_finite() && *f >= 0.0)
}

/// Is motion reduced right now, per the user's kdeglobals?
pub fn reduced_now() -> bool {
    crate::theme::kdeglobals_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| reduced_from_kdeglobals(&t))
        .unwrap_or(false)
}

thread_local! {
    static REDUCED: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Whether animations run, given whether motion is reduced. On Plasma GTK's own value is synced
/// from the same kdeglobals factor, so nothing about GTK's earlier value is remembered: that would
/// keep animations off after "Reduce motion" is turned off.
pub fn enabled_for(reduced: bool) -> bool {
    !reduced
}

/// Read kdeglobals and set `gtk-enable-animations` to match.
pub fn apply() {
    let reduced = reduced_now();
    REDUCED.with(|r| r.set(Some(reduced)));
    if let Some(settings) = gtk4::Settings::default() {
        settings.set_gtk_enable_animations(enabled_for(reduced));
    }
}

pub fn animations_enabled() -> bool {
    if REDUCED.with(|r| r.get().is_none()) {
        apply();
    }
    enabled_for(REDUCED.with(|r| r.get()).unwrap_or(false))
}

/// A quiet placeholder block (`.skeleton`: bg_overlay, radius 6) for something still loading. It
/// pulses between full and 0.65 opacity, one pulse per 1.2 s, only while it is on screen; with
/// motion reduced it just stays still.
pub fn skeleton_block(w: i32, h: i32) -> gtk4::Box {
    let b = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    b.add_css_class("skeleton");
    b.set_size_request(w, h);
    b.set_halign(gtk4::Align::Start);
    let target = {
        let b = b.clone();
        adw::CallbackAnimationTarget::new(move |v| b.set_opacity(v))
    };
    let a = adw::TimedAnimation::new(&b, 1.0, 0.65, 600, target);
    a.set_easing(EASING);
    a.set_alternate(true);
    a.set_repeat_count(0);
    {
        let (a, b2) = (a.clone(), b.clone());
        b.connect_map(move |_| {
            a.reset();
            b2.set_opacity(1.0);
            if animations_enabled() {
                a.play();
            }
        });
    }
    {
        let (a, b2) = (a, b.clone());
        b.connect_unmap(move |_| {
            a.pause();
            b2.set_opacity(1.0);
        });
    }
    b
}

/// Fade `w` out, then call `done`. `w` is back at full opacity afterwards, ready for next time.
pub fn exit(w: &gtk4::Widget, done: impl Fn() + 'static) {
    if !animations_enabled() {
        done();
        return;
    }
    let target = {
        let w = w.clone();
        adw::CallbackAnimationTarget::new(move |v| w.set_opacity(v))
    };
    let a = adw::TimedAnimation::new(w, 1.0, 0.0, EXIT_MS, target);
    a.set_easing(adw::Easing::EaseInCubic);
    let w2 = w.clone();
    a.connect_done(move |_| {
        done();
        w2.set_opacity(1.0);
    });
    a.play();
}

fn find_column(w: &gtk4::Widget, class: &str) -> Option<gtk4::Widget> {
    if w.has_css_class(class) && w.is::<gtk4::Box>() {
        return Some(w.clone());
    }
    let mut c = w.first_child();
    while let Some(child) = c {
        if let Some(f) = find_column(&child, class) {
            return Some(f);
        }
        c = child.next_sibling();
    }
    None
}

/// Hide the parts of `page`'s column (the box with CSS class `class`) so they can build in.
/// Call before the page is shown.
pub fn prepare(page: &gtk4::Widget, class: &str) -> Vec<(gtk4::Widget, i32)> {
    let mut parts = Vec::new();
    if let Some(col) = find_column(page, class) {
        let mut c = col.first_child();
        while let Some(child) = c {
            let base = child.margin_top();
            child.set_opacity(0.0);
            child.set_margin_top(base + RISE_PX);
            parts.push((child.clone(), base));
            c = child.next_sibling();
        }
    }
    parts
}

/// Build the prepared parts in, one after another.
pub fn play(parts: Vec<(gtk4::Widget, i32)>) {
    for (k, (w, base)) in parts.into_iter().enumerate() {
        let start = move || {
            let target = {
                let w = w.clone();
                adw::CallbackAnimationTarget::new(move |v| {
                    w.set_opacity(v);
                    w.set_margin_top(base + ((1.0 - v) * RISE_PX as f64).round() as i32);
                })
            };
            let a = adw::TimedAnimation::new(&w, 0.0, 1.0, ENTER_MS, target);
            a.set_easing(EASING);
            a.play();
        };
        if k == 0 {
            start();
        } else {
            glib::timeout_add_local_once(Duration::from_millis(STAGGER_MS * k as u64), start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kde(v: &str) -> String {
        format!("[General]\nname=x\n\n[KDE]\nLookAndFeelPackage=y\nAnimationDurationFactor={v}\n")
    }

    #[test]
    fn zero_means_reduced() {
        assert!(reduced_from_kdeglobals(&kde("0")));
        assert!(reduced_from_kdeglobals(&kde("0.0")));
        assert!(reduced_from_kdeglobals(&kde(" 0 ")));
    }

    #[test]
    fn other_factors_keep_motion_on() {
        assert!(!reduced_from_kdeglobals(&kde("0.5")));
        assert!(!reduced_from_kdeglobals(&kde("1")));
        assert!(!reduced_from_kdeglobals(&kde("2")));
    }

    #[test]
    fn missing_or_garbage_keeps_motion_on() {
        assert!(!reduced_from_kdeglobals(""));
        assert!(!reduced_from_kdeglobals("[KDE]\nLookAndFeelPackage=y\n"));
        for bad in ["", "abc", "zero", "-1", "NaN", "inf", "0,5", "0 1"] {
            assert!(!reduced_from_kdeglobals(&kde(bad)), "{bad:?}");
        }
        // The key counts only under [KDE].
        assert!(!reduced_from_kdeglobals("[General]\nAnimationDurationFactor=0\n"));
    }

    #[test]
    fn factor_parser() {
        assert_eq!(parse_factor("0"), Some(0.0));
        assert_eq!(parse_factor(" 0.5\n"), Some(0.5));
        assert_eq!(parse_factor("x"), None);
        assert_eq!(parse_factor("-0.5"), None);
        assert_eq!(parse_factor("NaN"), None);
    }

    #[test]
    fn animations_follow_the_reduced_flag_alone() {
        // Started reduced, then the file says 1.0: animations must come back.
        assert!(!enabled_for(reduced_from_kdeglobals(&kde("0"))));
        assert!(enabled_for(reduced_from_kdeglobals(&kde("1.0"))));
        assert!(enabled_for(reduced_from_kdeglobals("")));
    }

    #[test]
    fn the_durations_are_the_agreed_ones() {
        assert_eq!((FAST, BASE, ROLL), (150, 180, 250));
    }
}
