// arka-oobe — ArkaOS first-run setup.
// Runs unprivileged inside a `cage` kiosk compositor at first boot (see the
// Containerfile). Creates the account through a tight sudo helper, then
// reboots into the desktop. Writes the same /var/lib/arkaos-firstboot-done
// flag the TUI fallback uses, so only one runs.
//
// Shape: "hello world" decoding from noise, a light/dark choice, then only what is
// needed to start (name, password, how to sign in), a live privacy check read
// from arkad, and finally "hello <name>". No online account, no ads, no
// second setup.
//
// ARKA_OOBE_PREVIEW=<page> opens it windowed at a page for design review
// (hello, look, accent, name, password, computer, zone, signin, privacy, wheel, working, bye) and never
// creates an account or reboots. Setup opens in the dark look so the first
// screens are not a full-brightness white panel in a dim room (reported on real
// hardware); ARKA_OOBE_THEME=light previews the light look.
// ARKA_OOBE_ACCENT=blue (preview only) starts the preview with the Blue accent chosen.
// ARKA_OOBE_SHOT=<file.png> (preview only) renders the window to a PNG and
// quits.

use arka_shell_common::{BrowserSandbox, DnsStatus, SandboxStatus};
use gtk4::cairo;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use adw::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

mod motion;
mod ridge;
mod tutorial;

const APP_ID: &str = "org.arka.oobe";

thread_local! {
    /// How much bigger than the 1280x800 design every size is drawn on this screen, set once at
    /// start by `scale_for`. 1.0 on small screens, about 1.3 on a 1920x1080 laptop.
    static SCALE: Cell<f64> = const { Cell::new(1.0) };
}

/// A design size in pixels, scaled to this screen.
fn sp(px: i32) -> i32 {
    SCALE.with(|s| (px as f64 * s.get()).round() as i32)
}

/// The scale for a screen of `w` x `h` logical pixels. The setup was drawn for 1280x800; on a
/// bigger screen it grows with whichever side has less room, up to 1.5x, in steps of 0.05.
fn scale_for(w: i32, h: i32) -> f64 {
    let s = (w as f64 / 1280.0).min(h as f64 / 820.0).clamp(1.0, 1.5);
    (s * 20.0).round() / 20.0
}

/// Every `NNpx` size of 3px or more in a style sheet, multiplied by `s`. Hairlines stay as they are.
fn scale_css(css: &str, s: f64) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(i) = rest.find("px") {
        let head = &rest[..i];
        let start = head.len() - head.bytes().rev().take_while(|b| b.is_ascii_digit() || *b == b'.').count();
        let num = &head[start..];
        out.push_str(&head[..start]);
        match num.parse::<f64>() {
            Ok(v) if v >= 3.0 => out.push_str(&format!("{}", (v * s).round())),
            _ => out.push_str(num),
        }
        out.push_str("px");
        rest = &rest[i + 2..];
    }
    out.push_str(rest);
    out
}

fn main() {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(build_ui);
    std::process::exit(app.run().value());
}

// ── account creation ──────────────────────────────────────────────────────────

// Privileged account creation is delegated to /usr/libexec/arkaos-oobe-apply
// via a tight NOPASSWD sudo rule (see Containerfile). arka-oobe itself runs
// UNPRIVILEGED inside the arkasetup login session, so it must not touch /etc or
// run useradd directly. The password is passed on stdin, never in argv.
// `dev` is the optional version control from Advanced options: the tools
// ("vara", "git" or "vara,git") plus the name and email for commits. `zone` is the time
// zone the user picked, a tz database name such as Europe/Berlin. `accent` is "green" or "blue".
fn create_account(user: &str, pass: &str, autologin: bool, dark: bool, host: &str,
                  dev: Option<(String, String, String)>, zone: &str, accent: &str) -> Result<(), String> {
    use std::io::Write;
    let mut args = vec![
        "-n".to_string(),
        "/usr/libexec/arkaos-oobe-apply".to_string(),
        user.to_string(),
        if autologin { "1" } else { "0" }.to_string(),
        if dark { "dark" } else { "light" }.to_string(),
        host.to_string(),
    ];
    // The helper reads the version control as three arguments, then the time zone, so with
    // no version control they are passed empty.
    match dev {
        Some((tools, name, email)) => args.extend([tools, name, email]),
        None => args.extend([String::new(), String::new(), String::new()]),
    }
    args.push(zone.to_string());
    args.push(accent.to_string());
    let mut child = std::process::Command::new("sudo")
        .args(&args)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("sudo arkaos-oobe-apply: {e}"))?;
    child
        .stdin
        .take()
        .ok_or("apply: no stdin")?
        .write_all(format!("{pass}\n").as_bytes())
        .map_err(|e| format!("apply write: {e}"))?;
    let st = child.wait().map_err(|e| format!("apply wait: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("account setup failed ({st})"))
    }
}

fn valid_username(u: &str) -> bool {
    let mut c = u.chars();
    match c.next() {
        Some(f) if f.is_ascii_lowercase() => {}
        _ => return false,
    }
    u.len() <= 31
        && u.chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-')
}

/// A computer name: letters, numbers and hyphens, starting with a letter, up to 30 characters.
/// The same rule arkaos-oobe-apply enforces.
fn valid_hostname(h: &str) -> bool {
    let b = h.as_bytes();
    !b.is_empty()
        && b.len() <= 30
        && b[0].is_ascii_lowercase()
        && b[b.len() - 1] != b'-'
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// A time zone name as the tz database spells it: one to three parts of letters, digits, `_`,
/// `+` and `-`, joined by `/` (Europe/Berlin, America/Argentina/Buenos_Aires, Etc/GMT+5).
/// The same rule arkaos-oobe-apply enforces, which also checks the zone file exists.
fn valid_zone(z: &str) -> bool {
    let parts: Vec<&str> = z.split('/').collect();
    (1..=3).contains(&parts.len())
        && parts.iter().all(|p| {
            !p.is_empty() && p.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'+' || c == b'-')
        })
}

/// The zone names in the tz database's own table (the third column of zone1970.tab), plus UTC,
/// sorted. Falls back to UTC alone if the table cannot be read.
fn parse_zone_table(table: &str) -> Vec<String> {
    let mut zones: Vec<String> = table
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split('\t').nth(2))
        .map(|z| z.trim().to_string())
        .filter(|z| valid_zone(z))
        .collect();
    zones.push("UTC".to_string());
    zones.sort();
    zones.dedup();
    zones
}

/// The first widget of type `T` inside `w`, depth first. For reaching parts GTK builds itself.
fn descendant<T: IsA<gtk4::Widget>>(w: &gtk4::Widget) -> Option<T> {
    let mut child = w.first_child();
    while let Some(c) = child {
        if let Ok(t) = c.clone().downcast::<T>() { return Some(t); }
        if let Some(t) = descendant::<T>(&c) { return Some(t); }
        child = c.next_sibling();
    }
    None
}

fn load_zones() -> Vec<String> {
    let table = std::fs::read_to_string("/usr/share/zoneinfo/zone1970.tab").unwrap_or_default();
    parse_zone_table(&table)
}

/// What the clock reads in a zone right now, for the line under the list. Asks `date`, so
/// the answer comes from the same tz database the system will use. Nothing leaves the machine.
fn local_time_in(zone: &str) -> Option<String> {
    if !valid_zone(zone) { return None; }
    let out = std::process::Command::new("date")
        .env("TZ", zone)
        .arg("+%a %-d %b, %H:%M")
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

// ── live privacy state (read-only, from arkad over the system bus) ────────────

/// One control's state as arkad reports it: Some(true) on, Some(false) off,
/// None while arkad is still starting or didn't answer.
type Reading = Option<bool>;

struct Privacy {
    dns: Reading,
    mac: Reading,
    hostname: Reading,
    ipv6: Reading,
    sandbox: Reading,
    firewall: Reading,
}

fn fresh_privacy_check(last: u64, now: u64) -> bool {
    last != 0 && now.checked_sub(last).is_some_and(|age| age < 90)
}

async fn read_privacy() -> Option<Privacy> {
    let bus = gio::bus_get_future(gio::BusType::System).await.ok()?;
    let reply = bus
        .call_future(
            Some("org.arka.arkad"),
            "/org/arka/arkad",
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some(&("org.arka.arkad",).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            3000,
        )
        .await
        .ok()?;
    let dict = glib::VariantDict::new(Some(&reply.child_value(0)));
    let last = dict.lookup::<u64>("LastCheck").ok().flatten()?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    if !fresh_privacy_check(last, now) { return None; }
    let s = |k: &str| dict.lookup::<String>(k).ok().flatten();
    let b = |k: &str| dict.lookup::<bool>(k).ok().flatten();
    // Same health rules arkad itself uses (arkad/src/state.rs).
    let dns = s("DnsStatus").map(DnsStatus::from).and_then(|d| match d {
        DnsStatus::Unknown(_) => None,
        d => Some(d.is_encrypted()),
    });
    let sandbox = match (s("SandboxStatus").map(SandboxStatus::from), s("BrowserSandbox").map(BrowserSandbox::from)) {
        (Some(SandboxStatus::Unknown(_)), _) | (_, Some(BrowserSandbox::Unknown(_))) | (None, _) | (_, None) => None,
        (Some(st), Some(br)) => Some(st.is_active() && br.is_isolated()),
    };
    Some(Privacy { dns, mac: b("MacRandomization"), hostname: b("HostnamePrivacy"), ipv6: b("Ipv6Privacy"), sandbox, firewall: b("Firewall") })
}

// ── look ──────────────────────────────────────────────────────────────────────

// Editorial and quiet: flat canvas, serif headings, one solid action colour.
// No cards, gradients, glows or blurred shapes. Every colour used is set here
// (both looks), so nothing from the host theme can leak through.
fn css(dark: bool) -> String {
    let (bg, fg, muted, faint, line, hover, pfg, phover, off) = if dark {
        ("#101114", "#f1f1f1", "#a6a6a6", "#8c8c8c", "#3b3e45", "#1c1e22", "#101114", "#d6d6d6", "#3b3e45")
    } else {
        // A soft paper white instead of #ffffff: pure white at full brightness was
        // painful on real hardware. Text keeps at least 4.5:1 contrast.
        ("#f3f2ee", "#111111", "#5c5c5c", "#6b6b6b", "#d0cfca", "#e8e7e3", "#f3f2ee", "#2b2b2b", "#d6d5d0")
    };
    // The line under an input or dropdown is a control, so it needs 3:1 against the page (WCAG 1.4.11);
    // `line` is the quiet divider colour and is only used where nothing is being clicked or typed.
    let fieldline = if dark { "#6b6f78" } else { "#7a7a74" };
    format!(
        "
window, stack, .oobe-root, .oobe-page {{ background-color: {bg}; color: {fg}; }}
* {{ font-family: 'Inter', 'Noto Sans', sans-serif; }}

.oobe-type {{ font-family: 'JetBrains Mono', 'Noto Sans Mono', monospace; font-size: 64px; font-weight: 400; color: {fg}; }}
.oobe-fade {{ opacity: 0; transition: opacity 700ms ease-out; }}
.oobe-fade.in {{ opacity: 1; }}
.oobe-hint {{ font-size: 15px; color: {faint}; }}
.oobe-mono {{ font-family: 'JetBrains Mono', 'Noto Sans Mono', monospace; font-size: 12px; color: {faint}; }}

.oobe-brand {{ font-size: 17px; font-weight: 600; color: {fg}; }}
.oobe-step {{ font-size: 15px; color: {muted}; }}

.oobe-title {{ font-family: 'Noto Serif', serif; font-size: 44px; font-weight: 500; color: {fg}; }}
.oobe-sub {{ font-size: 17px; color: {muted}; }}
.oobe-note {{ font-size: 14px; color: {faint}; }}
.oobe-tstep {{ font-size: 16px; color: {faint}; }}
.oobe-tstep.now {{ color: {fg}; font-weight: 600; }}
.oobe-tstep.done {{ color: {muted}; }}
.oobe-err {{ font-size: 14px; color: {err}; }}

entry.oobe-field, passwordentry.oobe-field {{
  background: none; background-color: transparent; color: {fg};
  border: none; border-bottom: 1.5px solid {fieldline}; border-radius: 0;
  box-shadow: none; outline: none; font-size: 24px; min-height: 54px; padding: 0 2px;
}}
entry.oobe-field:focus-within, passwordentry.oobe-field:focus-within {{
  border-bottom: 1.5px solid {fg}; box-shadow: none; outline: none;
}}
entry.oobe-field text, passwordentry.oobe-field text {{ background: none; color: {fg}; caret-color: {fg}; }}
entry.oobe-field text placeholder, passwordentry.oobe-field text placeholder {{ color: {faint}; opacity: 1; }}
passwordentry.oobe-field image {{ color: {faint}; }}
dropdown.oobe-field > button {{
  background: none; background-color: transparent; color: {fg};
  border: none; border-bottom: 1.5px solid {fieldline}; border-radius: 0;
  box-shadow: none; outline: none; min-height: 54px; padding: 0 2px;
}}
dropdown.oobe-field > button:hover, dropdown.oobe-field > button:focus-visible, dropdown.oobe-field > button:checked {{
  background: none; background-color: transparent; border-bottom: 1.5px solid {fg}; box-shadow: none; outline: none;
}}
dropdown.oobe-field > button label {{ font-size: 24px; font-weight: 400; color: {fg}; }}
dropdown.oobe-field > button image {{ color: {faint}; }}

button.oobe-primary {{
  background: none; background-color: {fg}; color: {pfg};
  border: none; border-radius: 999px; box-shadow: none;
  min-height: 50px; padding: 0 30px; font-size: 16px; font-weight: 600;
}}
button.oobe-primary:hover {{ background-color: {phover}; }}
button.oobe-primary:disabled {{ background-color: {off}; color: {pfg}; }}
button.oobe-back {{
  background: none; background-color: transparent; color: {fg};
  border: none; box-shadow: none; min-height: 50px; padding: 0 16px; font-size: 16px; border-radius: 999px;
}}
button.oobe-back:hover {{ background-color: {hover}; }}

button.oobe-tile {{
  background: none; background-color: transparent; border-radius: 16px; padding: 10px;
  border: 1.5px solid {line}; box-shadow: none; color: {fg};
}}
button.oobe-tile:hover {{ background-color: {hover}; }}
button.oobe-tile:checked {{ background-color: transparent; border: 2px solid {fg}; }}
button.oobe-tile:focus-visible {{ outline: 2px solid {faint}; outline-offset: 2px; }}
.oobe-tile-name {{ font-size: 16px; font-weight: 600; color: {fg}; }}

checkbutton.oobe-choice {{ padding: 14px 0; color: {fg}; }}
checkbutton.oobe-choice radio {{
  background: none; background-color: {bg}; border: 1.5px solid {faint};
  min-width: 18px; min-height: 18px; box-shadow: none; color: {pfg};
}}
checkbutton.oobe-choice radio:checked {{ background-color: {fg}; border-color: {fg}; }}
/* Keyboard focus: no coloured pill round the row; a quiet ring on the dot, like the tiles. */
checkbutton.oobe-choice:focus-visible, checkbutton.oobe-choice:focus {{ outline: none; box-shadow: none; }}
checkbutton.oobe-choice:focus-visible radio {{ outline: 2px solid {faint}; outline-offset: 3px; }}
.oobe-choice-title {{ font-size: 18px; font-weight: 600; color: {fg}; }}
expander.oobe-adv title {{ font-size: 15px; color: {muted}; min-height: 32px; padding: 4px 0; }}
expander.oobe-adv arrow {{ color: {muted}; }}
checkbutton.oobe-tool {{ padding: 8px 0; color: {fg}; }}
checkbutton.oobe-tool check {{
  background: none; background-color: {bg}; border: 1.5px solid {faint}; border-radius: 4px;
  min-width: 18px; min-height: 18px; box-shadow: none; color: {pfg};
}}
checkbutton.oobe-tool check:checked {{ background-color: {fg}; border-color: {fg}; }}
entry.oobe-field.small {{ font-size: 18px; min-height: 44px; }}
entry.oobe-field image, passwordentry.oobe-field image {{ -gtk-icon-size: 18px; }}
.oobe-choice-sub {{ font-size: 15px; color: {muted}; }}

.oobe-dot {{ min-width: 9px; min-height: 9px; border-radius: 5px; background-color: {line}; }}
.oobe-dot.ok {{ background-color: #12a06e; }}
.oobe-dot.warn {{ background-color: #d97706; }}
.oobe-row-title {{ font-size: 17px; font-weight: 600; color: {fg}; }}
.oobe-row-sub {{ font-size: 15px; color: {muted}; }}
.oobe-row-state {{ font-size: 14px; font-weight: 600; color: {ok}; }}
.oobe-row-state.off {{ color: {faint}; }}
.oobe-row-state.warn {{ color: {warn}; }}
.oobe-row-act {{ font-size: 14px; color: {warn}; }}
button.oobe-back:disabled {{ color: {faint}; opacity: 0.5; }}
",
        err = if dark { "#ff8a80" } else { "#b42318" },
        ok = if dark { "#3ddc97" } else { "#007c3d" },
        warn = if dark { "#fbbf5c" } else { "#b45309" },
    )
}

fn label(text: &str, class: &str) -> gtk4::Label {
    let l = gtk4::Label::new(Some(text));
    l.add_css_class(class);
    l.set_xalign(0.0);
    l.set_halign(gtk4::Align::Start);
    l.set_wrap(true);
    l
}

/// A setup page: title, subtitle, then `body`, in a column at most 640px wide
/// (scaled to the screen), centred on the screen both ways. It scrolls when the
/// screen is short or text is enlarged, so nothing ever ends up out of reach.
fn page(title: &gtk4::Label, sub: &gtk4::Label, body: &impl IsA<gtk4::Widget>) -> gtk4::ScrolledWindow {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    col.add_css_class("oobe-page");
    sub.set_margin_top(sp(14));
    body.as_ref().set_margin_top(sp(40));
    col.append(title);
    col.append(sub);
    col.append(body);
    let clamp = adw::Clamp::builder()
        .maximum_size(sp(640))
        .tightening_threshold(sp(520))
        .child(&col)
        // Centred in the space between the header and the buttons. On a big screen a column
        // anchored to the top left most of the screen empty below it (reported on a 1080p laptop).
        .valign(gtk4::Align::Center)
        .margin_start(sp(24))
        .margin_end(sp(24))
        .margin_top(sp(24))
        .margin_bottom(sp(24))
        .build();
    gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&clamp)
        .build()
}

/// Reveals `text` in `l` as if decrypting it: every letter starts as
/// scrambled characters in faint Arka green, then locks into place left to
/// right. Monospace keeps the width steady while the glyphs churn.
fn decode_out(l: &gtk4::Label, text: &str, done: impl Fn() + 'static) {
    const NOISE: &[char] = &[
        'a', 'e', 'k', 'r', 'x', 'z', 'q', 'v', '0', '1', '3', '7', '8', '#', '%', '*', '+', '=', '/', '<', '>', '&',
    ];
    const TICK: u64 = 45; // ms between glyph changes
    const LEAD: u64 = 380; // scramble alone before the first letter locks
    const STEP: u64 = 95; // gap between letters locking
    let chars: Vec<char> = text.chars().collect();
    let started = std::time::Instant::now();
    let l = l.clone();
    glib::timeout_add_local(Duration::from_millis(TICK), move || {
        let t = started.elapsed().as_millis() as u64;
        let mut markup = String::new();
        let mut locked = 0;
        for (i, &c) in chars.iter().enumerate() {
            if c == ' ' || t >= LEAD + i as u64 * STEP {
                markup.push_str(&glib::markup_escape_text(&c.to_string()));
                locked += 1;
            } else {
                let n = NOISE[glib::random_int_range(0, NOISE.len() as i32) as usize];
                markup.push_str(&format!(
                    "<span foreground=\"#4db491\" fgalpha=\"60%\">{}</span>",
                    glib::markup_escape_text(&n.to_string())
                ));
            }
        }
        l.set_markup(&markup);
        if locked == chars.len() {
            done();
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}

/// The large monospace line the opening and closing messages decode into.
fn typed_line() -> (gtk4::Box, gtk4::Label) {
    let l = gtk4::Label::new(None);
    l.add_css_class("oobe-type");
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    row.set_halign(gtk4::Align::Center);
    row.append(&l);
    (row, l)
}

fn rounded(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    use std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

/// Small desktop mock-up for the light/dark tiles.
fn draw_mock(cr: &cairo::Context, w: f64, h: f64, dark: bool) {
    let rgb = |cr: &cairo::Context, c: u32| {
        cr.set_source_rgb(((c >> 16) & 255) as f64 / 255.0, ((c >> 8) & 255) as f64 / 255.0, (c & 255) as f64 / 255.0)
    };
    let (desk, bar, win, head, text, dock) = if dark {
        (0x16181d, 0x0d0e11, 0x23262d, 0x2c3038, 0x5a606b, 0x2c3038)
    } else {
        (0xe9edf2, 0xf9fafb, 0xffffff, 0xf1f3f6, 0xcdd3db, 0xffffff)
    };
    rounded(cr, 0.0, 0.0, w, h, 10.0);
    rgb(cr, desk);
    let _ = cr.fill();
    cr.rectangle(0.0, 0.0, w, 14.0);
    rgb(cr, bar);
    let _ = cr.fill();
    let (wx, wy, ww, wh) = (w * 0.14, 30.0, w * 0.72, h - 72.0);
    rounded(cr, wx, wy, ww, wh, 6.0);
    rgb(cr, win);
    let _ = cr.fill();
    cr.rectangle(wx, wy + 6.0, ww, 12.0);
    rounded(cr, wx, wy, ww, 18.0, 6.0);
    rgb(cr, head);
    let _ = cr.fill();
    for (i, f) in [0.62, 0.48, 0.55].iter().enumerate() {
        rounded(cr, wx + 14.0, wy + 32.0 + i as f64 * 14.0, ww * f, 6.0, 3.0);
        rgb(cr, text);
        let _ = cr.fill();
    }
    rounded(cr, wx + 14.0, wy + wh - 26.0, 46.0, 14.0, 7.0);
    cr.set_source_rgb(0.302, 0.706, 0.569);
    let _ = cr.fill();
    rounded(cr, w * 0.32, h - 26.0, w * 0.36, 16.0, 8.0);
    rgb(cr, dock);
    let _ = cr.fill();
}

// ── UI ────────────────────────────────────────────────────────────────────────

fn build_ui(app: &adw::Application) {
    let preview = std::env::var("ARKA_OOBE_PREVIEW").ok();
    // Open dark: the first screens ("hello world", the look choice) come before
    // anyone can pick a look, so they must not glare. Choosing Light is one tap.
    let dark = Rc::new(Cell::new(std::env::var("ARKA_OOBE_THEME").as_deref() != Ok("light")));

    // Size everything for this screen before any widget is made. A preview with ARKA_OOBE_SIZE
    // is sized for that window instead.
    let screen = std::env::var("ARKA_OOBE_SIZE").ok().and_then(|v| {
        let (w, h) = v.split_once('x')?;
        Some((w.parse().ok()?, h.parse().ok()?))
    }).or_else(|| {
        let monitors = gtk4::gdk::Display::default()?.monitors();
        let monitor = monitors.item(0)?.downcast::<gtk4::gdk::Monitor>().ok()?;
        let g = monitor.geometry();
        Some((g.width(), g.height()))
    });
    if let Some((w, h)) = screen {
        SCALE.with(|s| s.set(scale_for(w, h)));
    }

    let provider = gtk4::CssProvider::new();
    gtk4::style_context_add_provider_for_display(
        &gtk4::gdk::Display::default().expect("display"),
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_USER,
    );
    let set_look: Rc<dyn Fn(bool)> = {
        let (provider, dark) = (provider.clone(), dark.clone());
        Rc::new(move |d: bool| {
            dark.set(d);
            adw::StyleManager::default().set_color_scheme(if d {
                adw::ColorScheme::ForceDark
            } else {
                adw::ColorScheme::ForceLight
            });
            provider.load_from_data(&scale_css(&css(d), SCALE.with(Cell::get)));
        })
    };
    set_look(dark.get());

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("ArkaOS Setup")
        .default_width(1280)
        .default_height(800)
        .build();
    if let Some((w, h)) = std::env::var("ARKA_OOBE_SIZE").ok().and_then(|v| {
        let (w, h) = v.split_once('x')?;
        Some((w.parse().ok()?, h.parse().ok()?))
    }) {
        window.set_default_size(w, h);
    }
    if preview.is_none() {
        window.fullscreen();
    }

    let root = gtk4::Stack::new();
    root.add_css_class("oobe-root");
    root.set_transition_type(gtk4::StackTransitionType::Crossfade);
    root.set_transition_duration(600);

    // ── opening: "hello world" typed out ──────────────────────────────────
    let (hello_row, hello_lbl) = typed_line();
    let hint = gtk4::Label::new(Some("Press any key or click to begin"));
    hint.add_css_class("oobe-hint");
    hint.add_css_class("oobe-fade");
    let hello_box = gtk4::Box::new(gtk4::Orientation::Vertical, sp(40));
    hello_box.set_valign(gtk4::Align::Center);
    hello_box.set_halign(gtk4::Align::Center);
    hello_box.append(&hello_row);
    hello_box.append(&hint);
    hello_box.set_vexpand(true);
    let stack_note = gtk4::Label::new(Some("rust · gtk4 · bootc"));
    stack_note.add_css_class("oobe-mono");
    stack_note.set_margin_bottom(sp(32));
    let hello_page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    hello_page.append(&hello_box);
    hello_page.append(&stack_note);
    root.add_named(&hello_page, Some("hello"));

    // ── closing: "hello <name>" ───────────────────────────────────────────
    let (bye_row, bye_lbl) = typed_line();
    let bye_sub = gtk4::Label::new(Some("Restarting into your desktop…"));
    bye_sub.add_css_class("oobe-hint");
    bye_sub.add_css_class("oobe-fade");
    let bye_box = gtk4::Box::new(gtk4::Orientation::Vertical, sp(40));
    bye_box.set_valign(gtk4::Align::Center);
    bye_box.set_halign(gtk4::Align::Center);
    bye_box.append(&bye_row);
    bye_box.append(&bye_sub);
    root.add_named(&bye_box, Some("bye"));

    // ── setup frame: brand + progress / pages / actions ───────────────────
    let frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    frame.add_css_class("oobe-page");

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, sp(10));
    top.set_margin_top(sp(36));
    top.set_margin_start(sp(44));
    top.set_margin_end(sp(44));
    // The ArkaOS logo, green or blue to follow the accent (logo.png and logo-blue.png are the same
    // artwork as the start button). If the pictures cannot be decoded, the old drawn outline
    // triangle stands in for them.
    let load_logo = |bytes: &'static [u8]| gtk4::gdk::Texture::from_bytes(&glib::Bytes::from_static(bytes)).ok();
    let green_logo = load_logo(include_bytes!("logo.png"));
    let blue_logo = load_logo(include_bytes!("logo-blue.png"));
    let mark_img: Option<gtk4::Image> = green_logo.as_ref().map(|tex| {
        let img = gtk4::Image::from_paintable(Some(tex));
        img.set_pixel_size(sp(34));
        img.set_valign(gtk4::Align::Center);
        img
    });
    let mark: gtk4::Widget = match &mark_img {
        Some(img) => img.clone().upcast(),
        None => {
            let area = gtk4::DrawingArea::new();
            area.set_size_request(sp(24), sp(24));
            area.set_valign(gtk4::Align::Center);
            area.set_draw_func(|_, cr, w, h| {
                let (w, h) = (w as f64, h as f64);
                cr.set_source_rgb(0.302, 0.706, 0.569);
                cr.set_line_width(1.8);
                cr.set_line_join(cairo::LineJoin::Round);
                cr.move_to(w / 2.0, 1.5);
                cr.line_to(w - 1.5, h - 2.5);
                cr.line_to(1.5, h - 2.5);
                cr.close_path();
                let _ = cr.stroke();
            });
            area.upcast()
        }
    };
    let brand = gtk4::Label::new(Some("ArkaOS Setup"));
    brand.add_css_class("oobe-brand");
    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let ridge = ridge::Ridge::new(dark.clone());
    top.append(&mark);
    top.append(&brand);
    let step_lbl = gtk4::Label::new(None);
    step_lbl.add_css_class("oobe-step");
    top.append(&spacer);
    top.append(&step_lbl);

    let pages = gtk4::Stack::new();
    // Pages change through motion.rs (fade out, then build in), not a slide.
    pages.set_transition_type(gtk4::StackTransitionType::None);
    pages.set_vexpand(true);

    // look
    let tile = |name: &str, d: bool| -> gtk4::ToggleButton {
        let area = gtk4::DrawingArea::new();
        area.set_size_request(sp(280), sp(170));
        area.set_draw_func(move |_, cr, w, h| draw_mock(cr, w as f64, h as f64, d));
        let n = label(name, "oobe-tile-name");
        n.set_margin_top(sp(12));
        n.set_margin_start(sp(4));
        n.set_margin_bottom(sp(4));
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        col.append(&area);
        col.append(&n);
        let b = gtk4::ToggleButton::new();
        b.add_css_class("oobe-tile");
        b.set_child(Some(&col));
        b
    };
    let light_tile = tile("Light", false);
    let dark_tile = tile("Dark", true);
    dark_tile.set_group(Some(&light_tile));
    if dark.get() { dark_tile.set_active(true) } else { light_tile.set_active(true) }
    for (t, d) in [(&light_tile, false), (&dark_tile, true)] {
        let (set_look, ridge_area) = (set_look.clone(), ridge.area.clone());
        t.connect_toggled(move |b| if b.is_active() { set_look(d); ridge_area.queue_draw(); });
    }
    let look_body = gtk4::Box::new(gtk4::Orientation::Horizontal, sp(20));
    // Keyboard: the arrow keys pick a look, like a radio group, so arrow + Enter
    // chooses what is highlighted. Selection follows the arrow keys only, not
    // focus: when the page first appears GTK puts focus on the first tile
    // (Light), and selecting on focus flipped the whole setup to Light, which
    // undid opening in Dark.
    {
        let keys = gtk4::EventControllerKey::new();
        let (l, d) = (light_tile.clone(), dark_tile.clone());
        keys.connect_key_pressed(move |_, key, _, _| {
            use gtk4::gdk::Key;
            let tile = match key {
                Key::Left | Key::Up => &l,
                Key::Right | Key::Down => &d,
                _ => return glib::Propagation::Proceed,
            };
            tile.grab_focus();
            tile.set_active(true);
            glib::Propagation::Stop
        });
        look_body.add_controller(keys);
    }
    {
        let bp = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 720sp").expect("breakpoint"));
        bp.add_setter(&look_body, "orientation", Some(&gtk4::Orientation::Vertical.to_value()));
        window.add_breakpoint(bp);
    }
    look_body.append(&light_tile);
    look_body.append(&dark_tile);
    pages.add_named(
        &page(&label("Choose your look", "oobe-title"),
              &label("Your desktop starts in this style. You can switch anytime in Settings.", "oobe-sub"), &look_body),
        Some("look"),
    );

    // name
    let name_entry = gtk4::Entry::new();
    name_entry.add_css_class("oobe-field");
    name_entry.set_placeholder_text(Some("username"));
    let name_body = gtk4::Box::new(gtk4::Orientation::Vertical, sp(14));
    name_body.append(&name_entry);
    name_body.append(&label("Lowercase letters and numbers, like alex or ram.", "oobe-note"));
    pages.add_named(
        &page(&label("Choose a username", "oobe-title"),
              &label("It is the name you sign in with.", "oobe-sub"), &name_body),
        Some("name"),
    );

    // password
    let pass_entry = gtk4::PasswordEntry::new();
    pass_entry.add_css_class("oobe-field");
    pass_entry.set_placeholder_text(Some("Password"));
    pass_entry.set_show_peek_icon(true);
    let conf_entry = gtk4::PasswordEntry::new();
    conf_entry.add_css_class("oobe-field");
    conf_entry.set_placeholder_text(Some("Confirm password"));
    conf_entry.set_show_peek_icon(true);
    let pass_body = gtk4::Box::new(gtk4::Orientation::Vertical, sp(18));
    pass_body.append(&pass_entry);
    pass_body.append(&conf_entry);
    pass_body.append(&label("At least 8 characters.", "oobe-note"));
    pages.add_named(
        &page(&label("Choose a password", "oobe-title"),
              &label("You'll use it to sign in and to approve system changes.", "oobe-sub"), &pass_body),
        Some("password"),
    );

    // computer name: keep the shared default or choose one. The line under it shows how the
    // terminal prompt will read.
    let host_keep = gtk4::CheckButton::new();
    host_keep.add_css_class("oobe-choice");
    {
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, sp(4));
        col.set_margin_start(sp(10));
        col.append(&label("Use \u{201c}arka\u{201d}", "oobe-choice-title"));
        col.append(&label("Every ArkaOS computer has this name, so yours doesn't carry your name onto a network.", "oobe-choice-sub"));
        host_keep.set_child(Some(&col));
    }
    let host_own = gtk4::CheckButton::new();
    host_own.add_css_class("oobe-choice");
    {
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, sp(4));
        col.set_margin_start(sp(10));
        col.append(&label("Choose my own", "oobe-choice-title"));
        col.append(&label("Other devices on a network you join can see this name.", "oobe-choice-sub"));
        host_own.set_child(Some(&col));
    }
    host_own.set_group(Some(&host_keep));
    host_keep.set_active(true);
    let host_entry = gtk4::Entry::new();
    host_entry.add_css_class("oobe-field");
    host_entry.set_placeholder_text(Some("computer name"));
    host_entry.set_sensitive(false);
    let host_prompt = label("", "oobe-note");
    host_prompt.set_halign(gtk4::Align::Start);
    let host_name = {
        let (own, entry) = (host_own.clone(), host_entry.clone());
        Rc::new(move || if own.is_active() { entry.text().trim().to_string() } else { "arka".to_string() })
    };
    let host_refresh = {
        let (host_prompt, host_name, name_entry, host_entry, host_own) =
            (host_prompt.clone(), host_name.clone(), name_entry.clone(), host_entry.clone(), host_own.clone());
        Rc::new(move || {
            host_entry.set_sensitive(host_own.is_active());
            let user = name_entry.text();
            let user = if user.is_empty() { "username" } else { user.as_str() };
            let host = host_name();
            host_prompt.set_text(&format!("In a terminal this reads  {user}@{}", if host.is_empty() { "computer" } else { &host }));
        })
    };
    for c in [&host_keep, &host_own] {
        let r = host_refresh.clone();
        c.connect_toggled(move |_| r());
        c.connect_has_focus_notify(|b| if b.has_focus() { b.set_active(true) });
    }
    {
        let r = host_refresh.clone();
        host_entry.connect_changed(move |_| r());
        let r = host_refresh.clone();
        name_entry.connect_changed(move |_| r());
    }
    host_refresh();
    let host_body = gtk4::Box::new(gtk4::Orientation::Vertical, sp(6));
    host_body.append(&host_keep);
    host_body.append(&host_own);
    host_body.append(&host_entry);
    host_body.append(&host_prompt);
    host_body.append(&label("Lowercase letters, numbers and hyphens.", "oobe-note"));
    pages.add_named(
        &page(&label("Name this computer", "oobe-title"),
              &label("It is the name this computer goes by on a network.", "oobe-sub"), &host_body),
        Some("computer"),
    );

    // accent: green (the ArkaOS default) or blue. It colours selections, buttons and the logo on
    // the desktop and can be changed later in Settings; the boot splash stays green either way,
    // because it is drawn before anyone has signed in. The logo in this header follows the choice.
    let swatch = |rgb: (f64, f64, f64)| {
        let area = gtk4::DrawingArea::new();
        area.set_size_request(sp(26), sp(26));
        area.set_valign(gtk4::Align::Center);
        area.set_draw_func(move |_, cr, w, h| {
            cr.set_source_rgb(rgb.0, rgb.1, rgb.2);
            cr.arc(w as f64 / 2.0, h as f64 / 2.0, (w.min(h) as f64) / 2.0 - 1.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        });
        area
    };
    let accent_choice = |title: &str, sub: &str, rgb: (f64, f64, f64)| -> gtk4::CheckButton {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, sp(14));
        row.set_margin_start(sp(10));
        row.append(&swatch(rgb));
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, sp(4));
        col.append(&label(title, "oobe-choice-title"));
        col.append(&label(sub, "oobe-choice-sub"));
        row.append(&col);
        let b = gtk4::CheckButton::new();
        b.add_css_class("oobe-choice");
        b.set_child(Some(&row));
        b
    };
    let accent_green = accent_choice("Green", "The ArkaOS green.", (0.302, 0.706, 0.569));
    let accent_blue = accent_choice("Blue", "The blue of the ArkaOS logo.", (0.31, 0.525, 1.0));
    accent_blue.set_group(Some(&accent_green));
    accent_green.set_active(true);
    for c in [&accent_green, &accent_blue] {
        c.connect_has_focus_notify(|b| if b.has_focus() { b.set_active(true) });
    }
    let accent_name: Rc<dyn Fn() -> &'static str> = {
        let blue = accent_blue.clone();
        Rc::new(move || if blue.is_active() { "blue" } else { "green" })
    };
    if let Some(img) = mark_img.clone() {
        let (green, blue) = (green_logo.clone(), blue_logo.clone());
        accent_blue.connect_toggled(move |b| {
            if let Some(tex) = if b.is_active() { blue.as_ref() } else { green.as_ref() } {
                img.set_paintable(Some(tex));
            }
        });
    }
    // Design review only: ARKA_OOBE_ACCENT=blue starts the preview on Blue.
    if preview.is_some() && std::env::var("ARKA_OOBE_ACCENT").as_deref() == Ok("blue") {
        accent_blue.set_active(true);
    }
    let accent_body = gtk4::Box::new(gtk4::Orientation::Vertical, sp(6));
    accent_body.append(&accent_green);
    accent_body.append(&accent_blue);
    pages.add_named(
        &page(&label("Choose your accent", "oobe-title"),
              &label("The colour of selections, buttons and the logo. You can change it any time in Settings.", "oobe-sub"), &accent_body),
        Some("accent"),
    );

    // time zone: the user's own choice from the tz database's list. Nothing is looked up, so no
    // third party learns where this computer is. UTC is the neutral start, and the line under the
    // list shows what the clock would read, so a wrong pick is easy to see.
    let zones = Rc::new(load_zones());
    let zone_labels: Vec<&str> = zones.iter().map(|z| z.as_str()).collect();
    let zone_drop = gtk4::DropDown::from_strings(&zone_labels);
    zone_drop.set_enable_search(true);
    // Match anywhere in the name, so "Berlin" finds Europe/Berlin (the default only matches the start).
    zone_drop.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
    zone_drop.set_expression(Some(gtk4::PropertyExpression::new(
        gtk4::StringObject::static_type(), None::<gtk4::Expression>, "string")));
    zone_drop.add_css_class("oobe-field");
    if let Some(i) = zones.iter().position(|z| z == "UTC") { zone_drop.set_selected(i as u32); }
    let zone_name: Rc<dyn Fn() -> String> = {
        let (drop, zones) = (zone_drop.clone(), zones.clone());
        Rc::new(move || zones.get(drop.selected() as usize).cloned().unwrap_or_else(|| "UTC".to_string()))
    };
    let zone_clock = label("", "oobe-note");
    zone_clock.set_halign(gtk4::Align::Start);
    let zone_refresh = {
        let (zone_clock, zone_name) = (zone_clock.clone(), zone_name.clone());
        Rc::new(move || {
            zone_clock.set_text(&match local_time_in(&zone_name()) {
                Some(t) => format!("The clock there reads  {t}"),
                None => String::new(),
            });
        })
    };
    {
        let r = zone_refresh.clone();
        zone_drop.connect_selected_notify(move |_| r());
    }
    // Enter in the search box picks the first match, as in any search list (GTK's dropdown ignores it).
    // The list matches anywhere in the name, ignoring case, so the first match is found the same way.
    if let (Some(search), Some(pop)) = (descendant::<gtk4::SearchEntry>(zone_drop.upcast_ref()),
                                        descendant::<gtk4::Popover>(zone_drop.upcast_ref())) {
        let (drop, zones) = (zone_drop.clone(), zones.clone());
        search.connect_activate(move |e| {
            let q = e.text().to_lowercase();
            if let Some(i) = zones.iter().position(|z| z.to_lowercase().contains(q.trim())) {
                drop.set_selected(i as u32);
                pop.popdown();
            }
        });
    }
    zone_refresh();
    let zone_body = gtk4::Box::new(gtk4::Orientation::Vertical, sp(14));
    zone_body.append(&zone_drop);
    zone_body.append(&zone_clock);
    zone_body.append(&label("Type to search, for example Berlin or Kolkata. You can change it later in Settings.", "oobe-note"));
    pages.add_named(
        &page(&label("Choose your time zone", "oobe-title"),
              &label("Your clock and the times on your files follow it. Nothing is looked up: you choose.", "oobe-sub"), &zone_body),
        Some("zone"),
    );

    // sign-in choice
    let choice = |title: &str, sub: &str| -> gtk4::CheckButton {
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, sp(4));
        col.set_margin_start(sp(10));
        col.append(&label(title, "oobe-choice-title"));
        col.append(&label(sub, "oobe-choice-sub"));
        let b = gtk4::CheckButton::new();
        b.add_css_class("oobe-choice");
        b.set_child(Some(&col));
        b
    };
    let ask = choice("Ask for my password",
                     "Anyone who turns on this computer needs your password to reach your desktop.");
    let auto = choice("Sign in automatically",
                      "Faster start-up. Anyone who turns on this computer goes straight to your desktop.");
    auto.set_group(Some(&ask));
    ask.set_active(true);
    for c in [&ask, &auto] {
        c.connect_has_focus_notify(|b| if b.has_focus() { b.set_active(true) });
    }
    let sign_body = gtk4::Box::new(gtk4::Orientation::Vertical, sp(6));
    sign_body.append(&ask);
    sign_body.append(&auto);

    // Advanced options: version control, for people who write code. Folded
    // away by default; nothing is set up unless a tool is ticked.
    let tool = |title: &str, sub: &str| -> gtk4::CheckButton {
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, sp(2));
        col.set_margin_start(sp(10));
        col.append(&label(title, "oobe-choice-title"));
        col.append(&label(sub, "oobe-choice-sub"));
        let b = gtk4::CheckButton::new();
        b.add_css_class("oobe-tool");
        b.set_child(Some(&col));
        b
    };
    let vara_cb = tool("VARA", "Version control with built-in undo and integrity checks.");
    let git_cb = tool("Git", "The most widely used version control system.");
    let commit_name = gtk4::Entry::new();
    commit_name.add_css_class("oobe-field");
    commit_name.add_css_class("small");
    commit_name.set_placeholder_text(Some("Name for your commits"));
    let commit_email = gtk4::Entry::new();
    commit_email.add_css_class("oobe-field");
    commit_email.add_css_class("small");
    commit_email.set_placeholder_text(Some("Email for your commits"));
    for e in [&commit_name, &commit_email] {
        e.set_sensitive(false);
    }
    for cb in [&vara_cb, &git_cb] {
        let (v, g, n, m) = (vara_cb.clone(), git_cb.clone(), commit_name.clone(), commit_email.clone());
        cb.connect_toggled(move |_| {
            let on = v.is_active() || g.is_active();
            n.set_sensitive(on);
            m.set_sensitive(on);
        });
    }
    let adv_body = gtk4::Box::new(gtk4::Orientation::Vertical, sp(8));
    adv_body.set_margin_top(sp(10));
    adv_body.append(&label("Version control, for writing code. Optional.", "oobe-note"));
    adv_body.append(&vara_cb);
    adv_body.append(&git_cb);
    adv_body.append(&commit_name);
    adv_body.append(&commit_email);
    adv_body.append(&label("Saved only on this computer, in VARA's and Git's own settings.", "oobe-note"));
    let adv = gtk4::Expander::new(Some("Advanced options"));
    adv.add_css_class("oobe-adv");
    adv.set_margin_top(sp(22));
    adv.set_child(Some(&adv_body));
    sign_body.append(&adv);
    pages.add_named(
        &page(&label("How should ArkaOS start?", "oobe-title"),
              &label("You can change this later in Settings.", "oobe-sub"), &sign_body),
        Some("signin"),
    );

    // live privacy check
    let priv_rows = gtk4::Box::new(gtk4::Orientation::Vertical, sp(22));
    let priv_note = label("Checking…", "oobe-note");
    priv_note.set_margin_top(sp(30));
    let recheck = gtk4::Button::with_label("Check again");
    recheck.add_css_class("oobe-back");
    recheck.set_halign(gtk4::Align::Start);
    recheck.set_margin_top(sp(10));
    recheck.set_visible(false);
    let priv_body = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    priv_body.append(&priv_rows);
    priv_body.append(&priv_note);
    priv_body.append(&recheck);
    pages.add_named(
        &page(&label("Your privacy settings", "oobe-title"),
              &label("ArkaOS sets these up on its own. Here's how they stand right now.", "oobe-sub"),
              &priv_body),
        Some("privacy"),
    );

    // the format wheel, practised in a window of its own
    let tut_texts = ["Click a file, or right-click it", "Choose Convert with the format wheel", "Pick a format"];
    let tut_labels: Vec<gtk4::Label> = tut_texts
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let l = label(&format!("{}   {}", i + 1, s), "oobe-tstep");
            l.set_wrap(false);
            l
        })
        .collect();
    let tut_retry = gtk4::Button::with_label("Try it again");
    tut_retry.add_css_class("oobe-back");
    tut_retry.set_halign(gtk4::Align::Start);
    tut_retry.set_visible(false);
    let on_stage: Rc<dyn Fn(tutorial::Stage)> = {
        let (labels, retry) = (tut_labels.clone(), tut_retry.clone());
        Rc::new(move |s: tutorial::Stage| {
            let n = s.number() as usize;
            for (i, l) in labels.iter().enumerate() {
                l.remove_css_class("now");
                l.remove_css_class("done");
                if n > labels.len() || i + 1 < n { l.add_css_class("done") } else if i + 1 == n { l.add_css_class("now") }
            }
            retry.set_visible(n > labels.len());
        })
    };
    let (tut_area, tut_reset) = tutorial::build(dark.clone(), on_stage.clone(), SCALE.with(Cell::get));
    on_stage(tutorial::Stage::Click);
    {
        let r = tut_reset.clone();
        tut_retry.connect_clicked(move |_| r());
    }
    let tut_steps = gtk4::Box::new(gtk4::Orientation::Vertical, sp(6));
    for l in &tut_labels {
        tut_steps.append(l);
    }
    let tut_body = gtk4::Box::new(gtk4::Orientation::Vertical, sp(16));
    tut_body.append(&tut_steps);
    tut_body.append(&tut_area);
    tut_body.append(&tut_retry);
    tut_body.append(&label("Practice only. Your own files are never changed. In your files, right-click one and choose Convert with the format wheel.", "oobe-note"));
    pages.add_named(
        &page(&label("Convert with the wheel", "oobe-title"),
              &label("Three moves to change a picture, sound, video or PDF into another format.", "oobe-sub"), &tut_body),
        Some("wheel"),
    );

    // working
    let spinner = gtk4::Spinner::new();
    spinner.set_size_request(sp(28), sp(28));
    spinner.set_halign(gtk4::Align::Start);
    let work_body = gtk4::Box::new(gtk4::Orientation::Vertical, sp(18));
    work_body.append(&spinner);
    pages.add_named(
        &page(&label("Setting things up", "oobe-title"),
              &label("Creating your account. This only takes a moment.", "oobe-sub"), &work_body),
        Some("working"),
    );

    // actions
    let err = label("", "oobe-err");
    err.set_visible(false);
    err.set_valign(gtk4::Align::Center);
    let back = gtk4::Button::with_label("Back");
    back.add_css_class("oobe-back");
    let next = gtk4::Button::with_label("Continue");
    next.add_css_class("oobe-primary");
    let bottom = gtk4::Box::new(gtk4::Orientation::Horizontal, sp(12));
    bottom.set_margin_bottom(sp(6));
    bottom.set_margin_start(sp(44));
    bottom.set_margin_end(sp(44));
    let bspace = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    bspace.set_hexpand(true);
    bottom.append(&err);
    bottom.append(&bspace);
    bottom.append(&back);
    bottom.append(&next);

    frame.append(&top);
    frame.append(&pages);
    frame.append(&bottom);
    frame.append(&ridge.area);
    root.add_named(&frame, Some("setup"));

    // ── navigation ────────────────────────────────────────────────────────
    const ORDER: &[&str] = &["look", "accent", "name", "password", "computer", "zone", "signin", "privacy", "wheel", "working"];
    let cur = Rc::new(Cell::new(0usize));

    // Privacy rows: Checking… while arkad is asked (it may still be starting),
    // then Configured / Needs attention, or Unavailable if it never answers.
    #[derive(Clone, Copy, PartialEq)]
    enum Row { Checking, Configured, Attention, Unavailable }
    let render_privacy = {
        let (rows, note, recheck) = (priv_rows.clone(), priv_note.clone(), recheck.clone());
        move |states: [Row; 6], answered: bool| {
            while let Some(c) = rows.first_child() {
                rows.remove(&c);
            }
            // Each line says what the setting does; only the status column says
            // whether it is in place. "Configured" is not a promise of protection.
            let items: [(&str, &str); 6] = [
                ("Encrypted DNS", "Requires system DNS lookups to be encrypted."),
                ("Private network address", "On Wi-Fi, a made-up hardware address for each network name, the same one each time you return to it. On a cable, a new made-up address each time you connect."),
                ("Computer name", "Keeps the name chosen in setup: \"arka\" unless you picked your own."),
                ("Temporary IPv6 addresses", "Uses temporary IPv6 addresses that change over time."),
                ("Sandboxed browser", "Opens Firefox in a sandbox that sees only your Downloads folder, its own profile folder and files you pick in the file dialog."),
                ("Firewall", "Rejects connections other computers try to open to this one."),
            ];
            for ((t, s), st) in items.into_iter().zip(states) {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, sp(16));
                let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                dot.add_css_class("oobe-dot");
                dot.set_valign(gtk4::Align::Start);
                dot.set_margin_top(sp(8));
                match st {
                    Row::Configured => dot.add_css_class("ok"),
                    Row::Attention => dot.add_css_class("warn"),
                    _ => {}
                }
                let col = gtk4::Box::new(gtk4::Orientation::Vertical, sp(3));
                col.set_hexpand(true);
                col.append(&label(t, "oobe-row-title"));
                col.append(&label(s, "oobe-row-sub"));
                if st == Row::Attention || (st == Row::Unavailable && answered) {
                    col.append(&label("Review it in Privacy settings after setup.", "oobe-row-act"));
                }
                let state = gtk4::Label::new(Some(match st {
                    Row::Checking => "Checking…",
                    Row::Configured => "Configured",
                    Row::Attention => "Needs attention",
                    Row::Unavailable => "Unavailable",
                }));
                state.add_css_class("oobe-row-state");
                match st {
                    Row::Configured => {}
                    Row::Attention => state.add_css_class("warn"),
                    _ => state.add_css_class("off"),
                }
                state.set_valign(gtk4::Align::Start);
                state.set_margin_top(sp(2));
                row.append(&dot);
                row.append(&col);
                row.append(&state);
                rows.append(&row);
            }
            let checking = states.contains(&Row::Checking);
            recheck.set_visible(!checking && states.iter().any(|s| *s != Row::Configured));
            note.set_text(if checking {
                "Checking the ArkaOS privacy service…"
            } else if answered {
                "Checked just now. This shows what ArkaOS has set up, and covers only what's listed here."
            } else {
                "Couldn't read the privacy status. You can finish setup and check Privacy settings afterwards."
            });
        }
    };

    // Keep checks fresh while this page is visible. `gen` cancels an old poll.
    // Unavailable data gets a short initialization grace period.
    let gen = Rc::new(Cell::new(0u32));
    let check_privacy: Rc<dyn Fn()> = {
        let (render, gen, cur) = (render_privacy.clone(), gen.clone(), cur.clone());
        Rc::new(move || {
            let my = gen.get().wrapping_add(1);
            gen.set(my);
            render([Row::Checking; 6], false);
            let (render, gen, cur) = (render.clone(), gen.clone(), cur.clone());
            glib::spawn_future_local(async move {
                const TRIES: u32 = 5;
                let mut attempt = 0u32;
                loop {
                    attempt = attempt.saturating_add(1);
                    let last = attempt >= TRIES;
                    let p = read_privacy().await;
                    if gen.get() != my || ORDER[cur.get()] != "privacy" {
                        return;
                    }
                    let to_row = |r: Reading| match r {
                        Some(true) => Row::Configured,
                        Some(false) => Row::Attention,
                        None if last => Row::Unavailable,
                        None => Row::Checking,
                    };
                    let states = match &p {
                        Some(p) => [to_row(p.dns), to_row(p.mac), to_row(p.hostname), to_row(p.ipv6), to_row(p.sandbox), to_row(p.firewall)],
                        None => [to_row(None); 6],
                    };
                    render(states, p.is_some());
                    glib::timeout_future(Duration::from_secs(2)).await;
                }
            });
        })
    };
    {
        let c = check_privacy.clone();
        recheck.connect_clicked(move |_| c());
    }

    let motion_on = preview.is_none() || std::env::var("ARKA_OOBE_MOTION").is_ok();
    let shown_once = Rc::new(Cell::new(false));
    let show_gen = Rc::new(Cell::new(0u32));
    let show: Rc<dyn Fn(usize)> = {
        let (cur, pages, ridge) = (cur.clone(), pages.clone(), ridge.clone());
        let (back, next, err, spinner) = (back.clone(), next.clone(), err.clone(), spinner.clone());
        let (name_entry, pass_entry, light_tile, dark_tile, dark) =
            (name_entry.clone(), pass_entry.clone(), light_tile.clone(), dark_tile.clone(), dark.clone());
        let (check_privacy, step_lbl, gen) = (check_privacy.clone(), step_lbl.clone(), gen.clone());
        let (shown_once, show_gen, tut_reset) = (shown_once.clone(), show_gen.clone(), tut_reset.clone());
        let host_refresh = host_refresh.clone();
        let (zone_drop, zone_refresh) = (zone_drop.clone(), zone_refresh.clone());
        let (accent_green, accent_blue) = (accent_green.clone(), accent_blue.clone());
        Rc::new(move |i: usize| {
            let from = cur.get();
            cur.set(i);
            let name = ORDER[i];
            err.set_visible(false);
            let busy = name == "working";
            step_lbl.set_visible(!busy);
            step_lbl.set_text(&format!("Step {} of {}", i + 1, ORDER.len() - 1));
            // Back stays in place on every step (just disabled on the first)
            // so Continue never moves.
            back.set_visible(!busy);
            back.set_sensitive(i > 0);
            gen.set(gen.get().wrapping_add(1));
            next.set_visible(!busy);
            next.set_sensitive(true);
            next.set_label(if name == "wheel" { "Finish setup" } else { "Continue" });
            spinner.set_spinning(busy);
            if name == "wheel" {
                tut_reset();
            }

            let animate = motion_on && shown_once.get() && i != from && motion::animations_enabled();
            shown_once.set(true);
            ridge.go_to(i.min(8), animate);
            let my = show_gen.get().wrapping_add(1);
            show_gen.set(my);

            // Switch to the new page and put focus where typing starts. With motion, the
            // new page's parts are hidden first so they can build in.
            let switch = {
                let (pages, name_entry, pass_entry, light_tile, dark_tile, dark, next) =
                    (pages.clone(), name_entry.clone(), pass_entry.clone(), light_tile.clone(), dark_tile.clone(), dark.clone(), next.clone());
                let (check_privacy, host_refresh) = (check_privacy.clone(), host_refresh.clone());
                let (zone_drop, zone_refresh) = (zone_drop.clone(), zone_refresh.clone());
                let (accent_green, accent_blue) = (accent_green.clone(), accent_blue.clone());
                move || {
                    let parts = if animate { pages.child_by_name(name).map(|p| motion::prepare(p.upcast_ref())) } else { None };
                    pages.set_visible_child_name(name);
                    if let Some(parts) = parts { motion::play(parts); }
                    match name {
                        "look" => { if dark.get() { dark_tile.grab_focus() } else { light_tile.grab_focus() }; }
                        "name" => { name_entry.grab_focus(); }
                        "password" => { pass_entry.grab_focus(); }
                        "computer" => { host_refresh(); }
                        "zone" => { zone_refresh(); zone_drop.grab_focus(); }
                        "accent" => { if accent_blue.is_active() { accent_blue.grab_focus() } else { accent_green.grab_focus() }; }
                        "privacy" => {
                            check_privacy();
                            next.grab_focus();
                        }
                        _ => { next.grab_focus(); }
                    }
                }
            };
            match (animate, pages.visible_child()) {
                (true, Some(old)) => {
                    let show_gen = show_gen.clone();
                    motion::exit(&old, move || { if show_gen.get() == my { switch() } });
                }
                _ => switch(),
            }
        })
    };

    let fail = {
        let err = err.clone();
        move |msg: &str| { err.set_text(msg); err.set_visible(true); }
    };

    let finish: Rc<dyn Fn(String)> = {
        let (root, bye_lbl, bye_sub, app) = (root.clone(), bye_lbl.clone(), bye_sub.clone(), app.clone());
        let reboot = preview.is_none();
        Rc::new(move |user: String| {
            root.set_visible_child_name("bye");
            let (bye_sub, app) = (bye_sub.clone(), app.clone());
            let l = bye_lbl.clone();
            glib::timeout_add_local_once(Duration::from_millis(700), move || {
                decode_out(&l, &format!("hello {user}"), move || {
                    bye_sub.add_css_class("in");
                    if reboot {
                        let app = app.clone();
                        glib::timeout_add_local_once(Duration::from_millis(2600), move || {
                            let _ = std::process::Command::new("systemctl").arg("reboot").spawn();
                            app.quit();
                        });
                    }
                });
            });
        })
    };

    let advance: Rc<dyn Fn()> = {
        let (cur, show, fail, finish) = (cur.clone(), show.clone(), fail.clone(), finish.clone());
        let (name_entry, pass_entry, conf_entry, ask, dark, host_name) =
            (name_entry.clone(), pass_entry.clone(), conf_entry.clone(), ask.clone(), dark.clone(), host_name.clone());
        let zone_name = zone_name.clone();
        let accent_name = accent_name.clone();
        let (vara_cb, git_cb, commit_name, commit_email) =
            (vara_cb.clone(), git_cb.clone(), commit_name.clone(), commit_email.clone());
        let next_btn = next.clone();
        let preview = preview.is_some();
        let busy = Rc::new(Cell::new(false));
        Rc::new(move || match ORDER[cur.get()] {
            "look" => show(1),
            "accent" => show(2),
            "name" => {
                if valid_username(&name_entry.text()) { show(3) } else {
                    fail("Start with a lowercase letter, then use letters, numbers, _ or -.");
                }
            }
            "password" => {
                let (p, c) = (pass_entry.text().to_string(), conf_entry.text().to_string());
                if p.chars().count() < 8 { fail("Use at least 8 characters.") }
                else if p != c { fail("The passwords don't match.") }
                else { show(4) }
            }
            "computer" => {
                if valid_hostname(&host_name()) { show(5) } else {
                    fail("Start with a lowercase letter, then use letters, numbers or hyphens, up to 30 characters.");
                }
            }
            "zone" => {
                if valid_zone(&zone_name()) { show(6) } else { fail("Choose a time zone from the list.") }
            }
            "signin" => {
                if !(vara_cb.is_active() || git_cb.is_active()) {
                    show(7)
                } else if !arka_shell_common::commit_identity::valid_name(&commit_name.text()) {
                    fail("Enter the name to put on your commits.")
                } else if !arka_shell_common::commit_identity::valid_email(commit_email.text().trim()) {
                    fail("Enter an email for your commits, like you@example.com.")
                } else {
                    show(7)
                }
            }
            "privacy" => show(8),
            "wheel" => {
                if busy.replace(true) { return; }
                next_btn.set_sensitive(false);
                show(9);
                let host = host_name();
                let zone = zone_name();
                let accent = accent_name();
                let user = name_entry.text().to_string();
                let (u, p, autologin, d) = (user.clone(), pass_entry.text().to_string(), !ask.is_active(), dark.get());
                let tools: Vec<&str> = [("vara", vara_cb.is_active()), ("git", git_cb.is_active())]
                    .into_iter().filter(|(_, on)| *on).map(|(t, _)| t).collect();
                let dev = (!tools.is_empty()).then(|| (
                    tools.join(","),
                    commit_name.text().trim().to_string(),
                    commit_email.text().trim().to_string(),
                ));
                let (show, busy, fail, finish) = (show.clone(), busy.clone(), fail.clone(), finish.clone());
                glib::spawn_future_local(async move {
                    let res = if preview {
                        Ok(())
                    } else {
                        gio::spawn_blocking(move || create_account(&u, &p, autologin, d, &host, dev, &zone, accent))
                            .await
                            .unwrap_or_else(|_| Err("account helper crashed".into()))
                    };
                    match res {
                        Ok(()) => finish(user),
                        Err(e) => {
                            busy.set(false);
                            show(8);
                            fail(&format!("Couldn't create the account: {e}"));
                        }
                    }
                });
            }
            _ => {}
        })
    };

    {
        let a = advance.clone();
        next.connect_clicked(move |_| a());
    }
    {
        let (cur, show) = (cur.clone(), show.clone());
        back.connect_clicked(move |_| { let i = cur.get(); if i > 0 { show(i - 1) } });
    }
    {
        let a = advance.clone();
        name_entry.connect_activate(move |_| a());
        let c = conf_entry.clone();
        pass_entry.connect_activate(move |_| { c.grab_focus(); });
        let a = advance.clone();
        conf_entry.connect_activate(move |_| a());
    }

    // Keyboard: Enter continues from any step (text fields already do this
    // through `activate`; plain buttons like Back keep their own Enter), and
    // Escape goes back.
    {
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let (a, w, root, cur, show, next) =
            (advance.clone(), window.clone(), root.clone(), cur.clone(), show.clone(), next.clone());
        keys.connect_key_pressed(move |_, key, _, _| {
            use gtk4::gdk::Key;
            if root.visible_child_name().as_deref() != Some("setup") || !next.is_visible() {
                return glib::Propagation::Proceed;
            }
            let focus = gtk4::prelude::GtkWindowExt::focus(&w);
            match key {
                Key::Return | Key::KP_Enter => {
                    let own_enter = focus.as_ref().is_some_and(|f| {
                        f.is::<gtk4::Text>() || (f.is::<gtk4::Button>() && !f.is::<gtk4::ToggleButton>())
                    });
                    if own_enter || !next.is_sensitive() {
                        return glib::Propagation::Proceed;
                    }
                    a();
                    glib::Propagation::Stop
                }
                Key::Escape if cur.get() > 0 => {
                    show(cur.get() - 1);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        window.add_controller(keys);
    }

    window.set_content(Some(&root));

    // ── start ─────────────────────────────────────────────────────────────
    let begun = Rc::new(Cell::new(false));
    let begin: Rc<dyn Fn()> = {
        let (root, show, begun) = (root.clone(), show.clone(), begun.clone());
        Rc::new(move || {
            if begun.replace(true) { return; }
            root.set_visible_child_name("setup");
            show(0);
        })
    };

    match preview.as_deref() {
        None | Some("hello") => {
            root.set_visible_child_name("hello");
            let hint = hint.clone();
            glib::timeout_add_local_once(Duration::from_millis(600), move || {
                decode_out(&hello_lbl, "hello world", move || hint.add_css_class("in"));
            });
            let keys = gtk4::EventControllerKey::new();
            let b = begin.clone();
            keys.connect_key_pressed(move |_, _, _, _| { b(); glib::Propagation::Stop });
            hello_box.add_controller(keys);
            let click = gtk4::GestureClick::new();
            let b = begin.clone();
            click.connect_released(move |_, _, _, _| b());
            hello_box.add_controller(click);
            hello_box.set_focusable(true);
            hello_box.grab_focus();
        }
        Some("bye") => {
            root.set_transition_duration(0);
            finish("ram".into());
        }
        Some(pg) => {
            root.set_transition_duration(0);
            pages.set_transition_duration(0);
            root.set_visible_child_name("setup");
            let i = ORDER.iter().position(|n| *n == pg).unwrap_or(0);
            if i >= 1 { name_entry.set_text("ram"); }
            show(i);
        }
    }
    window.present();

    // Preview only: ARKA_OOBE_STEP_AT="1500:2,3000:3" jumps to page 2 at 1.5 s and page 3 at 3 s,
    // so the motion between pages can be captured.
    if preview.is_some() {
        if let Ok(spec) = std::env::var("ARKA_OOBE_STEP_AT") {
            for part in spec.split(',') {
                if let Some((ms, idx)) = part.split_once(':') {
                    if let (Ok(ms), Ok(idx)) = (ms.trim().parse::<u64>(), idx.trim().parse::<usize>()) {
                        let show = show.clone();
                        glib::timeout_add_local_once(Duration::from_millis(ms), move || show(idx.min(ORDER.len() - 1)));
                    }
                }
            }
        }
    }

    if let (Some(_), Ok(path)) = (preview.as_deref(), std::env::var("ARKA_OOBE_SHOT")) {
        let w = window.clone();
        let app = app.clone();
        let wait = std::env::var("ARKA_OOBE_SHOT_MS").ok().and_then(|s| s.parse().ok()).unwrap_or(1800);
        glib::timeout_add_local_once(Duration::from_millis(wait), move || {
            let paintable = gtk4::WidgetPaintable::new(Some(&w));
            let snap = gtk4::Snapshot::new();
            paintable.snapshot(&snap, w.width() as f64, w.height() as f64);
            if let (Some(node), Some(r)) = (snap.to_node(), w.native().and_then(|n| n.renderer())) {
                let _ = r.render_texture(&node, None).save_to_png(&path);
            }
            app.quit();
        });
    }
}

#[cfg(test)]
mod freshness_tests {
    #[test]
    fn reject_missing_future_and_stale_checks() {
        assert!(super::fresh_privacy_check(100, 189));
        for (last, now) in [(0, 100), (101, 100), (100, 190), (100, 1000)] {
            assert!(!super::fresh_privacy_check(last, now));
        }
    }
}

#[cfg(test)]
mod hostname_tests {
    #[test]
    fn computer_names_follow_the_helper_rule() {
        for ok in ["arka", "ram-pc", "a", "laptop2"] {
            assert!(super::valid_hostname(ok), "{ok}");
        }
        for bad in ["", "1abc", "a-", "Abc", "my pc", "a_b", &"b".repeat(31)] {
            assert!(!super::valid_hostname(bad), "{bad}");
        }
    }
}

#[cfg(test)]
mod zone_tests {
    #[test]
    fn zone_names_follow_the_helper_rule() {
        for ok in ["UTC", "Europe/Berlin", "America/Argentina/Buenos_Aires", "Etc/GMT+5", "America/Port-au-Prince"] {
            assert!(super::valid_zone(ok), "{ok}");
        }
        for bad in ["", "/", "Europe/", "/Europe", "Europe//Berlin", "../etc/passwd", "Europe/../Berlin",
                    "a/b/c/d", "Europe/Berlin ", "Europe/Berlin\nUTC", "$(id)", "Europe/Berlin;reboot", "Zürich/Mitte"] {
            assert!(!super::valid_zone(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_zone_table_gives_a_sorted_list_with_utc() {
        let table = "# comment\nIN\t+2232+08822\tAsia/Kolkata\tIndia\nDE,DK\t+5230+01322\tEurope/Berlin\tmost of Germany\nbad line\n";
        assert_eq!(super::parse_zone_table(table), vec!["Asia/Kolkata", "Europe/Berlin", "UTC"]);
    }

    #[test]
    fn an_unreadable_table_still_offers_utc() {
        assert_eq!(super::parse_zone_table(""), vec!["UTC"]);
    }

    #[test]
    fn a_bad_zone_has_no_local_time() {
        assert!(super::local_time_in("../etc/passwd").is_none());
    }

    #[test]
    fn a_real_zone_reports_a_clock() {
        // `date` and the tz database exist wherever these tests run.
        if std::path::Path::new("/usr/share/zoneinfo/Europe/Berlin").exists() {
            let t = super::local_time_in("Europe/Berlin").expect("a time");
            assert!(t.contains(':'), "{t}");
        }
    }
}

#[cfg(test)]
mod scale_tests {
    use super::{scale_css, scale_for};

    #[test]
    fn scale_follows_the_smaller_side() {
        assert_eq!(scale_for(1280, 800), 1.0);
        assert_eq!(scale_for(1024, 768), 1.0);
        assert_eq!(scale_for(1920, 1080), 1.3);
        assert_eq!(scale_for(3840, 2160), 1.5);
    }

    #[test]
    fn css_sizes_grow_but_hairlines_stay() {
        let css = ".a { font-size: 14px; border-bottom: 1.5px solid #fff; padding: 0 30px; margin: -10px; }";
        assert_eq!(
            scale_css(css, 1.5),
            ".a { font-size: 21px; border-bottom: 1.5px solid #fff; padding: 0 45px; margin: -15px; }"
        );
    }
}
