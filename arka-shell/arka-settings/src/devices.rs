//! Devices: rows that open Plasma's own settings for screens, keyboards and printers.
//!
//! Each row names a Plasma settings module. A row is shown only when that module is installed,
//! so a missing package never leaves a row that opens nothing. Plasma 6 installs a module as
//! `plasma/kcms/systemsettings/<name>.so` under a Qt plugin folder (kcmutils_add_qml_kcm).

use std::path::{Path, PathBuf};

/// One row: the Plasma module it opens, its title and its caption.
pub struct Device {
    pub module: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub icon: &'static str,
}

pub const DEVICES: &[Device] = &[
    Device {
        module: "kcm_kscreen",
        title: "Display",
        subtitle: "Resolution, scale, refresh rate and how screens are arranged.",
        icon: "video-display-symbolic",
    },
    Device {
        module: "kcm_keyboard",
        title: "Keyboard",
        subtitle: "Layouts, languages and key repeat.",
        icon: "input-keyboard-symbolic",
    },
    Device {
        module: "kcm_printer_manager",
        title: "Printers",
        subtitle: "Add a printer and see what is waiting to print.",
        icon: "printer-symbolic",
    },
];

/// Where Qt looks for plugins: QT_PLUGIN_PATH first, then Fedora's and other common folders.
pub fn plugin_dirs(qt_plugin_path: Option<&str>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = qt_plugin_path
        .unwrap_or("")
        .split(':')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    for d in ["/usr/lib64/qt6/plugins", "/usr/lib/qt6/plugins", "/usr/lib/x86_64-linux-gnu/qt6/plugins"] {
        dirs.push(PathBuf::from(d));
    }
    dirs
}

/// True when a Plasma 6 settings module called `module` is installed under one of `dirs`.
pub fn module_installed(module: &str, dirs: &[PathBuf]) -> bool {
    if module.is_empty() || module.contains('/') {
        return false;
    }
    dirs.iter().any(|d| is_file(&d.join("plasma/kcms/systemsettings").join(format!("{module}.so"))))
}

fn is_file(p: &Path) -> bool {
    p.metadata().map(|m| m.is_file()).unwrap_or(false)
}

/// The rows to show, in order: those whose module `installed` says is there.
pub fn available<'a>(devices: &'a [Device], installed: impl Fn(&str) -> bool) -> Vec<&'a Device> {
    devices.iter().filter(|d| installed(d.module)).collect()
}

// ---- Touchpad gestures -------------------------------------------------------------------
//
// The ArkaOS KWin plugin (kwin-gestures) turns three-finger up into the overview and
// three-finger down into "show desktop". It reads kwinrc [ArkaGestures] Enabled, true when
// the key is missing. The switch below only writes that key; the plugin watches the file.

/// What the Devices page shows for touchpad gestures.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum TouchpadState {
    /// No touchpad: no row.
    None,
    /// Touchpads exist but none reports three fingers: say so, no switch.
    TwoFingersOnly,
    /// At least one touchpad reports three or more fingers: show the switch.
    ThreeFingers,
}

pub const GESTURES_TITLE: &str = "Touchpad gestures";
pub const GESTURES_SUBTITLE: &str = "Three fingers up shows all windows. Three fingers down shows the desktop. Left and right switch desktops, as in Plasma.";
pub const GESTURES_TWO_FINGERS: &str = "This touchpad reports only two fingers.";

const ABS_X: usize = 0;
const ABS_Y: usize = 1;
const BTN_TOOL_PEN: usize = 0x140;
const BTN_TOOL_FINGER: usize = 0x145;
const BTN_TOOL_TRIPLETAP: usize = 0x14e;
const INPUT_PROP_DIRECT: usize = 1;

/// Bit `n` of a /proc/bus/input/devices bitmap: 64-bit hex words, most significant first.
fn bit(map: &str, n: usize) -> bool {
    let words: Vec<&str> = map.split_whitespace().collect();
    let Some(idx) = words.len().checked_sub(1 + n / 64) else { return false };
    u64::from_str_radix(words[idx], 16).map(|w| (w >> (n % 64)) & 1 == 1).unwrap_or(false)
}

/// Classify the touchpads in the text of /proc/bus/input/devices.
///
/// A touchpad has ABS_X/ABS_Y and BTN_TOOL_FINGER, is not a direct (touchscreen) device and is
/// not a pen tablet. "Three fingers" means BTN_TOOL_TRIPLETAP is in its key bitmap, which is
/// how the kernel says the device can count three touches. The slot count is not in this file.
pub fn touchpad_state(proc_devices: &str) -> TouchpadState {
    let mut state = TouchpadState::None;
    for block in proc_devices.split("\n\n") {
        let field = |prefix: &str| {
            block.lines().find_map(|l| l.strip_prefix(prefix)).map(str::trim).unwrap_or("")
        };
        let (prop, key, abs) = (field("B: PROP="), field("B: KEY="), field("B: ABS="));
        let is_pad = bit(abs, ABS_X)
            && bit(abs, ABS_Y)
            && bit(key, BTN_TOOL_FINGER)
            && !bit(key, BTN_TOOL_PEN)
            && !bit(prop, INPUT_PROP_DIRECT);
        if !is_pad {
            continue;
        }
        if bit(key, BTN_TOOL_TRIPLETAP) {
            return TouchpadState::ThreeFingers;
        }
        state = TouchpadState::TwoFingersOnly;
    }
    state
}

/// Read the Enabled key of [ArkaGestures] from kwinrc text; true when it is missing.
pub fn gestures_enabled(kwinrc: &str) -> bool {
    let mut in_group = false;
    let mut enabled = true;
    for line in kwinrc.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_group = line == "[ArkaGestures]";
        } else if in_group {
            if let Some(v) = line.strip_prefix("Enabled") {
                if let Some(v) = v.trim_start().strip_prefix('=') {
                    enabled = !matches!(v.trim().to_ascii_lowercase().as_str(), "false" | "0" | "no" | "off");
                }
            }
        }
    }
    enabled
}

/// The kwriteconfig6 arguments that store the switch; the plugin watches kwinrc.
pub fn gestures_write_args(on: bool) -> Vec<String> {
    ["--notify", "--file", "kwinrc", "--group", "ArkaGestures", "--key", "Enabled", if on { "true" } else { "false" }]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);
    impl Dir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("arka-devices-test-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Dir(p)
        }
        fn module(&self, name: &str) {
            let d = self.0.join("plasma/kcms/systemsettings");
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join(format!("{name}.so")), b"").unwrap();
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_installed_modules_get_a_row() {
        let d = Dir::new("some");
        d.module("kcm_kscreen");
        d.module("kcm_keyboard");
        let dirs = vec![d.0.clone()];
        let rows: Vec<_> = available(DEVICES, |m| module_installed(m, &dirs)).iter().map(|r| r.module).collect();
        assert_eq!(rows, ["kcm_kscreen", "kcm_keyboard"]);
    }

    #[test]
    fn no_modules_means_no_rows() {
        let d = Dir::new("none");
        let dirs = vec![d.0.clone()];
        assert!(available(DEVICES, |m| module_installed(m, &dirs)).is_empty());
    }

    #[test]
    fn a_module_in_any_plugin_folder_counts() {
        let a = Dir::new("a");
        let b = Dir::new("b");
        b.module("kcm_printer_manager");
        let dirs = vec![a.0.clone(), b.0.clone()];
        assert!(module_installed("kcm_printer_manager", &dirs));
        assert!(!module_installed("kcm_kscreen", &dirs));
    }

    #[test]
    fn a_folder_with_the_module_name_is_not_a_module() {
        let d = Dir::new("folder");
        std::fs::create_dir_all(d.0.join("plasma/kcms/systemsettings/kcm_kscreen.so")).unwrap();
        assert!(!module_installed("kcm_kscreen", &[d.0.clone()]));
    }

    #[test]
    fn odd_names_are_refused() {
        let d = Dir::new("odd");
        d.module("kcm_kscreen");
        assert!(!module_installed("", &[d.0.clone()]));
        assert!(!module_installed("../systemsettings/kcm_kscreen", &[d.0.clone()]));
    }

    #[test]
    fn qt_plugin_path_comes_first_and_empty_parts_are_skipped() {
        let dirs = plugin_dirs(Some("/opt/a::/opt/b"));
        assert_eq!(dirs[0], PathBuf::from("/opt/a"));
        assert_eq!(dirs[1], PathBuf::from("/opt/b"));
        assert!(dirs.contains(&PathBuf::from("/usr/lib64/qt6/plugins")));
        assert_eq!(plugin_dirs(None)[0], PathBuf::from("/usr/lib64/qt6/plugins"));
    }

    #[test]
    fn every_row_opens_a_plasma_module() {
        for d in DEVICES {
            assert!(d.module.starts_with("kcm_"), "{}", d.module);
            assert!(!d.title.is_empty() && d.subtitle.ends_with('.'));
        }
    }

    // Fixtures copied in shape from /proc/bus/input/devices on x86_64.
    const KEYBOARD: &str = "I: Bus=0011 Vendor=0001 Product=0001 Version=ab41\nN: Name=\"AT Translated Set 2 keyboard\"\nH: Handlers=sysrq kbd event3\nB: PROP=0\nB: EV=120013\nB: KEY=402000000 3803078f800d001 feffffdfffefffff fffffffffffffffe\nB: MSC=10\nB: LED=7\n";
    // Three-finger touchpad: PROP=5 (pointer, buttonpad), KEY has BTN_TOOL_FINGER..QUADTAP, ABS has X, Y, MT.
    const PAD3: &str = "I: Bus=0018 Vendor=04f3 Product=3140 Version=0100\nN: Name=\"ELAN1201:00 04F3:3140 Touchpad\"\nH: Handlers=mouse1 event5\nB: PROP=5\nB: EV=b\nB: KEY=e520 10000 0 0 0 0\nB: ABS=260800000000003\n";
    // Two-finger touchpad: KEY lacks BTN_TOOL_TRIPLETAP (bit 0x14e).
    const PAD2: &str = "I: Bus=0011 Vendor=0002 Product=0007 Version=01b1\nN: Name=\"SynPS/2 Synaptics TouchPad\"\nH: Handlers=mouse2 event6\nB: PROP=9\nB: EV=b\nB: KEY=2420 10000 0 0 0 0\nB: ABS=260800000000003\n";
    // Touchscreen: PROP=2 (direct); must not count.
    const TOUCHSCREEN: &str = "I: Bus=0003 Vendor=222a Product=0001 Version=0111\nN: Name=\"ILITEK touch\"\nH: Handlers=mouse3 event7\nB: PROP=2\nB: EV=b\nB: KEY=420 30000 0 0 0 0\nB: ABS=260800000000003\n";

    fn join(parts: &[&str]) -> String {
        parts.join("\n")
    }

    #[test]
    fn no_touchpad_no_row() {
        assert_eq!(touchpad_state(&join(&[KEYBOARD, TOUCHSCREEN])), TouchpadState::None);
        assert_eq!(touchpad_state(""), TouchpadState::None);
    }

    #[test]
    fn three_finger_touchpad_gets_the_switch() {
        assert_eq!(touchpad_state(&join(&[KEYBOARD, PAD3])), TouchpadState::ThreeFingers);
    }

    #[test]
    fn two_finger_touchpad_gets_the_notice() {
        assert_eq!(touchpad_state(&join(&[KEYBOARD, PAD2])), TouchpadState::TwoFingersOnly);
    }

    #[test]
    fn any_three_finger_pad_wins_over_a_two_finger_one() {
        assert_eq!(touchpad_state(&join(&[PAD2, PAD3])), TouchpadState::ThreeFingers);
        assert_eq!(touchpad_state(&join(&[PAD3, PAD2])), TouchpadState::ThreeFingers);
    }

    #[test]
    fn bitmap_words_count_from_the_right() {
        assert!(bit("e520 10000 0 0 0 0", 0x145));
        assert!(bit("e520 10000 0 0 0 0", 0x14e));
        assert!(!bit("2420 10000 0 0 0 0", 0x14e));
        assert!(!bit("", 0));
        assert!(!bit("1", 64));
    }

    #[test]
    fn gestures_default_to_on() {
        assert!(gestures_enabled(""));
        assert!(gestures_enabled("[General]\nEnabled=false\n"));
        assert!(gestures_enabled("[ArkaGestures]\nOther=1\n"));
    }

    #[test]
    fn gestures_read_the_right_group() {
        assert!(!gestures_enabled("[Compositing]\nEnabled=true\n[ArkaGestures]\nEnabled=false\n"));
        assert!(gestures_enabled("[ArkaGestures]\nEnabled=true\n[Other]\nEnabled=false\n"));
    }

    #[test]
    fn switch_writes_the_key_the_plugin_watches() {
        assert_eq!(gestures_write_args(false).join(" "), "--notify --file kwinrc --group ArkaGestures --key Enabled false");
        assert_eq!(gestures_write_args(true).last().unwrap(), "true");
    }

    #[test]
    fn gesture_text_is_the_agreed_wording() {
        assert!(GESTURES_SUBTITLE.contains("as in Plasma"));
        assert!(GESTURES_TWO_FINGERS.ends_with("two fingers."));
    }
}
