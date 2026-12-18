//! Battery saver switch: follows `org.arka.Priority` (session bus) and UPower's `OnBattery` (system bus).
//! The service holds the saver on while on battery at 20% or less, or when the switch (BatterySaver) is on;
//! `Active` says whether it is on right now. This file only decides what the row shows.

pub const GROUP_TITLE: &str = "Battery saver";
pub const ROW_TITLE: &str = "Battery saver";
pub const ERROR_TEXT: &str = "Couldn't change this.";

const ON_BATTERY: &str = "Slows apps in the background and switches to the power saver profile until you plug in. Turns on by itself at 20%.";
const ON_AC: &str = "Turns off when you plug in.";
const AUTOMATIC: &str = "On because the battery is at 20% or less.";

/// What the row shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaverView {
    pub active: bool,
    pub sensitive: bool,
    pub subtitle: &'static str,
}

/// `manual` is the service's BatterySaver, `active` its Active.
pub fn view(on_battery: bool, active: bool, manual: bool) -> SaverView {
    if !on_battery {
        // The service refuses to turn it on while plugged in, and plugging in clears it.
        return SaverView { active: false, sensitive: false, subtitle: ON_AC };
    }
    if active && !manual {
        return SaverView { active: true, sensitive: true, subtitle: AUTOMATIC };
    }
    SaverView { active: active || manual, sensitive: true, subtitle: ON_BATTERY }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_ac_is_off_and_locked() {
        for (a, m) in [(false, false), (true, true), (true, false), (false, true)] {
            let v = view(false, a, m);
            assert!(!v.active && !v.sensitive, "active={a} manual={m}");
            assert_eq!(v.subtitle, "Turns off when you plug in.");
        }
    }

    #[test]
    fn battery_off() {
        assert_eq!(view(true, false, false), SaverView { active: false, sensitive: true, subtitle: ON_BATTERY });
    }

    #[test]
    fn battery_manual_on() {
        assert_eq!(view(true, true, true), SaverView { active: true, sensitive: true, subtitle: ON_BATTERY });
    }

    #[test]
    fn battery_automatic_at_20() {
        let v = view(true, true, false);
        assert!(v.active && v.sensitive);
        assert_eq!(v.subtitle, "On because the battery is at 20% or less.");
    }

    #[test]
    fn manual_set_but_not_yet_active_shows_on() {
        assert!(view(true, false, true).active);
    }
}
