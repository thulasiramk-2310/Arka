use std::sync::mpsc::Sender;

use arka_shell_common::{BrowserSandbox, DnsStatus, SandboxStatus};
use arka_update::status::UpdateStatus;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use adw::prelude::*;

use crate::dbus::{call_enforce_all, fetch_updates};
use crate::state::{DashboardState, StateUpdate};

const CSS: &str = include_str!("style.css");

// --- helpers ----------------------------------------------------------------

fn load_css() {
    let provider = gtk4::CssProvider::new();
    provider.load_from_data(CSS);
    gtk4::style_context_add_provider_for_display(
        &gtk4::gdk::Display::default().expect("display"),
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn set_badge(label: &gtk4::Label, text: &str, good: bool, warn: bool) {
    label.set_text(text);
    label.remove_css_class("badge-green");
    label.remove_css_class("badge-yellow");
    label.remove_css_class("badge-red");
    if good        { label.add_css_class("badge-green"); }
    else if warn   { label.add_css_class("badge-yellow"); }
    else           { label.add_css_class("badge-red"); }
}

fn make_icon(name: &str) -> gtk4::Image {
    let img = gtk4::Image::from_icon_name(name);
    img.set_icon_size(gtk4::IconSize::Normal);
    img
}

fn label(text: &str, class: &str) -> gtk4::Label {
    let l = gtk4::Label::new(Some(text));
    l.add_css_class(class);
    l.set_xalign(0.0);
    l.set_halign(gtk4::Align::Start);
    l.set_wrap(true);
    l
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// "4:07:33 PM" -> "4:07 PM", "16:07:33" -> "16:07". The time follows the system's language settings
/// (12 or 24 hours), like the clock in the top bar, instead of a fixed 24-hour format. Anything that
/// does not look like hours:minutes:seconds is returned unchanged.
fn without_seconds(full: &str) -> String {
    let mut parts = full.splitn(3, ':');
    let (Some(h), Some(m), Some(rest)) = (parts.next(), parts.next(), parts.next()) else { return full.to_string() };
    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits != 2 || h.is_empty() || m.len() != 2 || !m.chars().all(|c| c.is_ascii_digit()) {
        return full.to_string();
    }
    format!("{h}:{m}{}", &rest[digits..])
}

fn clock_text(dt: &glib::DateTime) -> String {
    dt.format("%X").map(|s| without_seconds(&s)).unwrap_or_else(|_| "??:??".to_string())
}

/// The service's last check as local date and time, never the raw epoch number.
fn last_check_text(secs: u64) -> String {
    if secs == 0 {
        return "not yet".to_string();
    }
    i64::try_from(secs).ok()
        .and_then(|t| glib::DateTime::from_unix_local(t).ok())
        .and_then(|dt| dt.format("%x %X").ok())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "unreadable".to_string())
}

fn ago(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs} s ago"),
        60..=3599 => format!("{} min ago", secs / 60),
        _ => format!("{} h ago", secs / 3600),
    }
}

/// A page: serif title, subtitle, then `body`, centred and scrollable. Every page has the same width,
/// so the title does not jump when you switch pages; Overview's settings need it to sit two to a row.
fn page(title: &str, sub: &str, body: &impl IsA<gtk4::Widget>) -> gtk4::ScrolledWindow {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    col.set_margin_top(32);
    col.set_margin_bottom(32);
    col.set_margin_start(24);
    col.set_margin_end(24);
    col.append(&label(title, "dash-title"));
    let s = label(sub, "dash-sub");
    s.set_margin_top(8);
    col.append(&s);
    body.as_ref().set_margin_top(24);
    col.append(body);
    let clamp = adw::Clamp::builder().maximum_size(1120).tightening_threshold(820).child(&col).build();
    gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&clamp)
        .build()
}

// --- privacy rows -----------------------------------------------------------

/// The narrowest a setting row is drawn. Two columns need twice this plus the gap between them.
const ROW_MIN_WIDTH: i32 = 360;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Row { Checking, Configured, Attention, Unavailable, Stale, OffHere, Paused, Blocked }

/// One setting: what it does (never a promise of protection) + its status.
struct SettingRow { dot: gtk4::Box, state: gtk4::Label, act: gtk4::Label, detail: gtk4::Label }

impl SettingRow {
    fn new(parent: &gtk4::FlowBox, title: &str, does: &str) -> Self {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
        row.add_css_class("dash-card");
        // A row is never squeezed below this, so two of them sit side by side only when the window
        // is wide enough for both to stay readable.
        row.set_width_request(ROW_MIN_WIDTH);
        let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        dot.add_css_class("dot");
        dot.set_valign(gtk4::Align::Start);
        dot.set_margin_top(7);
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        col.set_hexpand(true);
        // The text wraps at a modest width, so a row's natural width is small enough for two to sit
        // side by side in a wide window (GTK picks the number of columns from natural widths).
        let (name, detail) = (label(title, "dash-row-title"), label(does, "dash-row-sub"));
        for l in [&name, &detail] {
            l.set_wrap(true);
            l.set_max_width_chars(38);
            l.set_xalign(0.0);
        }
        col.append(&name);
        col.append(&detail);
        let act = label("", "dash-row-act");
        act.set_visible(false);
        col.append(&act);
        let state = gtk4::Label::new(Some("Checking…"));
        state.add_css_class("state");
        state.set_valign(gtk4::Align::Start);
        row.append(&dot);
        row.append(&col);
        row.append(&state);
        parent.insert(&row, -1);
        SettingRow { dot, state, act, detail }
    }

    fn set(&self, st: Row) {
        for c in ["ok", "warn"] {
            self.dot.remove_css_class(c);
            self.state.remove_css_class(c);
        }
        let (text, class) = match st {
            Row::Checking => ("Checking…", None),
            Row::Configured => ("Configured", Some("ok")),
            Row::Attention => ("Needs attention", Some("warn")),
            Row::Unavailable => ("Unavailable", None),
            Row::Stale => ("Not recently checked", None),
            Row::OffHere => ("Off on this network", Some("warn")),
            Row::Paused => ("Paused for sign-in", Some("warn")),
            // Encrypted DNS is set up but a test lookup failed here. The note
            // under the list says so, and Re-apply cannot change a network.
            Row::Blocked => ("Needs attention", Some("warn")),
        };
        self.state.set_text(text);
        if let Some(c) = class {
            self.dot.add_css_class(c);
            self.state.add_css_class(c);
        }
        self.act.set_visible(matches!(st, Row::Attention | Row::OffHere | Row::Paused));
        self.act.set_text(if st == Row::OffHere {
            "You allowed unencrypted DNS on the network you're connected to. Other networks still require encryption."
        } else if st == Row::Paused {
            "Encrypted DNS is paused on this network so its sign-in page can load. It goes back on when NetworkManager reports full internet access on this network, when you disconnect, or when you turn it back on here."
        } else {
            "Try Re-apply settings below. If it stays this way, the Activity page shows what ArkaOS saw."
        });
    }
}

/// The card above the settings: how many of the six are in place, as a count, never a score.
struct Summary { dot: gtk4::Box, title: gtk4::Label, segs: Vec<gtk4::Box> }

impl Summary {
    fn set(&self, states: &[Row]) {
        let in_place = states.iter().filter(|s| **s == Row::Configured).count();
        let attention = states.iter().filter(|s| matches!(s, Row::Attention | Row::OffHere | Row::Paused | Row::Blocked)).count();
        let unknown = states.iter().all(|s| matches!(s, Row::Unavailable));
        self.title.set_text(&summary_title(states));
        for c in ["ok", "warn"] { self.dot.remove_css_class(c); }
        if !unknown {
            self.dot.add_css_class(if attention > 0 { "warn" } else if in_place == states.len() { "ok" } else { "none" });
        }
        for (seg, st) in self.segs.iter().zip(states) {
            for c in ["ok", "warn"] { seg.remove_css_class(c); }
            match st {
                Row::Configured => seg.add_css_class("ok"),
                Row::Attention | Row::OffHere | Row::Paused | Row::Blocked => seg.add_css_class("warn"),
                _ => {}
            }
        }
    }
}

/// "6 of 6 settings in place", "5 of 6 in place, 1 needs attention", or that nothing can be checked.
fn summary_title(states: &[Row]) -> String {
    if states.iter().all(|s| matches!(s, Row::Unavailable)) {
        return "Can't check right now".to_string();
    }
    if states.iter().any(|s| *s == Row::Checking) {
        return "Checking…".to_string();
    }
    let n = states.len();
    let in_place = states.iter().filter(|s| **s == Row::Configured).count();
    let attention = states.iter().filter(|s| matches!(s, Row::Attention | Row::OffHere | Row::Paused | Row::Blocked)).count();
    match attention {
        0 if in_place == n => format!("{n} of {n} settings in place"),
        0 => format!("{in_place} of {n} settings in place"),
        1 => format!("{in_place} of {n} in place, 1 needs attention"),
        a => format!("{in_place} of {n} in place, {a} need attention"),
    }
}

// --- system health (arka-pulse) ---------------------------------------------

/// Handles for the live-updated widgets in the System Health group.
struct HealthRows {
    verdict: adw::ActionRow,
    verdict_badge: gtk4::Label,
    cpu: gtk4::Label,
    mem: gtk4::Label,
    temp: gtk4::Label,
    pred: gtk4::Label,
    pred_row: adw::ActionRow,
    group: adw::PreferencesGroup,
}

fn value_row(title: &str, icon: &str) -> (adw::ActionRow, gtk4::Label) {
    let row = adw::ActionRow::new();
    row.set_title(title);
    row.set_activatable(false);
    row.add_prefix(&make_icon(icon));
    let val = gtk4::Label::new(Some("…"));
    val.set_valign(gtk4::Align::Center);
    val.add_css_class("dim-label");
    // A long value (the prediction) wraps inside its own column. Without this it took the row's width and
    // the title broke mid-word ("Predicte-d instabilit-y", seen in the booted image 2026-11-07).
    val.set_wrap(true);
    val.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    val.set_width_chars(18); // minimum: "20%" never collapses to one character per line and "No sensor reading" stays on one line
    val.set_max_width_chars(32);
    val.set_xalign(1.0);
    val.set_justify(gtk4::Justification::Right);
    row.add_suffix(&val);
    (row, val)
}

/// The "one surface, two depths" reliability view from
/// docs/RELIABILITY-ARKA-PULSE.md: a plain verdict on top, the evidence
/// (CPU/memory/temperature + any predicted instability) below it.
fn build_health_group() -> (adw::PreferencesGroup, HealthRows) {
    let group = adw::PreferencesGroup::new();
    group.set_title("System Health");
    group.set_description(Some("Your computer's reliability, measured on this computer. ArkaOS doesn't send it anywhere."));

    let verdict = adw::ActionRow::new();
    verdict.set_title("Checking system health…");
    verdict.add_prefix(&make_icon("emblem-ok-symbolic"));
    verdict.set_activatable(false);
    let verdict_badge = gtk4::Label::new(Some("…"));
    verdict_badge.set_valign(gtk4::Align::Center);
    verdict_badge.add_css_class("badge-yellow");
    verdict.add_suffix(&verdict_badge);
    group.add(&verdict);

    let (cpu_row, cpu)   = value_row("Processor", "computer-symbolic");
    let (mem_row, mem)   = value_row("Memory", "drive-harddisk-symbolic");
    let (temp_row, temp) = value_row("Temperature", "temperature-normal-symbolic");
    let (pred_row, pred) = value_row("Predicted instability", "emblem-system-symbolic");
    group.add(&cpu_row);
    group.add(&mem_row);
    group.add(&temp_row);
    group.add(&pred_row);

    let rows = HealthRows { verdict, verdict_badge, cpu, mem, temp, pred, pred_row, group: group.clone() };
    (group, rows)
}

fn fmt_pct(v: f64) -> String {
    if !v.is_finite() || !(0.0..=100.0).contains(&v) { "—".into() } else { format!("{v:.0}%") }
}

fn fmt_temp(v: f64) -> String {
    if !v.is_finite() || v < 0.0 { "—".into() } else { format!("{v:.0}°C") }
}

/// The line under the verdict. The health service's diagnosis can carry a prediction ("Memory use
/// approaching 90%...") even while the checks are Normal, which read as a contradiction. When the verdict is
/// Normal and an estimate exists, say so plainly and leave the estimate to its own row.
fn verdict_subtitle(health: &str, summary: &str, has_prediction: bool) -> String {
    if health == "OK" && has_prediction {
        "No monitored check needs attention right now. A trend estimate is listed below.".to_string()
    } else {
        summary.to_string()
    }
}

/// The prediction row. The percentage is the estimator's rough likelihood, not a memory figure, so it says so.
fn prediction_text(summary: &str) -> String {
    // No likelihood figure: the predictor is not calibrated against field data yet, so a percentage would claim
    // more than we can show. The words "estimated" and "possible" carry the honest meaning.
    format!("Estimated: possible {summary}.")
}

/// "Normal" describes the monitored checks right now. When a trend estimate is also listed, say "now" so the green
/// badge is not read as a promise about the next ten minutes.
fn verdict_badge_text(badge: &str, has_prediction: bool) -> String {
    if badge == "Normal" && has_prediction { "Normal now".to_string() } else { badge.to_string() }
}

fn apply_health(r: &crate::state::ReliabilityState, rows: &HealthRows) {
    if !r.available {
        rows.verdict.set_title("System health unavailable");
        rows.verdict.set_subtitle("The health service could not be read, or its last sample is out of date");
        set_badge(&rows.verdict_badge, "Offline", false, true);
        rows.cpu.set_text("—");
        rows.mem.set_text("—");
        rows.temp.set_text("—");
        rows.pred.set_text("—");
        rows.pred_row.set_subtitle("");
        return;
    }

    // health/summary are the deterministic DETECT verdict — safe to state plainly.
    let (title, badge, good, warn) = match r.health.as_str() {
        "OK"   => ("Monitored checks look normal", "Normal", true, false),
        "WARN" => ("Attention may be needed", "Warning", false, true),
        "CRIT" => ("Critical — action recommended", "Critical", false, false),
        _      => ("Checking system health…", "…", false, true),
    };
    rows.verdict.set_title(title);
    rows.verdict.set_subtitle(&glib::markup_escape_text(&verdict_subtitle(&r.health, &r.summary, r.prediction.is_some())));
    set_badge(&rows.verdict_badge, &verdict_badge_text(badge, r.prediction.is_some()), good, warn);

    rows.cpu.set_text(&fmt_pct(r.cpu_util));
    rows.mem.set_text(&fmt_pct(r.mem_pct));
    // "—" alone does not say why; this does.
    rows.temp.set_text(&if r.temp_max.is_finite() && r.temp_max >= 0.0 { fmt_temp(r.temp_max) } else { "No sensor reading".into() });
    // When the numbers above were taken, so they are never mistaken for "right now".
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    rows.group.set_description(Some(&if r.sampled_at > 0 && r.sampled_at <= now {
        format!("Your computer's reliability, measured on this computer. ArkaOS doesn't send it anywhere. Sampled {}.", ago(now - r.sampled_at))
    } else {
        "Your computer's reliability, measured on this computer. ArkaOS doesn't send it anywhere.".to_string()
    }));

    // Predictions are a HEURISTIC — always framed as *possible*, never certain.
    // The value stays short; the sentence sits under the title at full width instead of in a squeezed column.
    match &r.prediction {
        Some((summary, _)) => {
            rows.pred.set_text("Possible");
            rows.pred_row.set_subtitle(&glib::markup_escape_text(&prediction_text(summary)));
        }
        None => {
            rows.pred.set_text("None estimated");
            rows.pred_row.set_subtitle("");
        }
    }
}

// --- timeline ---------------------------------------------------------------

struct LogEvent {
    ts:  u64,
    cat: String,
    ev:  String,
    msg: String,
}

fn extract_u64(s: &str, key: &str) -> Option<u64> {
    let prefix = format!("\"{}\":", key);
    let start = s.find(&prefix)? + prefix.len();
    let rest = &s[start..];
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

fn extract_str(s: &str, key: &str) -> Option<String> {
    let prefix = format!("\"{}\":\"", key);
    let start = s.find(&prefix)? + prefix.len();
    let rest = &s[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn parse_log_line(line: &str) -> Option<LogEvent> {
    Some(LogEvent {
        ts:  extract_u64(line, "ts")?,
        cat: extract_str(line, "cat")?,
        ev:  extract_str(line, "ev")?,
        msg: extract_str(line, "msg")?,
    })
}

/// The name the rest of the app uses for a setting, so Activity, the tray and the Overview agree.
/// An unknown category is shown as logged rather than guessed at.
fn category_label(cat: &str) -> String {
    match cat {
        "dns"      => "Encrypted DNS".into(),
        "mac"      => "Private network address".into(),
        "hostname" => "Computer name".into(),
        "ipv6"     => "Temporary IPv6 addresses".into(),
        "sandbox"  => "Sandboxed browser".into(),
        "firewall" => "Firewall".into(),
        "system"   => "System".into(),
        other      => other.to_string(),
    }
}

fn event_icon(cat: &str, ev: &str) -> &'static str {
    if ev == "drift" { return "dialog-warning-symbolic"; }
    match cat {
        "dns"      => "network-server-symbolic",
        "mac"      => "network-wireless-symbolic",
        "hostname" => "computer-symbolic",
        "ipv6"     => "preferences-system-network-symbolic",
        "sandbox"  => "security-high-symbolic",
        "system"   => "emblem-system-symbolic",   // not dialog-information: Breeze draws it blue
        _          => "emblem-system-symbolic",
    }
}

fn event_class(ev: &str) -> &'static str {
    match ev {
        "drift"     => "ev-drift",
        "recovered" => "ev-recovered",
        "started" | "ready" | "active" => "ev-info",
        _           => "ev-other",
    }
}

/// Count recorded events. The log does not measure DNS coverage or browser launches.
fn weekly_report_card(all: &[LogEvent]) -> adw::PreferencesGroup {
    let now = glib::DateTime::now_local()
        .map(|d| d.to_unix() as u64)
        .unwrap_or(0);
    let week_ago = now.saturating_sub(7 * 24 * 3600);
    let week: Vec<&LogEvent> = all.iter().filter(|e| e.ts >= week_ago && e.ts <= now).collect();

    let drifts    = week.iter().filter(|e| e.ev == "drift").count();
    let recovered = week.iter().filter(|e| e.ev == "recovered").count();

    let group = adw::PreferencesGroup::new();
    group.set_title("This Week");
    group.set_description(Some(if week.is_empty() {
        "No event records available for the last 7 days"
    } else {
        "Recorded events · last 7 days"
    }));

    let stats: [(&str, &str, String, &str); 3] = [
        ("Privacy events", "Everything recorded this week", week.len().to_string(), "view-list-symbolic"),
        (
            "Drift events",
            "A setting stopped matching what was set",
            drifts.to_string(),
            "security-high-symbolic",
        ),
        (
            "Recovery events",
            "A setting matched again",
            recovered.to_string(),
            "view-refresh-symbolic",
        ),
    ];

    for (title, subtitle, value, icon_name) in stats {
        let row = adw::ActionRow::new();
        row.set_title(title);
        row.set_subtitle(subtitle);
        let icon = gtk4::Image::from_icon_name(icon_name);
        row.add_prefix(&icon);
        let val = gtk4::Label::new(Some(&value));
        val.add_css_class("accent");
        row.add_suffix(&val);
        group.add(&row);
    }
    group
}

fn populate_timeline(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }

    let today = glib::DateTime::now_local().map(|d| d.format("%Y-%m-%d").unwrap_or_default());
    let today_str = today.unwrap_or_default();

    let content = std::fs::read_to_string("/var/log/arkaos/privacy.jsonl").unwrap_or_default();
    let all_events: Vec<LogEvent> = content.lines().filter_map(parse_log_line).collect();

    let report = weekly_report_card(&all_events);
    report.set_margin_bottom(16);
    container.append(&report);

    let mut events: Vec<LogEvent> = all_events
        .into_iter()
        .filter(|e| {
            glib::DateTime::from_unix_local(e.ts as i64)
                .map(|d| d.format("%Y-%m-%d").unwrap_or_default() == today_str)
                .unwrap_or(false)
        })
        .collect();

    events.reverse(); // newest first

    if events.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        empty.set_halign(gtk4::Align::Center);
        empty.set_valign(gtk4::Align::Center);
        empty.set_margin_top(60);

        let icon = gtk4::Image::from_icon_name("security-high-symbolic");
        icon.set_pixel_size(48);
        icon.add_css_class("dim-label");

        let lbl = gtk4::Label::new(Some("No events today yet"));
        lbl.add_css_class("dim-label");

        let sub = gtk4::Label::new(Some("ArkaOS logs privacy events here as they happen"));
        sub.add_css_class("dim-label");
        sub.add_css_class("caption");

        empty.append(&icon);
        empty.append(&lbl);
        empty.append(&sub);
        container.append(&empty);
        return;
    }

    // Group events: use a single PreferencesGroup for today
    let group = adw::PreferencesGroup::new();
    group.set_title(&format!("Today — {} events", events.len()));

    for ev in &events {
        let time_str = glib::DateTime::from_unix_local(ev.ts as i64)
            .map(|d| clock_text(&d))
            .unwrap_or_else(|_| "??:??".to_string());

        let row = adw::ActionRow::new();
        row.set_title(&glib::markup_escape_text(&ev.msg));
        row.set_subtitle(&glib::markup_escape_text(&format!("{time_str}  ·  {}", category_label(&ev.cat))));

        let icon = gtk4::Image::from_icon_name(event_icon(&ev.cat, &ev.ev));
        icon.set_pixel_size(16);

        icon.add_css_class(event_class(&ev.ev));

        row.add_prefix(&icon);
        group.add(&row);
    }

    container.append(&group);
}

// --- build ------------------------------------------------------------------

fn connect_collapsed_navigation(list: &gtk4::ListBox, split: &adw::NavigationSplitView) {
    let split = split.clone();
    list.connect_row_activated(move |_, _| split.set_show_content(true));
}

pub fn build(
    window: &adw::ApplicationWindow,
    tx: Sender<StateUpdate>,
) -> Box<dyn Fn(StateUpdate)> {
    load_css();

    // ── Overview: what ArkaOS has set up, as last checked ────────────────────
    let rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    rows_box.add_css_class("dash-rows");
    // The six settings: one column in a narrow window, two in a wide one, so a wide screen is used
    // instead of leaving a thin strip down the middle.
    let grid = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(12)
        .row_spacing(0)
        .activate_on_single_click(false)
        .build();
    grid.add_css_class("dash-grid");
    rows_box.append(&grid);
    let dns = SettingRow::new(&grid, "Encrypted DNS", "Requires system DNS lookups to be encrypted.");
    let mac = SettingRow::new(&grid, "Private network address", "On Wi-Fi, a made-up hardware address for each network name, the same one each time you return to it. On a cable, a new made-up address each time you connect.");
    let host = SettingRow::new(&grid, "Computer name", "Keeps the name chosen in setup: \"arka\" unless you picked your own.");
    let ipv6 = SettingRow::new(&grid, "Temporary IPv6 addresses", "Uses temporary IPv6 addresses that change over time.");
    let sandbox = SettingRow::new(&grid, "Sandboxed browser", "Opens Firefox in a sandbox that sees only your Downloads folder, its own profile folder and files you pick in the file dialog.");
    let fw = SettingRow::new(&grid, "Firewall", FIREWALL_DETAIL);

    // Per-network exception for networks that block encrypted DNS (hotels,
    // captive portals). Shown only when DNS isn't encrypted right now.
    let dns_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    dns_box.add_css_class("dash-dns");
    dns_box.set_margin_top(16);
    dns_box.set_visible(false);
    let dns_note = label("", "dash-note");
    let dns_btn = gtk4::Button::new();
    dns_btn.add_css_class("pill");
    dns_btn.set_halign(gtk4::Align::Start);
    dns_box.append(&dns_note);
    dns_box.append(&dns_btn);
    rows_box.append(&dns_box);
    // (what the button does, connection name), set by update_dns_box.
    let dns_target: DnsTarget = std::rc::Rc::new(std::cell::RefCell::new(None));
    {
        let (note, btn, target) = (dns_note.clone(), dns_btn.clone(), dns_target.clone());
        dns_btn.connect_clicked(move |b| {
            let Some((mode, conn)) = target.borrow().clone() else { return };
            b.set_sensitive(false);
            let (note, btn) = (note.clone(), btn.clone());
            glib::spawn_future_local(async move {
                let result = gtk4::gio::spawn_blocking(move || match mode {
                    DnsMode::Allow => set_dns_exception(&conn, true),
                    DnsMode::Restore => set_dns_exception(&conn, false),
                    DnsMode::Resume => resume_encrypted_dns(&conn),
                }).await
                    .unwrap_or_else(|_| Err("Could not confirm whether the DNS setting changed. Recheck before retrying.".into()));
                btn.set_sensitive(true);
                match result {
                    Ok(()) if mode == DnsMode::Resume => note.set_text("Encrypted DNS turned back on. Waiting for the privacy service to check it."),
                    Ok(()) => note.set_text("Setting saved. Waiting for the privacy service to check it."),
                    Err(message) => note.set_text(&message),
                }
            });
        });
    }

    let fresh = label("Checking…", "dash-note");

    let reapply = gtk4::Button::with_label("Re-apply settings");
    reapply.add_css_class("pill");
    let reapply_note = label("Asks for an administrator password.", "dash-note");
    reapply_note.set_xalign(1.0);
    let actions = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    actions.set_valign(gtk4::Align::Center);
    actions.set_halign(gtk4::Align::End);
    reapply.set_halign(gtk4::Align::End);
    actions.append(&reapply);
    actions.append(&reapply_note);

    // Summary card: a count of what is in place and one segment per setting. Not a score.
    let sum_dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    sum_dot.add_css_class("dot");
    sum_dot.set_valign(gtk4::Align::Center);
    let sum_title = label("Checking…", "dash-sum-title");
    let sum_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    sum_head.append(&sum_dot);
    sum_head.append(&sum_title);
    let seg_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    seg_row.set_homogeneous(true);
    seg_row.set_halign(gtk4::Align::Start);
    seg_row.set_size_request(360, -1);
    let mut segs = Vec::new();
    for _ in 0..6 {
        let s = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        s.add_css_class("seg");
        seg_row.append(&s);
        segs.push(s);
    }
    let sum_col = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    sum_col.set_hexpand(true);
    sum_col.append(&sum_head);
    sum_col.append(&seg_row);
    sum_col.append(&fresh);
    let sum_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 24);
    sum_card.add_css_class("dash-card");
    sum_card.add_css_class("dash-summary");
    sum_card.set_margin_bottom(16);
    sum_card.append(&sum_col);
    sum_card.append(&actions);
    let summary = Summary { dot: sum_dot, title: sum_title, segs };

    let tech = label("", "mono");
    tech.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    tech.set_selectable(true);
    let expander = gtk4::Expander::new(Some("Technical details"));
    expander.set_child(Some(&tech));
    expander.set_margin_top(24);

    let overview_body = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    overview_body.append(&sum_card);
    overview_body.append(&rows_box);
    overview_body.append(&expander);
    let overview = page("Privacy", "What ArkaOS has set up on this computer. Covers only what's listed here.",
                        &overview_body);

    // ── Activity ─────────────────────────────────────────────────────────────
    let timeline_content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    populate_timeline(&timeline_content);
    let activity = page("Activity", "What ArkaOS recorded on this computer. It stays here: ArkaOS doesn't send it anywhere.", &timeline_content);

    // ── Health (arka-pulse: read-only, estimates labelled as such) ───────────
    let (health_group, health_rows) = build_health_group();
    let health = page("Health", "Watched locally on this computer. Predictions are estimates, never certainties.", &health_group);

    // ── Updates & recovery ───────────────────────────────────────────────────
    let upd_rows = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    upd_rows.add_css_class("dash-list");
    let mut upd_vals = Vec::new();
    for t in ["Installed version", "Downloaded update", "Restart needed", "Previous version"] {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
        row.add_css_class("dash-row");
        let k = label(t, "dash-row-title");
        k.set_hexpand(true);
        let v = gtk4::Label::new(Some("Checking…"));
        v.add_css_class("state");
        v.set_wrap(true);
        v.set_xalign(1.0);
        row.append(&k);
        row.append(&v);
        upd_rows.append(&row);
        upd_vals.push(v);
    }
    let upd_note = label(
        "Switching back to the previous version changes the system only. Files and settings \
         in your home folder stay as they are now; older copies of personal files are not restored.",
        "dash-note",
    );
    upd_note.set_margin_top(16);
    let upd_stamp = label("", "dash-note");
    upd_stamp.set_margin_top(16);
    let upd_err = label("", "dash-note");
    upd_err.set_visible(false);
    upd_err.set_margin_top(8);
    let open_updates = gtk4::Button::with_label("Open Updates");
    open_updates.add_css_class("pill");
    open_updates.set_halign(gtk4::Align::Start);
    open_updates.set_margin_top(20);
    open_updates.connect_clicked(|_| { let _ = std::process::Command::new("arka-update").spawn(); });
    let upd_body = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    upd_body.append(&upd_rows);
    upd_body.append(&upd_stamp);
    upd_body.append(&upd_note);
    upd_body.append(&upd_err);
    upd_body.append(&open_updates);
    let updates = page("Updates & recovery", "Which version of ArkaOS is running, and what you can go back to.", &upd_body);

    // ── navigation: sidebar + content, with Plasma's real window controls ───
    let stack = gtk4::Stack::new();
    stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
    let pages: [(&str, &str, &str, &gtk4::ScrolledWindow); 4] = [
        ("overview", "Overview", "security-high-symbolic", &overview),
        ("activity", "Activity", "document-open-recent-symbolic", &activity),
        ("health", "Health", "computer-symbolic", &health),
        ("updates", "Updates & recovery", "system-software-update-symbolic", &updates),
    ];
    let list = gtk4::ListBox::new();
    list.add_css_class("navigation-sidebar");
    for (id, title, icon, w) in pages {
        stack.add_named(w, Some(id));
        let r = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        r.set_margin_top(6);
        r.set_margin_bottom(6);
        r.append(&make_icon(icon));
        r.append(&gtk4::Label::new(Some(title)));
        let row = gtk4::ListBoxRow::new();
        row.set_child(Some(&r));
        row.set_widget_name(id);
        list.append(&row);
    }
    {
        let (stack, tc, tx) = (stack.clone(), timeline_content.clone(), tx.clone());
        list.connect_row_selected(move |_, row| {
            let Some(row) = row else { return };
            let id = row.widget_name();
            stack.set_visible_child_name(&id);
            match id.as_str() {
                "activity" => populate_timeline(&tc),
                "updates" => fetch_updates(tx.clone()),
                _ => {}
            }
        });
    }
    list.select_row(list.row_at_index(0).as_ref());

    let side_tb = adw::ToolbarView::new();
    let side_hb = adw::HeaderBar::new();
    side_hb.set_show_end_title_buttons(false);
    side_hb.set_title_widget(Some(&adw::WindowTitle::new("ArkaOS", "")));
    side_tb.add_top_bar(&side_hb);
    side_tb.set_content(Some(&list));
    let side_page = adw::NavigationPage::new(&side_tb, "ArkaOS");

    let content_tb = adw::ToolbarView::new();
    let content_hb = adw::HeaderBar::new();
    content_hb.set_title_widget(Some(&adw::WindowTitle::new("Privacy Dashboard", "")));
    content_tb.add_top_bar(&content_hb);
    content_tb.set_content(Some(&stack));
    let content_page = adw::NavigationPage::new(&content_tb, "Privacy Dashboard");

    let split = adw::NavigationSplitView::new();
    split.set_sidebar(Some(&side_page));
    split.set_content(Some(&content_page));
    split.set_min_sidebar_width(200.0);
    split.set_max_sidebar_width(240.0);
    connect_collapsed_navigation(&list, &split);
    {
        let bp = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 600sp").expect("breakpoint"));
        bp.add_setter(&split, "collapsed", Some(&true.to_value()));
        window.add_breakpoint(bp);
    }

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&split));
    window.set_content(Some(&toast_overlay));

    // Keyboard: Ctrl+1..4 switch pages.
    {
        let keys = gtk4::EventControllerKey::new();
        let (list, split) = (list.clone(), split.clone());
        keys.connect_key_pressed(move |_, key, _, m| {
            use gtk4::gdk::Key;
            if m.contains(gtk4::gdk::ModifierType::CONTROL_MASK) {
                let i = match key { Key::_1 => 0, Key::_2 => 1, Key::_3 => 2, Key::_4 => 3, _ => return glib::Propagation::Proceed };
                list.select_row(list.row_at_index(i).as_ref());
                split.set_show_content(true);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
    }

    {
        let (tx, reapply2) = (tx.clone(), reapply.clone());
        reapply.connect_clicked(move |_| {
            reapply2.set_sensitive(false);
            call_enforce_all(tx.clone());
        });
    }

    // ── updater ──────────────────────────────────────────────────────────────
    Box::new(move |update: StateUpdate| match update {
        StateUpdate::Full(s) => {
            apply_privacy(&s, [&dns, &mac, &host, &ipv6, &sandbox, &fw], &summary, &fresh, &tech);
            update_dns_box(&s, &dns_box, &dns_note, &dns_btn, &dns_target);
            apply_health(&s.reliability, &health_rows);
        }
        StateUpdate::EnforceResult(r) => {
            reapply.set_sensitive(true);
            let msg = match r {
                Ok(()) => "Settings re-applied. Statuses update after the next check.".to_string(),
                Err(e) => format!("Couldn't re-apply settings: {e}"),
            };
            toast_overlay.add_toast(adw::Toast::new(&msg));
        }
        StateUpdate::Updates(r) => apply_updates(r, &upd_vals, &upd_err, &upd_stamp),
    })
}

#[cfg(test)]
mod presentation_tests {
    use super::*;

    #[test]
    fn a_normal_verdict_does_not_repeat_the_prediction_as_fact() {
        let said = "Memory use approaching 90% \u{2014} likely within ~5 min";
        // Normal + an estimate: the verdict line says nothing is wrong now; the estimate has its own row.
        let line = verdict_subtitle("OK", said, true);
        assert!(!line.contains("approaching"), "{line}");
        assert!(line.contains("estimate"), "{line}");
        // No estimate, or not Normal: the service's own text is shown unchanged.
        assert_eq!(verdict_subtitle("OK", "System healthy", false), "System healthy");
        assert_eq!(verdict_subtitle("WARN", said, true), said);
    }

    #[test]
    fn the_summary_counts_settings_and_never_claims_more_than_it_checked() {
        use Row::*;
        assert_eq!(summary_title(&[Configured; 6]), "6 of 6 settings in place");
        assert_eq!(summary_title(&[Attention, Configured, Configured, Configured, Configured, Configured]),
                   "5 of 6 in place, 1 needs attention");
        assert_eq!(summary_title(&[OffHere, Attention, Configured, Configured, Configured, Configured]),
                   "4 of 6 in place, 2 need attention");
        // Stale rows are not counted as in place.
        assert_eq!(summary_title(&[Stale, Configured, Configured, Configured, Configured, Configured]),
                   "5 of 6 settings in place");
        assert_eq!(summary_title(&[Unavailable; 6]), "Can't check right now");
        assert_eq!(summary_title(&[Checking, Configured, Configured, Configured, Configured, Configured]), "Checking…");
        for t in [summary_title(&[Configured; 6]), summary_title(&[Unavailable; 6])] {
            assert!(!t.contains('%') && !t.contains("score") && !t.contains("safe"), "{t}");
        }
    }

    #[test]
    fn the_prediction_row_shows_no_likelihood_figure() {
        let t = prediction_text("Memory use approaching 90%");
        assert_eq!(t, "Estimated: possible Memory use approaching 90%.");
        assert!(!t.contains("likelihood"));
    }

    #[test]
    fn last_check_is_local_time_not_a_raw_epoch() {
        assert_eq!(last_check_text(0), "not yet");
        let t = last_check_text(1_766_000_000);
        assert!(!t.contains("1766000000"), "{t}");
        assert!(t.contains(':'), "a time of day: {t}");
    }

    #[test]
    fn clock_text_drops_seconds_in_both_12_and_24_hour_forms() {
        assert_eq!(without_seconds("4:07:33 PM"), "4:07 PM");
        assert_eq!(without_seconds("04:07:33 pm"), "04:07 pm");
        assert_eq!(without_seconds("16:07:33"), "16:07");
        assert_eq!(without_seconds("9:05:00"), "9:05");
        // not hours:minutes:seconds: left alone rather than mangled
        assert_eq!(without_seconds("noon"), "noon");
        assert_eq!(without_seconds("16:07"), "16:07");
        assert_eq!(without_seconds("16:7:33"), "16:7:33");
        assert_eq!(without_seconds(":07:33"), ":07:33");
    }

    #[test]
    fn unknown_health_numbers_are_not_formatted_as_measurements() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert_eq!(fmt_pct(value), "—");
            assert_eq!(fmt_temp(value), "—");
        }
        assert_eq!(fmt_pct(101.0), "—");
        assert_eq!(fmt_pct(42.0), "42%");
        assert_eq!(fmt_temp(55.0), "55°C");
    }

    #[test]
    #[ignore = "requires a display; run with xvfb-run and --ignored"]
    fn collapsed_sidebar_opens_content_even_when_reselecting_the_same_page() {
        adw::init().expect("GTK display for navigation test");
        let list = gtk4::ListBox::new();
        let row = gtk4::ListBoxRow::new();
        list.append(&row);
        let split = adw::NavigationSplitView::new();
        split.set_sidebar(Some(&adw::NavigationPage::new(&list, "Pages")));
        split.set_content(Some(&adw::NavigationPage::new(&gtk4::Label::new(Some("Privacy")), "Privacy")));
        split.set_collapsed(true);
        connect_collapsed_navigation(&list, &split);
        for _ in 0..2 {
            split.set_show_content(false);
            list.emit_by_name::<()>("row-activated", &[&row]);
            assert!(split.shows_content());
        }
    }
}

/// How arkad's DNS status is shown in the list. A failed test lookup needs
/// attention, whether or not the server accepts a connection.
fn dns_row(status: &DnsStatus) -> Row {
    match status {
        DnsStatus::Unknown(_) => Row::Checking,
        DnsStatus::ForcedPlaintext => Row::OffHere,
        DnsStatus::PausedForSignIn => Row::Paused,
        DnsStatus::ServerUnreachable | DnsStatus::Offline => Row::Blocked,
        d => if d.is_encrypted() { Row::Configured } else { Row::Attention },
    }
}

const FIREWALL_DETAIL: &str = "Rejects connections other computers try to open to this one.";
const FIREWALL_DETAIL_MDNS: &str = "Rejects connections other computers try to open to this one, except mDNS messages (Settings > Internet).";

fn firewall_detail(mdns_allowed: bool) -> &'static str {
    if mdns_allowed { FIREWALL_DETAIL_MDNS } else { FIREWALL_DETAIL }
}

fn apply_privacy(s: &DashboardState, rows: [&SettingRow; 6], summary: &Summary, fresh: &gtk4::Label, tech: &gtk4::Label) {
    if !s.available {
        for r in rows { r.set(Row::Unavailable); }
        summary.set(&[Row::Unavailable; 6]);
        fresh.set_text("The ArkaOS privacy service isn't answering. Statuses can't be shown until it does.");
        tech.set_text("Service: org.arka.arkad on the system D-Bus — not reachable");
        return;
    }
    let now = now_secs();
    let age = now.saturating_sub(s.last_check);
    let stale = !s.check_is_fresh_at(now);
    let b = |v: bool| if v { Row::Configured } else { Row::Attention };
    let dns = dns_row(&s.dns_status);
    let sandbox = match (&s.sandbox_status, &s.browser_sandbox) {
        (SandboxStatus::Unknown(_), _) | (_, BrowserSandbox::Unknown(_)) => Row::Checking,
        (st, br) => b(st.is_active() && br.is_isolated()),
    };
    rows[5].detail.set_text(firewall_detail(s.firewall && s.mdns_allowed));
    let states = [dns, b(s.mac_randomization), b(s.hostname_privacy), b(s.ipv6_privacy), sandbox, b(s.firewall)];
    let shown = states.map(|st| if stale && st != Row::Checking { Row::Stale } else { st });
    for (r, st) in rows.into_iter().zip(shown) {
        r.set(st);
    }
    summary.set(&shown);
    fresh.set_text(&if s.last_check == 0 {
        "Waiting for the privacy service's first check…".to_string()
    } else if s.last_check > now {
        "The check time is in the future. These settings are not confirmed.".to_string()
    } else if stale {
        format!("Last checked {}. These may be out of date.", ago(age))
    } else {
        format!("Checked {}.", ago(age))
    });
    tech.set_text(&format!(
        "Service    org.arka.arkad (system D-Bus, read-only properties)\n\
         arkad::dns       DnsStatus = {}\n\
         arkad::mac       MacRandomization = {}\n\
         arkad::hostname  HostnamePrivacy = {}\n\
         arkad::ipv6      Ipv6Privacy = {}\n\
         arkad::sandbox   SandboxStatus = {}, BrowserSandbox = {}\n\
         arkad::firewall  Firewall = {}\n\
         LastCheck  {}",
        s.dns_status.as_str(), s.mac_randomization, s.hostname_privacy, s.ipv6_privacy,
        s.sandbox_status.as_str(), s.browser_sandbox.as_str(), s.firewall, last_check_text(s.last_check),
    ));
}

fn apply_updates(r: Result<(UpdateStatus, std::time::SystemTime), String>, vals: &[gtk4::Label], err: &gtk4::Label,
                 stamp: &gtk4::Label) {
    match r {
        Ok((u, read_at)) => {
            err.set_visible(false);
            // The status is published by a service every ten minutes. The time shown is the one the
            // content above was read with, never a fresh look at a file that may have changed since.
            let published = read_at.duration_since(std::time::UNIX_EPOCH).ok()
                .and_then(|d| glib::DateTime::from_unix_local(d.as_secs() as i64).ok());
            stamp.set_text(&match published {
                Some(dt) => format!("Status as of {}, refreshed every ten minutes. It shows what is installed on this computer; it does not check the internet.", clock_text(&dt)),
                None => "It shows what is installed on this computer; it does not check the internet.".to_string(),
            });
            let ver = |d: &arka_update::status::Deployment| {
                d.version.clone().or_else(|| d.image.clone()).unwrap_or_else(|| "Unavailable".into())
            };
            vals[0].set_text(&ver(&u.installed));
            vals[1].set_text(&match &u.staged {
                Some(d) if d.download_only => format!("{} (downloaded, not yet applied)", ver(d)),
                Some(d) => ver(d),
                None => "None".into(),
            });
            vals[2].set_text(if u.restart_needed { "Yes" } else { "No" });
            vals[3].set_text(if u.rollback_queued {
                "Selected for the next restart"
            } else if u.rollback_available {
                "Available"
            } else {
                "None on this computer"
            });
        }
        Err(e) => {
            stamp.set_text("");
            for v in vals { v.set_text("—"); }
            err.set_text(&format!("Couldn't read the update status ({e}). Open Updates to check."));
            err.set_visible(true);
        }
    }
}

// --- per-network encrypted-DNS exception --------------------------------------

/// The active network connection's NetworkManager name (not loopback/bridges).
fn active_connection() -> Option<String> {
    let out = std::process::Command::new("nmcli")
        .args(["-t", "-f", "NAME,TYPE", "connection", "show", "--active"]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().find_map(|l| {
        let (name, ty) = l.rsplit_once(':')?;
        matches!(ty, "802-11-wireless" | "802-3-ethernet" | "gsm" | "wifi" | "ethernet")
            .then(|| name.replace("\\:", ":"))
    })
}

/// nmcli's terse output writes ':' as "\\:" and a backslash as "\\\\".
fn unescape_nmcli(field: &str) -> String {
    let mut out = String::with_capacity(field.len());
    let mut chars = field.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() { out.push(n); }
        } else {
            out.push(c);
        }
    }
    out
}

/// The network interface a connection is active on.
fn connection_device(conn: &str) -> Option<String> {
    let out = std::process::Command::new("nmcli")
        .args(["-t", "-f", "NAME,DEVICE", "connection", "show", "--active"]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().find_map(|l| {
        let (name, dev) = l.rsplit_once(':')?;
        (unescape_nmcli(name) == conn && !dev.is_empty()).then(|| unescape_nmcli(dev))
    })
}

/// Turn encrypted DNS back on for a connection paused for its sign-in page:
/// re-apply the saved profile to the running connection.
fn resume_encrypted_dns(conn: &str) -> Result<(), String> {
    let dev = connection_device(conn).ok_or_else(|| "Could not find the network interface for this connection.".to_string())?;
    resume_encrypted_dns_with(&dev, |args| {
        std::process::Command::new("nmcli").args(args)
            .status().map(|s| s.success()).unwrap_or(false)
    })
}

fn resume_encrypted_dns_with(dev: &str, mut run: impl FnMut(&[&str]) -> bool) -> Result<(), String> {
    if run(&["device", "reapply", dev]) {
        Ok(())
    } else {
        Err("Could not turn encrypted DNS back on. Recheck the connection before retrying.".into())
    }
}

/// Allow (or stop allowing) unencrypted DNS on one connection. NetworkManager
/// asks for permission itself; arkad keeps every other network strict.
fn set_dns_exception(conn: &str, allow: bool) -> Result<(), String> {
    set_dns_exception_with(conn, allow, |args| {
        std::process::Command::new("nmcli").args(args)
            .status().map(|s| s.success()).unwrap_or(false)
    })
}

fn set_dns_exception_with(conn: &str, allow: bool, mut run: impl FnMut(&[&str]) -> bool) -> Result<(), String> {
    let value = if allow { "no" } else { "default" };
    if !run(&["connection", "modify", conn, "connection.dns-over-tls", value]) {
        return Err("Could not save the DNS setting. Recheck the connection settings before retrying.".into());
    }
    if !run(&["connection", "up", conn]) {
        return Err("The DNS setting was saved, but reconnecting failed. It will apply when this connection next activates. Check the network settings.".into());
    }
    Ok(())
}

#[cfg(test)]
mod dns_resume_tests {
    use super::{resume_encrypted_dns_with, summary_title, unescape_nmcli, Row};

    #[test]
    fn nmcli_escapes_are_undone() {
        assert_eq!(unescape_nmcli("Cafe\\: Free"), "Cafe: Free");
        assert_eq!(unescape_nmcli("a\\\\b"), "a\\b");
        assert_eq!(unescape_nmcli("plain"), "plain");
    }

    #[test]
    fn turning_encrypted_dns_back_on_reapplies_the_running_connection() {
        let mut calls = Vec::new();
        assert!(resume_encrypted_dns_with("wlp2s0", |a| { calls.push(a.join(" ")); true }).is_ok());
        assert_eq!(calls, ["device reapply wlp2s0"]);
        assert!(resume_encrypted_dns_with("wlp2s0", |_| false).is_err());
    }

    #[test]
    fn a_paused_dns_row_needs_attention_and_is_never_counted_as_in_place() {
        use Row::*;
        assert_eq!(summary_title(&[Paused, Configured, Configured, Configured, Configured, Configured]),
                   "5 of 6 in place, 1 needs attention");
    }
}

#[cfg(test)]
mod dns_exception_tests {
    use super::set_dns_exception_with;
    #[test]
    fn failed_reconnect_reports_the_saved_change() {
        let mut calls = 0;
        let err = set_dns_exception_with("test", true, |_| { calls += 1; calls == 1 }).unwrap_err();
        assert_eq!(calls, 2);
        assert!(err.contains("was saved"));
        assert!(!err.contains("Nothing was changed"));
    }
    #[test]
    fn failed_save_does_not_reconnect() {
        let mut calls = 0;
        assert!(set_dns_exception_with("test", true, |_| { calls += 1; false }).is_err());
        assert_eq!(calls, 1);
    }
    #[test]
    fn both_choices_save_before_reconnecting() {
        for (allow, value) in [(true, "no"), (false, "default")] {
            let mut calls = Vec::new();
            assert!(set_dns_exception_with("test", allow, |args| {
                calls.push(args.iter().map(|v| v.to_string()).collect::<Vec<_>>()); true
            }).is_ok());
            assert_eq!(calls[0], ["connection", "modify", "test", "connection.dns-over-tls", value]);
            assert_eq!(calls[1], ["connection", "up", "test"]);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum DnsMode {
    Allow,
    Restore,
    Resume,
}

type DnsTarget = std::rc::Rc<std::cell::RefCell<Option<(DnsMode, String)>>>;

/// What the box under the list offers for arkad's DNS status. arkad decides
/// whether lookups work; the dashboard does not run any lookup of its own.
fn dns_box_mode(status: &DnsStatus) -> Option<DnsMode> {
    match status {
        DnsStatus::PausedForSignIn => Some(DnsMode::Resume),
        DnsStatus::ForcedPlaintext => Some(DnsMode::Restore),
        DnsStatus::ServerUnreachable => Some(DnsMode::Allow),
        DnsStatus::Offline => Some(DnsMode::Allow),
        _ => None,
    }
}

/// The server's name from arkad's resolver drop-in ("DNS=9.9.9.9#dns.quad9.net"):
/// the name after the '#', else the address, else None.
fn dns_server_name(conf: &str) -> Option<String> {
    let line = conf.lines().find_map(|l| l.trim().strip_prefix("DNS="))?;
    let first = line.split_whitespace().next()?;
    let (addr, name) = first.split_once('#').unwrap_or((first, ""));
    let shown = if name.is_empty() { addr } else { name };
    (!shown.is_empty()).then(|| shown.chars().filter(|c| !c.is_control()).take(64).collect())
}

fn dns_server_label() -> String {
    std::fs::read_to_string("/etc/systemd/resolved.conf.d/99-arkad-dot.conf").ok()
        .and_then(|c| dns_server_name(&c))
        .unwrap_or_else(|| "the DNS server".to_string())
}

/// What a network that can see lookups learns if the user takes the exception.
const DNS_ALLOW_COST: &str = "If you allow unencrypted DNS on this network only, that network can see which sites you look up.";

fn dns_box_note(status: &DnsStatus, mode: DnsMode, conn: &str, server: &str) -> String {
    if *status == DnsStatus::Offline {
        return format!("A test lookup failed and the DNS server couldn't be connected to. This network may have no internet access, need a sign-in page, or block that server. {DNS_ALLOW_COST}");
    }
    match mode {
        DnsMode::Resume => format!("Encrypted DNS paused on \u{201c}{conn}\u{201d} for its sign-in page."),
        DnsMode::Allow => format!(
            "Encrypted DNS is set up, but a test lookup through its server ({server}) failed on this network, so apps \
             may fail to load or install. The network may block encrypted DNS. {DNS_ALLOW_COST}"),
        DnsMode::Restore => format!("Unencrypted DNS is allowed on \u{201c}{conn}\u{201d}."),
    }
}

fn dns_box_button(mode: DnsMode) -> &'static str {
    match mode {
        DnsMode::Resume => "Turn encrypted DNS back on",
        DnsMode::Allow => "Allow on this network only",
        DnsMode::Restore => "Require encryption here again",
    }
}

fn update_dns_box(s: &DashboardState, bx: &gtk4::Box, note: &gtk4::Label, btn: &gtk4::Button, target: &DnsTarget) {
    let mode = if s.available { dns_box_mode(&s.dns_status) } else { None };
    let Some(mode) = mode else {
        bx.set_visible(false);
        DNS_BOX_LAST.with(|l| l.set((0, None)));
        return;
    };
    // The connection name is looked up (nmcli) at most every 30 s while the
    // state stays the same, not on every refresh.
    let now = now_secs();
    if DNS_BOX_LAST.with(|l| { let (t, m) = l.get(); now.saturating_sub(t) < 30 && m == Some(mode) }) { return; }
    DNS_BOX_LAST.with(|l| l.set((now, Some(mode))));
    let status = s.dns_status.clone();
    let (bx, note, btn, target) = (bx.clone(), note.clone(), btn.clone(), target.clone());
    glib::spawn_future_local(async move {
        let (conn, server) = gtk4::gio::spawn_blocking(move || {
            let conn = active_connection();
            (conn, if mode == DnsMode::Allow { dns_server_label() } else { String::new() })
        }).await.unwrap_or((None, String::new()));
        let Some(conn) = conn else { bx.set_visible(false); return };
        note.set_text(&dns_box_note(&status, mode, &conn, &server));
        btn.set_label(dns_box_button(mode));
        *target.borrow_mut() = Some((mode, conn));
        bx.set_visible(true);
    });
}

thread_local!(static DNS_BOX_LAST: std::cell::Cell<(u64, Option<DnsMode>)> = const { std::cell::Cell::new((0, None)) });

#[cfg(test)]
mod dns_status_tests {
    use super::*;

    #[test]
    fn each_dns_status_has_its_row_and_only_encrypted_is_configured() {
        assert_eq!(dns_row(&DnsStatus::Encrypted), Row::Configured);
        assert_eq!(dns_row(&DnsStatus::ServerUnreachable), Row::Blocked);
        assert_eq!(dns_row(&DnsStatus::Offline), Row::Blocked);
        assert_eq!(dns_row(&DnsStatus::PausedForSignIn), Row::Paused);
        assert_eq!(dns_row(&DnsStatus::ForcedPlaintext), Row::OffHere);
        assert_eq!(dns_row(&DnsStatus::Unknown("x".into())), Row::Checking);
        for d in [DnsStatus::Plaintext, DnsStatus::Degraded, DnsStatus::Error] {
            assert_eq!(dns_row(&d), Row::Attention);
        }
    }

    #[test]
    fn neither_new_state_lets_the_summary_say_six_of_six() {
        use Row::*;
        let rest = [Configured; 5];
        let with = |d: Row| { let mut v = vec![d]; v.extend(rest); v };
        assert_eq!(summary_title(&with(dns_row(&DnsStatus::ServerUnreachable))), "5 of 6 in place, 1 needs attention");
        assert_eq!(summary_title(&with(dns_row(&DnsStatus::Offline))), "5 of 6 in place, 1 needs attention");
    }

    #[test]
    fn the_box_follows_arkads_status_and_the_wording_is_exact() {
        assert_eq!(dns_box_mode(&DnsStatus::Encrypted), None);
        assert_eq!(dns_box_mode(&DnsStatus::Plaintext), None);
        assert_eq!(dns_box_mode(&DnsStatus::Unknown("Initializing".into())), None);
        assert_eq!(dns_box_mode(&DnsStatus::ServerUnreachable), Some(DnsMode::Allow));
        assert_eq!(dns_box_mode(&DnsStatus::Offline), Some(DnsMode::Allow));
        assert_eq!(dns_box_mode(&DnsStatus::PausedForSignIn), Some(DnsMode::Resume));
        assert_eq!(dns_box_mode(&DnsStatus::ForcedPlaintext), Some(DnsMode::Restore));
        assert_eq!(dns_box_note(&DnsStatus::ServerUnreachable, DnsMode::Allow, "Cafe", "dns.quad9.net"),
            "Encrypted DNS is set up, but a test lookup through its server (dns.quad9.net) failed on this network, so apps may fail to load or install. The network may block encrypted DNS. If you allow unencrypted DNS on this network only, that network can see which sites you look up.");
        assert_eq!(dns_box_button(DnsMode::Allow), "Allow on this network only");
        assert_eq!(dns_box_note(&DnsStatus::Offline, DnsMode::Allow, "Cafe", ""),
            "A test lookup failed and the DNS server couldn't be connected to. This network may have no internet access, need a sign-in page, or block that server. If you allow unencrypted DNS on this network only, that network can see which sites you look up.");
    }

    #[test]
    fn the_server_name_comes_from_the_resolver_drop_in() {
        assert_eq!(dns_server_name("[Resolve]\nDNS=9.9.9.9#dns.quad9.net\nDNSOverTLS=yes\n").as_deref(), Some("dns.quad9.net"));
        assert_eq!(dns_server_name("[Resolve]\nDNS=9.9.9.9\n").as_deref(), Some("9.9.9.9"));
        assert_eq!(dns_server_name("[Resolve]\nDNSOverTLS=yes\n"), None);
        assert_eq!(dns_server_name("DNS=\n"), None);
    }
}

#[cfg(test)]
mod category_label_tests {
    use super::category_label;

    #[test]
    fn activity_uses_the_same_names_as_the_overview_and_the_tray() {
        assert_eq!(category_label("hostname"), "Computer name");
        assert_eq!(category_label("ipv6"), "Temporary IPv6 addresses");
        assert_eq!(category_label("mac"), "Private network address");
        assert_eq!(category_label("dns"), "Encrypted DNS");
        assert_eq!(category_label("sandbox"), "Sandboxed browser");
    }

    #[test]
    fn an_unknown_category_is_shown_as_logged() {
        assert_eq!(category_label("somethingnew"), "somethingnew");
    }
}

#[cfg(test)]
mod verdict_badge_tests {
    use super::verdict_badge_text;

    #[test]
    fn normal_says_now_only_when_an_estimate_is_listed() {
        assert_eq!(verdict_badge_text("Normal", true), "Normal now");
        assert_eq!(verdict_badge_text("Normal", false), "Normal");
    }

    #[test]
    fn other_verdicts_are_never_reworded() {
        assert_eq!(verdict_badge_text("Warning", true), "Warning");
        assert_eq!(verdict_badge_text("Critical", true), "Critical");
    }
}

#[cfg(test)]
mod firewall_detail_tests {
    use super::firewall_detail;

    #[test]
    fn mentions_mdns_only_when_it_is_allowed() {
        assert!(!firewall_detail(false).contains("mDNS"));
        assert!(firewall_detail(true).contains("except mDNS messages"));
        for text in [firewall_detail(true), firewall_detail(false)] {
            for word in ["secure", "private", "protect", "anonymous"] {
                assert!(!text.to_lowercase().contains(word), "{word} in {text}");
            }
        }
    }
}
