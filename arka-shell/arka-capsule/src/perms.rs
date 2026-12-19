//! What a Flathub app can reach, in plain words. A port of `parse_permissions` in
//! `arka install` (apps/arka-install) with the same words, so the
//! window and the terminal list the same things. Input is the metadata
//! `flatpak remote-info --show-metadata` prints.

#[derive(Debug, Clone, PartialEq)]
pub struct Reach {
    pub text: String,
    /// Reaches well beyond the app itself (all files, every device, X11, your keys).
    pub wide: bool,
    pub icon: &'static str,
}

type Table = &'static [(&'static str, &'static str, bool, &'static str)];

// Plain words for what a Flatpak permission lets an app do, after flatpak-metadata(5).
// A permission with no entry here is still shown, by its Flatpak name, as broad access.
const SHARED: Table = &[
    ("network", "Connect to the internet", false, "globe"),
    ("ipc", "Share memory with other programs on this computer", false, "plugs-connected"),
];
const SOCKETS: Table = &[
    ("x11", "Use X11, an older display system that doesn't keep it apart from other X11 apps", true, "warning"),
    ("fallback-x11", "Use X11, an older display system, when Wayland is missing", false, "warning"),
    ("wayland", "Show windows on your screen", false, "compass"),
    ("inherit-wayland-socket", "Pass its screen connection to programs it starts", false, "compass"),
    ("pulseaudio", "Play sound and use the microphone", false, "speaker-high"),
    ("session-bus", "Talk to every program and service on the desktop bus, with no filter", true, "plugs-connected"),
    ("system-bus", "Talk to every service on the system bus, with no filter", true, "plugs-connected"),
    ("ssh-auth", "Use your SSH keys", true, "key"),
    ("pcsc", "Use smart cards", false, "identification-card"),
    ("cups", "Print", false, "printer"),
    ("gpg-agent", "Use your GPG keys", true, "key"),
];
const DEVICES: Table = &[
    ("all", "Use every device, including cameras and USB devices", true, "usb"),
    ("dri", "Use the graphics card", false, "cpu"),
    ("shm", "Use the memory folder all programs share (/dev/shm)", false, "cpu"),
    ("usb", "Use USB devices", false, "usb"),
    ("input", "Read game controllers and input devices", false, "game-controller"),
    ("kvm", "Run virtual machines", false, "cpu"),
];
const FEATURES: Table = &[
    ("bluetooth", "Use Bluetooth", false, "bluetooth"),
    ("devel", "Use developer features that weaken its sandbox", true, "code"),
    ("multiarch", "Run programs built for another kind of processor", false, "cpu"),
    ("canbus", "Use the CAN bus", false, "plugs-connected"),
    ("per-app-dev-shm", "Share one memory folder between its own running copies", false, "cpu"),
];
const FILES: &[(&str, &str)] = &[
    ("host", "all your files"),
    ("host-root", "the whole system and every file on it"),
    ("host-os", "the system's files"),
    ("host-etc", "the system's settings in /etc"),
    ("home", "your whole home folder"),
    ("xdg-download", "your Downloads folder"),
    ("xdg-documents", "your Documents folder"),
    ("xdg-pictures", "your Pictures folder"),
    ("xdg-music", "your Music folder"),
    ("xdg-videos", "your Videos folder"),
    ("xdg-desktop", "your Desktop folder"),
    ("xdg-public-share", "your Public folder"),
    ("xdg-templates", "your Templates folder"),
    ("xdg-config", "your settings folder (~/.config)"),
    ("xdg-data", "the folder where your apps keep their data (~/.local/share)"),
    ("xdg-cache", "your cache folder (~/.cache)"),
];
const WIDE_FILES: &[&str] = &["host", "host-root", "host-os", "host-etc", "home", "xdg-config", "xdg-data"];
const CONTEXT_LISTS: &[(&str, Table)] =
    &[("shared", SHARED), ("sockets", SOCKETS), ("devices", DEVICES), ("features", FEATURES)];
const CONTEXT_NOT_ACCESS: &[&str] = &["unset-environment"];
// Sections of the metadata that grant nothing by themselves. "X-" sections are notes for
// other tools; Flatpak's sandbox ignores them.
const SECTIONS_NOT_ACCESS: &[&str] =
    &["Application", "Runtime", "Environment", "Extension ", "ExtensionOf", "Extra Data", "Build", "X-"];
// A bus name that lets an app start programs outside its sandbox.
const HOST_COMMAND_NAME: &str = "org.freedesktop.Flatpak";
const UNREADABLE: &str = "ArkaOS could not read this app's permission list, so what it can reach is unknown";

/// Shown under the list, as `arka install` prints it.
pub const CAVEAT: &str = "These are what the app asks for now. An update can change them, and the app can still ask you through your desktop to open a file or use the camera. They limit what the app reaches; they don't make it safe.";

type Sections = Vec<(String, Vec<(String, String)>)>;

/// Like Python's configparser as the CLI uses it: sections of the same name merge, a key
/// repeated keeps its last value, whole-line comments are skipped. Err when the text is not
/// a permission list (a line outside any section, with no "=", or indented).
fn sections(text: &str) -> Result<Sections, ()> {
    let mut out: Sections = Vec::new();
    let mut cur: Option<usize> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if raw.starts_with(char::is_whitespace) {
            return Err(());
        }
        if line.starts_with('[') && line.ends_with(']') {
            let name = &line[1..line.len() - 1];
            cur = Some(match out.iter().position(|(n, _)| n == name) {
                Some(i) => i,
                None => {
                    out.push((name.to_string(), Vec::new()));
                    out.len() - 1
                }
            });
        } else if let (Some((k, v)), Some(i)) = (line.split_once('='), cur) {
            let (k, v) = (k.trim().to_string(), v.trim().to_string());
            match out[i].1.iter_mut().find(|(ek, _)| *ek == k) {
                Some(e) => e.1 = v,
                None => out[i].1.push((k, v)),
            }
        } else {
            return Err(());
        }
    }
    Ok(out)
}

fn section<'a>(secs: &'a Sections, name: &str) -> Option<&'a Vec<(String, String)>> {
    secs.iter().find(|(n, _)| n == name).map(|(_, kv)| kv)
}

fn value<'a>(kv: Option<&'a Vec<(String, String)>>, key: &str) -> &'a str {
    kv.and_then(|kv| kv.iter().find(|(k, _)| k == key)).map(|(_, v)| v.as_str()).unwrap_or("")
}

fn opts(v: &str) -> impl Iterator<Item = &str> {
    v.split(';').filter(|s| !s.is_empty())
}

/// The items of a permission list that are granted: (name, only under a condition).
fn granted(v: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    for item in opts(v) {
        if item.starts_with('!') {
            continue;
        }
        if item.starts_with("if:") {
            let parts: Vec<&str> = item.splitn(3, ':').collect();
            if parts.len() == 3 {
                if parts[2] == "false" {
                    continue;
                }
                out.push((parts[1], true));
            } else {
                out.push((item, true));
            }
        } else {
            out.push((item, false));
        }
    }
    out
}

fn unknown(what: &str) -> String {
    format!("Something ArkaOS has no plain words for: {what}")
}

fn reach(text: String, wide: bool, icon: &'static str) -> Reach {
    Reach { text, wide, icon }
}

fn file_reach(entry: &str) -> Reach {
    let (mut path, mut mode) = (entry, "rw");
    for suffix in ["ro", "rw", "create"] {
        if let Some(p) = entry.strip_suffix(&format!(":{suffix}")) {
            path = p;
            mode = suffix;
        }
    }
    // An app runs as you, and only an administrator can change the system's own files.
    let verb = match mode {
        _ if path.starts_with("host-") => "Read",
        "ro" => "Read",
        "create" => "Read, change and create",
        _ => "Read and change",
    };
    let home_path;
    if path == "~" {
        path = "home";
    } else if let Some(rest) = path.strip_prefix("home/") {
        home_path = format!("~/{rest}");
        path = &home_path;
    }
    let what = |p: &str| FILES.iter().find(|(k, _)| *k == p).map(|(_, w)| *w);
    if let Some(w) = what(path) {
        return reach(format!("{verb} {w}"), WIDE_FILES.contains(&path), "folder");
    }
    let (base, sub) = path.split_once('/').unwrap_or((path, ""));
    if base == "xdg-run" && !sub.is_empty() {
        return reach(
            format!("{verb} {sub} in your session folder (/run/user), where running programs keep the sockets they talk through"),
            true,
            "warning",
        );
    }
    if let Some(w) = what(base) {
        if !sub.is_empty() && !base.starts_with("host") {
            return reach(format!("{verb} {sub} inside {w}"), false, "folder");
        }
    }
    if path.starts_with("~/") || path.starts_with('/') || path.starts_with('~') {
        return reach(format!("{verb} the folder {path}"), false, "folder");
    }
    reach(unknown(&format!("filesystems={entry}")), true, "warning")
}

fn bus_reaches(policy: &[(String, String)], where_: &str) -> (Vec<Reach>, Vec<Reach>) {
    let (mut wide, mut narrow) = (Vec::new(), Vec::new());
    let mut plain: [Vec<&str>; 3] = [Vec::new(), Vec::new(), Vec::new()]; // talk, own, see
    for (name, v) in policy {
        let slot = match v.as_str() {
            "none" => continue,
            "talk" => 0,
            "own" => 1,
            "see" => 2,
            _ => {
                wide.push(reach(unknown(&format!("{name}={v} on the {where_} bus")), true, "warning"));
                continue;
            }
        };
        let verb = ["Talk to", "Take the name of", "See"][slot];
        if slot != 2 && (name == HOST_COMMAND_NAME || name.starts_with(&format!("{HOST_COMMAND_NAME}."))) {
            wide.push(reach(
                format!("Start programs outside its sandbox, by talking to Flatpak itself ({name})"),
                true,
                "warning",
            ));
        } else if name == "*" {
            wide.push(reach(format!("{verb} every service on the {where_} bus"), true, "plugs-connected"));
        } else if let Some(prefix) = name.strip_suffix(".*") {
            wide.push(reach(
                format!("{verb} every service on the {where_} bus whose name starts with {prefix}."),
                true,
                "plugs-connected",
            ));
        } else {
            plain[slot].push(name);
        }
    }
    for (slot, start) in ["Talk to", "Take the name of", "See"].iter().enumerate() {
        let names = &plain[slot];
        if !names.is_empty() {
            narrow.push(reach(
                format!(
                    "{start} {} other service{} on the {where_} bus: {}",
                    names.len(),
                    if names.len() != 1 { "s" } else { "" },
                    names.join(", ")
                ),
                false,
                "plugs-connected",
            ));
        }
    }
    (wide, narrow)
}

/// Every permission the text grants lands in one of the two lists, (wide, narrow). One this
/// file has no words for is listed by its Flatpak name, so both are empty only when the text
/// grants nothing. With `window`, the "only the ones you choose" line is added when the text
/// names no file at all.
fn analyse(text: &str, window: bool) -> (Vec<Reach>, Vec<Reach>) {
    let Ok(secs) = sections(text) else {
        return (vec![reach(UNREADABLE.into(), true, "warning")], vec![]);
    };
    let (mut wide, mut narrow): (Vec<Reach>, Vec<Reach>) = (Vec::new(), Vec::new());
    let mut put = |mut r: Reach, conditional: bool| {
        if conditional {
            r.text.push_str(" (only in some sessions)");
        }
        if !wide.iter().chain(narrow.iter()).any(|x| x.text == r.text) {
            if r.wide { wide.push(r) } else { narrow.push(r) }
        }
    };
    let ctx = section(&secs, "Context");
    for (key, table) in CONTEXT_LISTS {
        for (name, cond) in granted(value(ctx, key)) {
            match table.iter().find(|(k, ..)| *k == name) {
                Some((_, t, w, icon)) => put(reach(t.to_string(), *w, icon), cond),
                None => put(reach(unknown(&format!("{key}={name}")), true, "warning"), cond),
            }
        }
    }
    let files = granted(value(ctx, "filesystems"));
    for (entry, cond) in &files {
        put(file_reach(entry), *cond);
    }
    if window && files.is_empty() {
        put(reach("Your files: only the ones you choose in its Open and Save windows".into(), false, "folder"), false);
    }
    for path in opts(value(ctx, "persistent")) {
        let what = if matches!(path.trim_matches('/'), "" | ".") {
            "home folder".to_string()
        } else {
            format!("copy of ~/{path}")
        };
        put(reach(format!("Keep its own private {what}, apart from yours"), false, "folder"), false);
    }
    if let Some(ctx) = ctx {
        for (k, v) in ctx {
            let known = CONTEXT_LISTS.iter().any(|(n, _)| n == k)
                || k == "filesystems" || k == "persistent" || CONTEXT_NOT_ACCESS.contains(&k.as_str());
            if !known && !v.is_empty() {
                put(reach(unknown(&format!("{k}={v}")), true, "warning"), false);
            }
        }
    }
    for (name, where_) in [("Session Bus Policy", "desktop"), ("System Bus Policy", "system")] {
        if let Some(policy) = section(&secs, name) {
            let (w, n) = bus_reaches(policy, where_);
            for r in w.into_iter().chain(n) {
                put(r, false);
            }
        }
    }
    let devices = value(section(&secs, "USB Devices"), "enumerable-devices");
    let devices: Vec<&str> = opts(devices).collect();
    if !devices.is_empty() {
        put(
            reach(format!("List these USB devices and ask to use them: {}", devices.join(", ")), false, "usb"),
            false,
        );
    }
    for (name, kv) in &secs {
        if matches!(name.as_str(), "Context" | "Session Bus Policy" | "System Bus Policy" | "USB Devices")
            || SECTIONS_NOT_ACCESS.iter().any(|p| name.starts_with(p))
        {
            continue;
        }
        if kv.iter().any(|(_, v)| !v.is_empty()) {
            put(reach(unknown(&format!("the [{name}] rules")), true, "warning"), false);
        }
    }
    (wide, narrow)
}

/// The CLI's `parse_permissions`: (wide, narrow).
#[cfg(test)]
pub fn parse_permissions(text: &str) -> (Vec<Reach>, Vec<Reach>) {
    analyse(text, false)
}

/// Wide items first, then the rest, each in the order the metadata lists them.
pub fn parse(text: &str) -> Vec<Reach> {
    let (mut wide, narrow) = analyse(text, true);
    wide.extend(narrow);
    wide
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIGNAL: &str = "[Application]\nname=org.signal.Signal\n\n[Context]\nshared=ipc;network;\nsockets=fallback-x11;pulseaudio;wayland;\ndevices=all;\n";
    const SAMPLE: &str = "[Context]\nshared=network;ipc;\nsockets=x11;pulseaudio;wayland;fallback-x11;\ndevices=dri;all;\nfilesystems=xdg-download:ro;xdg-documents;home;~/Projects:ro;!xdg-music;\n\n[Session Bus Policy]\norg.freedesktop.Notifications=talk\norg.kde.StatusNotifierWatcher=talk\norg.example.Hidden=none\n";

    /// (wide texts, narrow texts) as the CLI's lists, and the window's full list.
    fn said(text: &str) -> (Vec<String>, Vec<String>) {
        let (w, n) = parse_permissions(text);
        (w.into_iter().map(|r| r.text).collect(), n.into_iter().map(|r| r.text).collect())
    }
    fn window(text: &str) -> Vec<String> {
        parse(text).into_iter().map(|r| r.text).collect()
    }
    const NO_FILES: &str = "Your files: only the ones you choose in its Open and Save windows";

    #[test]
    fn signal_reads_as_flathub_lists_it() {
        let r = parse(SIGNAL);
        assert_eq!(r[0].text, "Use every device, including cameras and USB devices");
        assert!(r[0].wide);
        let t = window(SIGNAL);
        assert!(t.contains(&"Connect to the internet".to_string()));
        assert!(t.contains(&"Play sound and use the microphone".to_string()));
        assert!(t.contains(&NO_FILES.to_string()));
    }

    #[test]
    fn wide_and_narrow_are_split() {
        let (wide, narrow) = said(SAMPLE);
        assert!(wide.contains(&"Read and change your whole home folder".to_string()));
        assert!(wide.iter().any(|s| s.contains("every device")));
        assert!(wide.iter().any(|s| s.contains("X11")));
        for s in [
            "Connect to the internet",
            "Read your Downloads folder",
            "Read and change your Documents folder",
            "Read the folder ~/Projects",
            "Talk to 2 other services on the desktop bus: org.freedesktop.Notifications, org.kde.StatusNotifierWatcher",
        ] {
            assert!(narrow.contains(&s.to_string()), "{s}");
        }
        assert!(!narrow.iter().any(|s| s.contains("Music")));
        assert!(!window(SAMPLE).contains(&NO_FILES.to_string()));
    }

    #[test]
    fn no_permissions() {
        assert_eq!(said(""), (vec![], vec![]));
        assert_eq!(window(""), vec![NO_FILES.to_string()]);
    }

    #[test]
    fn home_is_wide_and_read_only_says_read() {
        let r = parse("[Context]\nfilesystems=home:ro;xdg-download;!host;~/Games;\n");
        assert_eq!(r[0], Reach { text: "Read your whole home folder".into(), wide: true, icon: "folder" });
        assert!(r.iter().any(|x| x.text == "Read and change your Downloads folder" && !x.wide));
        assert!(r.iter().any(|x| x.text == "Read and change the folder ~/Games"));
        assert!(!r.iter().any(|x| x.text.contains("all your files")));
        assert!(!r.iter().any(|x| x.text == NO_FILES));
    }

    #[test]
    fn system_files_are_read_only_words() {
        let r = parse("[Context]\nfilesystems=host-etc;\n");
        assert!(r.iter().any(|x| x.text == "Read the system's settings in /etc" && x.wide));
    }

    #[test]
    fn host_is_wide() {
        let (wide, _) = said("[Context]\nfilesystems=host;\n");
        assert_eq!(wide, vec!["Read and change all your files"]);
    }

    #[test]
    fn xdg_data_only_is_listed_and_not_called_only_chosen_files() {
        let t = window("[Context]\nfilesystems=xdg-data;\n");
        assert_eq!(t, vec!["Read and change the folder where your apps keep their data (~/.local/share)"]);
        let (wide, _) = said("[Context]\nfilesystems=xdg-data;\n");
        assert_eq!(wide.len(), 1);
        let (_, narrow) = said("[Context]\nfilesystems=xdg-cache;xdg-data/foo:ro;\n");
        assert_eq!(narrow, vec!["Read and change your cache folder (~/.cache)", "Read foo inside the folder where your apps keep their data (~/.local/share)"]);
        for body in ["[Context]\nfilesystems=xdg-cache;\n", "[Context]\nfilesystems=xdg-run/a;\n"] {
            assert!(!window(body).contains(&NO_FILES.to_string()), "{body}");
        }
        // Negated entries grant nothing, so the line stays.
        assert!(window("[Context]\nfilesystems=!host;\n").contains(&NO_FILES.to_string()));
    }

    #[test]
    fn only_talking_to_one_service_is_not_no_access() {
        let (wide, narrow) = said("[Session Bus Policy]\norg.freedesktop.secrets=talk\n");
        assert!(wide.is_empty());
        assert_eq!(narrow, vec!["Talk to 1 other service on the desktop bus: org.freedesktop.secrets"]);
    }

    #[test]
    fn the_whole_system_bus_is_broad_access() {
        let (wide, _) = said("[Context]\nsockets=system-bus;\n");
        assert_eq!(wide, vec!["Talk to every service on the system bus, with no filter"]);
    }

    #[test]
    fn the_whole_session_bus_is_broad_access() {
        let (wide, _) = said("[Context]\nsockets=session-bus;\n");
        assert_eq!(wide, vec!["Talk to every program and service on the desktop bus, with no filter"]);
        let r = parse("[Context]\nsockets=session-bus;\n");
        assert!(r[0].wide);
    }

    #[test]
    fn a_system_bus_name_is_listed() {
        let (_, narrow) = said("[System Bus Policy]\norg.freedesktop.UPower=talk\n");
        assert_eq!(narrow, vec!["Talk to 1 other service on the system bus: org.freedesktop.UPower"]);
    }

    #[test]
    fn talking_to_flatpak_itself_is_broad_access() {
        for body in [
            "[Session Bus Policy]\norg.freedesktop.Flatpak=talk\n",
            "[Session Bus Policy]\norg.freedesktop.Flatpak=own\n",
            "[Session Bus Policy]\norg.freedesktop.Flatpak.Foo=talk\n",
        ] {
            let (wide, narrow) = said(body);
            assert_eq!(wide.len(), 1, "{body}");
            assert!(wide[0].contains("outside its sandbox"), "{body}");
            assert!(narrow.is_empty(), "{body}");
            assert!(parse(body)[0].wide);
        }
        // The portal with a similar name is open to every app and is not the same thing.
        let (wide, narrow) = said("[Session Bus Policy]\norg.freedesktop.portal.Flatpak=talk\n");
        assert!(wide.is_empty());
        assert_eq!(narrow.len(), 1);
    }

    #[test]
    fn wildcard_names_are_broad_access() {
        for (policy, expect) in [
            ("*=talk", "Talk to every service on the desktop bus"),
            ("org.kde.*=talk", "Talk to every service on the desktop bus whose name starts with org.kde."),
            ("org.kde.*=own", "Take the name of every service on the desktop bus whose name starts with org.kde."),
        ] {
            let (wide, _) = said(&format!("[Session Bus Policy]\n{policy}\n"));
            assert_eq!(wide, vec![expect], "{policy}");
        }
    }

    #[test]
    fn owning_and_seeing_a_name_are_listed() {
        let (_, narrow) = said("[Session Bus Policy]\norg.example.A=own\norg.example.B=see\n");
        assert_eq!(
            narrow,
            vec![
                "Take the name of 1 other service on the desktop bus: org.example.A",
                "See 1 other service on the desktop bus: org.example.B"
            ]
        );
    }

    #[test]
    fn a_hidden_name_alone_is_no_access() {
        assert_eq!(said("[Session Bus Policy]\norg.example.Hidden=none\n"), (vec![], vec![]));
    }

    #[test]
    fn the_session_folder_is_broad_access() {
        let (wide, _) = said("[Context]\nfilesystems=xdg-run/pipewire-0:ro;\n");
        assert_eq!(wide.len(), 1);
        assert!(wide[0].starts_with("Read pipewire-0 in your session folder"));
    }

    #[test]
    fn every_documented_permission_has_plain_words() {
        let documented = [
            ("shared", "network ipc"),
            ("sockets", "x11 wayland fallback-x11 pulseaudio session-bus system-bus ssh-auth pcsc cups gpg-agent inherit-wayland-socket"),
            ("devices", "dri input usb kvm all shm"),
            ("features", "devel multiarch bluetooth canbus per-app-dev-shm"),
            ("filesystems", "home home/a host host-os host-etc host-root xdg-desktop xdg-documents xdg-download xdg-music xdg-pictures xdg-public-share xdg-videos xdg-templates xdg-documents/a xdg-cache xdg-config xdg-data xdg-cache/a xdg-config/a xdg-data/a xdg-run/a /a ~/a ~ home:ro home:rw ~/a:create"),
        ];
        for (key, names) in documented {
            for name in names.split_whitespace() {
                let (wide, narrow) = said(&format!("[Context]\n{key}={name};\n"));
                assert_eq!(wide.len() + narrow.len(), 1, "{name}");
                assert!(!wide.iter().chain(&narrow).any(|s| s.contains("no plain words")), "{name}");
            }
        }
    }

    #[test]
    fn a_permission_without_plain_words_is_still_shown() {
        for body in [
            "[Context]\nsockets=brand-new;\n",
            "[Context]\nfilesystems=xdg-run;\n",
            "[Context]\nnew-key=1\n",
            "[Policy background]\nautostart=yes\n",
            "[Session Bus Policy]\norg.example.A=everything\n",
        ] {
            let (wide, _) = said(body);
            assert_eq!(wide.len(), 1, "{body}");
            assert!(wide[0].contains("no plain words"), "{body}");
        }
    }

    #[test]
    fn other_permission_classes_are_listed() {
        for body in ["[Context]\npersistent=.myapp;\n", "[USB Devices]\nenumerable-devices=all;\n"] {
            let (wide, narrow) = said(body);
            assert_eq!(wide.len() + narrow.len(), 1, "{body}");
        }
        let (_, narrow) = said("[Context]\npersistent=.;\n");
        assert_eq!(narrow, vec!["Keep its own private home folder, apart from yours"]);
    }

    #[test]
    fn conditional_permissions_are_listed_and_a_never_true_one_is_not() {
        let (wide, narrow) = said("[Context]\nsockets=wayland;if:x11:!has-wayland;if:pcsc:false;\n");
        assert_eq!(narrow, vec!["Show windows on your screen"]);
        assert_eq!(wide.len(), 1);
        assert!(wide[0].ends_with("(only in some sessions)"));
    }

    #[test]
    fn parts_that_grant_nothing_are_no_access() {
        let body = "[Application]\nname=org.x.Y\nruntime=org.x.Platform/x86_64/1\n\n[Context]\nsockets=!x11;\nunset-environment=FOO;\n\n[Environment]\nA=b\n\n[Extension org.x.Y.Plugin]\ndirectory=p\n\n[X-DConf]\nmigrate-path=/a/\n";
        assert_eq!(said(body), (vec![], vec![]));
    }

    #[test]
    fn an_unreadable_permission_list_is_not_no_access() {
        let (wide, narrow) = said("sockets=x11\n");
        assert!(narrow.is_empty());
        assert_eq!(wide.len(), 1);
        assert!(wide[0].contains("unknown"));
    }

    #[test]
    fn a_mix_lists_everything_wide_first() {
        let body = "[Context]\nshared=network;\nsockets=session-bus;system-bus;wayland;\nfilesystems=home;xdg-data/x;\ndevices=dri;\n[Session Bus Policy]\norg.freedesktop.Flatpak=talk\n[System Bus Policy]\norg.freedesktop.UPower=talk\n";
        let r = parse(body);
        let first_narrow = r.iter().position(|x| !x.wide).unwrap();
        assert!(r[..first_narrow].iter().all(|x| x.wide));
        assert!(r[first_narrow..].iter().all(|x| !x.wide));
        let t: Vec<&str> = r.iter().map(|x| x.text.as_str()).collect();
        for s in [
            "Talk to every program and service on the desktop bus, with no filter",
            "Talk to every service on the system bus, with no filter",
            "Read and change your whole home folder",
            "Start programs outside its sandbox, by talking to Flatpak itself (org.freedesktop.Flatpak)",
            "Connect to the internet",
            "Use the graphics card",
            "Talk to 1 other service on the system bus: org.freedesktop.UPower",
        ] {
            assert!(t.contains(&s), "{s}");
        }
        assert!(!t.contains(&NO_FILES));
    }

    #[test]
    fn negated_sockets_are_skipped() {
        let (wide, _) = said("[Context]\nsockets=!x11;x11;\n");
        assert_eq!(wide.iter().filter(|s| s.contains("X11")).count(), 1);
    }
}
