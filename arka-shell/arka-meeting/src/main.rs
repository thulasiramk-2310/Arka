//! arka-meeting: the meeting mode agent.
//!
//! `run` takes up to three inhibits (Do Not Disturb, screen hold, power hold)
//! and then publishes `org.arka.Meeting1`. A server that is missing, or has no
//! Inhibit method, is skipped and picked up if it (re)appears; a server that
//! refuses makes the start fail. The agent never bus-activates a server.
//! While on it also pauses Baloo indexing and stops the Discover update notifier
//! (only if they are running, each recorded in a marker so `restore` can undo it),
//! reminds once after three hours, and publishes which holds it really has.
//! `restore` (the unit's ExecStopPost) undoes the markers, needs no D-Bus and can
//! run any number of times.

use futures_util::stream::{select_all, StreamExt};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zbus::proxy::{CacheProperties, MethodFlags};
use zbus::zvariant::Value;
use zbus::Connection;

// Everything that names this product, or that a person reads, lives in this block.
// A rename of the product changes it here and nowhere else.
const BUS_NAME: &str = "org.arka.Meeting1";
const OBJ_PATH: &str = "/org/arka/Meeting1";
const APP_NAME: &str = "ArkaOS Settings";
const REASON: &str = "Meeting mode";
/// Plasma's Notifications.Inhibit takes a desktop entry, not a display name.
const DESKTOP_ENTRY: &str = "org.arka.settings";
const NOTIFY_ICON: &str = "arka-settings";
const SERVICE_UNIT: &str = "arka-meeting.service";
/// Directory under $XDG_RUNTIME_DIR that holds the markers.
const MARKER_DIR: &str = "arka";
const BALOO_MARKER: &str = "meeting-baloo";
const UNIT_MARKER_PREFIX: &str = "meeting-unit-";
/// User units stopped while meeting mode is on, if they are running.
/// TODO-VM: confirm the Discover notifier unit name on Fedora 44 (plan, step 0).
const STOP_UNITS: &[&str] = &["app-org.kde.discover.notifier@autostart.service"];
const REMINDER_SUMMARY: &str = "Meeting mode is still on";
const REMINDER_BODY: &str =
    "It has been on for 3 hours. Notifications are still held and updates are waiting.";
const REMINDER_ACTION_KEY: &str = "turn-off";
const REMINDER_ACTION_LABEL: &str = "Turn off";
const DEFAULT_REMIND_SECS: u64 = 3 * 60 * 60;
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
const CMD_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Notifications,
    ScreenSaver,
    Power,
}

struct Service {
    kind: Kind,
    name: &'static str,
    /// Object paths to try in order.
    paths: &'static [&'static str],
    iface: &'static str,
}

const SERVICES: [Service; 3] = [
    Service {
        kind: Kind::Notifications,
        name: "org.freedesktop.Notifications",
        paths: &["/org/freedesktop/Notifications"],
        iface: "org.freedesktop.Notifications",
    },
    Service {
        kind: Kind::ScreenSaver,
        name: "org.freedesktop.ScreenSaver",
        paths: &["/org/freedesktop/ScreenSaver", "/ScreenSaver"],
        iface: "org.freedesktop.ScreenSaver",
    },
    Service {
        kind: Kind::Power,
        name: "org.freedesktop.PowerManagement",
        paths: &["/org/freedesktop/PowerManagement/Inhibit"],
        iface: "org.freedesktop.PowerManagement.Inhibit",
    },
];

/// One inhibit we hold: the server that issued the cookie, and where.
#[derive(Clone, Debug, PartialEq)]
struct Held {
    owner: String,
    path: &'static str,
    cookie: u32,
}

/// Why an Inhibit call did not give us a cookie.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Class {
    /// Nothing owns the name.
    Absent,
    /// Something owns the name but has no such object, interface or method.
    Unsupported,
    /// A server that is there said no, or did not answer.
    Refused,
}

fn classify_name(error_name: &str) -> Class {
    match error_name.strip_prefix("org.freedesktop.DBus.Error.") {
        Some("ServiceUnknown" | "NameHasNoOwner") => Class::Absent,
        Some("UnknownMethod" | "UnknownInterface" | "UnknownObject") => Class::Unsupported,
        _ => Class::Refused,
    }
}

fn classify(e: &zbus::Error) -> Class {
    match e {
        zbus::Error::MethodError(name, _, _) => classify_name(name.as_str()),
        zbus::Error::FDO(f) => classify_name(zbus::DBusError::name(f.as_ref()).as_str()),
        _ => Class::Refused,
    }
}

/// A NameOwnerChanged with a non-empty new owner means the server (re)started.
/// Inhibit again unless we already hold a cookie from exactly that owner.
fn should_reinhibit(held: Option<&Held>, new_owner: &str) -> bool {
    !new_owner.is_empty() && held.map(|h| h.owner != new_owner).unwrap_or(true)
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

struct Meeting {
    since: u64,
    /// Which holds the agent really has. A server that is missing or has no
    /// Inhibit method is not held, and a UI must not say it is.
    dnd: bool,
    screen: bool,
    power: bool,
}

#[zbus::interface(name = "org.arka.Meeting1")]
impl Meeting {
    #[zbus(property)]
    fn active(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn since(&self) -> u64 {
        self.since
    }
    #[zbus(property)]
    fn do_not_disturb(&self) -> bool {
        self.dnd
    }
    #[zbus(property)]
    fn screen_hold(&self) -> bool {
        self.screen
    }
    #[zbus(property)]
    fn power_hold(&self) -> bool {
        self.power
    }
}

/// Publish the current holds and emit PropertiesChanged for what changed.
async fn sync_props(conn: &Connection, held: &[Option<Held>; 3]) {
    let Ok(iref) = conn.object_server().interface::<_, Meeting>(OBJ_PATH).await else { return };
    let mut m = iref.get_mut().await;
    let em = iref.signal_emitter();
    let (d, s, p) = (held[0].is_some(), held[1].is_some(), held[2].is_some());
    if m.dnd != d {
        m.dnd = d;
        let _ = m.do_not_disturb_changed(em).await;
    }
    if m.screen != s {
        m.screen = s;
        let _ = m.screen_hold_changed(em).await;
    }
    if m.power != p {
        m.power = p;
        let _ = m.power_hold_changed(em).await;
    }
}

/// Time for the one reminder: once, and only after `remind_secs` of wall-clock time.
fn due(since: u64, now: u64, remind_secs: u64, reminded: bool) -> bool {
    !reminded && now >= since.saturating_add(remind_secs)
}

fn remind_secs() -> u64 {
    std::env::var("ARKA_MEETING_REMIND_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_REMIND_SECS)
}

// ---- Extras: Baloo and user units, undone by `restore` ----

fn marker_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty())?;
    Some(Path::new(&base).join(MARKER_DIR))
}

fn unit_marker(dir: &Path, unit: &str) -> PathBuf {
    dir.join(format!("{UNIT_MARKER_PREFIX}{unit}"))
}

/// A unit name we are willing to hand to systemctl: no spaces, no leading dash.
fn valid_unit(u: &str) -> bool {
    u.ends_with(".service")
        && !u.starts_with('-')
        && u.chars().all(|c| c.is_ascii_alphanumeric() || "@._:-\\".contains(c))
}

/// `balooctl6 status` says the indexer runs and is not suspended.
/// TODO-VM: confirm the exact wording on Fedora 44 (plan, step 0).
fn baloo_running(status: &str) -> bool {
    let t = status.to_lowercase();
    t.contains("is running") && !t.contains("not running") && !t.contains("suspended")
}

fn make_dir_private(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

/// Run a command with a time limit. Returns (exit ok, stdout); None if it could not run.
fn run_cmd(path: Option<&OsStr>, prog: &str, args: &[&str]) -> Option<(bool, String)> {
    let mut c = Command::new(prog);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let Some(p) = path {
        c.env("PATH", p);
    }
    let mut child = c.spawn().ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let mut out = String::new();
                if let Some(mut so) = child.stdout.take() {
                    use std::io::Read;
                    let _ = so.read_to_string(&mut out);
                }
                return Some((st.success(), out));
            }
            Ok(None) if start.elapsed() < CMD_TIMEOUT => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Pause what is running and write a marker for each thing paused. Skips quietly
/// when a tool or unit is missing, and does nothing without a runtime directory
/// (no marker would mean no way back).
fn start_extras(dir: Option<&Path>, path: Option<&OsStr>) {
    let Some(dir) = dir else { return };
    if make_dir_private(dir).is_err() {
        return;
    }
    if let Some((true, out)) = run_cmd(path, "balooctl6", &["status"]) {
        if baloo_running(&out) {
            let marker = dir.join(BALOO_MARKER);
            if std::fs::write(&marker, b"1").is_ok()
                && !matches!(run_cmd(path, "balooctl6", &["suspend"]), Some((true, _)))
            {
                let _ = std::fs::remove_file(&marker);
            }
        }
    }
    for unit in STOP_UNITS {
        if !valid_unit(unit) {
            continue;
        }
        if matches!(run_cmd(path, "systemctl", &["--user", "is-active", "--quiet", unit]), Some((true, _))) {
            let marker = unit_marker(dir, unit);
            if std::fs::write(&marker, unit.as_bytes()).is_ok()
                && !matches!(run_cmd(path, "systemctl", &["--user", "stop", unit]), Some((true, _)))
            {
                let _ = std::fs::remove_file(&marker);
            }
        }
    }
}

/// Undo `start_extras`. No D-Bus, safe to run twice, always succeeds.
fn restore_with(dir: Option<&Path>, path: Option<&OsStr>) {
    let Some(dir) = dir else { return };
    let marker = dir.join(BALOO_MARKER);
    if marker.exists() {
        run_cmd(path, "balooctl6", &["resume"]);
        let _ = std::fs::remove_file(&marker);
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut units: Vec<(PathBuf, String)> = rd
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(UNIT_MARKER_PREFIX))
        .map(|e| {
            let unit = std::fs::read_to_string(e.path()).unwrap_or_default().trim().to_string();
            (e.path(), unit)
        })
        .collect();
    units.sort();
    // Only bring a notifier back into a session that is still there.
    let session_up = !units.is_empty()
        && matches!(
            run_cmd(path, "systemctl", &["--user", "is-active", "--quiet", "graphical-session.target"]),
            Some((true, _))
        );
    for (file, unit) in units {
        if session_up && valid_unit(&unit) {
            run_cmd(path, "systemctl", &["--user", "start", &unit]);
        }
        let _ = std::fs::remove_file(file);
    }
}

async fn blocking<F: FnOnce() + Send + 'static>(f: F) {
    let _ = tokio::task::spawn_blocking(f).await;
}

/// Show the reminder once. Returns the notification id and the server that sent it.
async fn remind(conn: &Connection) -> Option<(u32, String)> {
    let owner: String = call(
        conn,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "GetNameOwner",
        &("org.freedesktop.Notifications",),
    )
    .await
    .ok()?;
    let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
    // Urgency 2 so the reminder passes our own Do Not Disturb.
    hints.insert("urgency", Value::U8(2));
    hints.insert("desktop-entry", Value::from(DESKTOP_ENTRY));
    let actions = vec![REMINDER_ACTION_KEY, REMINDER_ACTION_LABEL];
    let id: u32 = call(
        conn,
        &owner,
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "Notify",
        &(APP_NAME, 0u32, NOTIFY_ICON, REMINDER_SUMMARY, REMINDER_BODY, actions, hints, -1i32),
    )
    .await
    .map_err(|e| tracing::warn!("reminder not shown: {e}"))
    .ok()?;
    Some((id, owner))
}

/// ActionInvoked from exactly the server that showed the reminder.
async fn watch_actions(conn: &Connection, owner: &str) -> Option<zbus::proxy::SignalStream<'static>> {
    let proxy: zbus::Proxy<'static> = zbus::proxy::Builder::new(conn)
        .destination(owner.to_string())
        .ok()?
        .path("/org/freedesktop/Notifications")
        .ok()?
        .interface("org.freedesktop.Notifications")
        .ok()?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .ok()?;
    proxy.receive_signal("ActionInvoked").await.ok()
}

async fn next_action(s: &mut Option<zbus::proxy::SignalStream<'static>>) -> Option<(u32, String)> {
    match s {
        Some(st) => {
            let msg = st.next().await?;
            msg.body().deserialize::<(u32, String)>().ok()
        }
        None => std::future::pending().await,
    }
}

/// "Turn off": ask the user manager to stop this unit. Outside systemd just return
/// and let the caller leave its loop.
async fn stop_self(conn: &Connection) {
    if std::env::var_os("INVOCATION_ID").is_none() {
        return;
    }
    let r: zbus::Result<zbus::zvariant::OwnedObjectPath> = call(
        conn,
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
        "StopUnit",
        &(SERVICE_UNIT, "replace"),
    )
    .await;
    if let Err(e) = r {
        tracing::warn!("StopUnit failed: {e}");
    }
}

/// One method call that never bus-activates and never waits forever.
async fn call<B, R>(
    conn: &Connection,
    dest: &str,
    path: &str,
    iface: &str,
    method: &str,
    body: &B,
) -> zbus::Result<R>
where
    B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
    R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    let proxy: zbus::Proxy<'_> = zbus::proxy::Builder::new(conn)
        .destination(dest)?
        .path(path)?
        .interface(iface)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let reply = proxy.call_with_flags(method, MethodFlags::NoAutoStart.into(), body);
    match tokio::time::timeout(CALL_TIMEOUT, reply).await {
        Ok(r) => r?.ok_or_else(|| zbus::Error::Failure("no reply".into())),
        Err(_) => Err(zbus::Error::Failure(format!("{method} timed out"))),
    }
}

/// Call Inhibit on one service, trying each of its object paths.
async fn inhibit(conn: &Connection, svc: &Service) -> Result<Held, (Class, zbus::Error)> {
    let fail = |e: zbus::Error| (classify(&e), e);
    // Address the unique owner, so the cookie is tied to a known server.
    let owner: String = call(
        conn,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "GetNameOwner",
        &(svc.name,),
    )
    .await
    .map_err(fail)?;

    let mut last = (Class::Unsupported, zbus::Error::Unsupported);
    for &path in svc.paths {
        let r: zbus::Result<u32> = match svc.kind {
            Kind::Notifications => {
                let hints: HashMap<&str, Value<'_>> = HashMap::new();
                call(conn, &owner, path, svc.iface, "Inhibit", &(DESKTOP_ENTRY, REASON, hints)).await
            }
            Kind::ScreenSaver | Kind::Power => {
                call(conn, &owner, path, svc.iface, "Inhibit", &(APP_NAME, REASON)).await
            }
        };
        match r {
            Ok(cookie) => return Ok(Held { owner, path, cookie }),
            Err(e) => {
                last = fail(e);
                if last.0 != Class::Unsupported {
                    break;
                }
            }
        }
    }
    Err(last)
}

async fn uninhibit(conn: &Connection, svc: &Service, held: &Held) {
    let r: zbus::Result<()> =
        call(conn, &held.owner, held.path, svc.iface, "UnInhibit", &(held.cookie,)).await;
    if let Err(e) = r {
        tracing::debug!("UnInhibit {} failed (ignored): {e}", svc.name);
    }
}

async fn release_all(conn: &Connection, held: &[Option<Held>; 3]) {
    for (svc, h) in SERVICES.iter().zip(held.iter()) {
        if let Some(h) = h {
            uninhibit(conn, svc, h).await;
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Leftovers from a crash: put them back before taking anything new.
    blocking(|| restore_with(marker_dir().as_deref(), None)).await;
    let conn = Connection::session().await?;

    // Subscribe before inhibiting so a restart in between is not missed.
    let dbus = zbus::fdo::DBusProxy::new(&conn).await?;
    // One match per server name, so other bus clients do not wake the agent.
    let mut streams = Vec::new();
    for svc in &SERVICES {
        streams.push(dbus.receive_name_owner_changed_with_args(&[(0, svc.name)]).await?);
    }
    let mut owner_changes = select_all(streams);

    let mut held: [Option<Held>; 3] = [None, None, None];
    for (i, svc) in SERVICES.iter().enumerate() {
        match inhibit(&conn, svc).await {
            Ok(h) => {
                tracing::info!("inhibit {} ok (cookie {})", svc.name, h.cookie);
                held[i] = Some(h);
            }
            Err((Class::Refused, e)) => {
                tracing::error!("inhibit {} refused: {e}", svc.name);
                release_all(&conn, &held).await;
                return Err(format!("inhibit refused: {}", svc.name).into());
            }
            Err((class, e)) => tracing::warn!("{} not held ({class:?}): {e}", svc.name),
        }
    }

    blocking(|| start_extras(marker_dir().as_deref(), None)).await;

    let since = unix_now();
    conn.object_server()
        .at(
            OBJ_PATH,
            Meeting {
                since,
                dnd: held[0].is_some(),
                screen: held[1].is_some(),
                power: held[2].is_some(),
            },
        )
        .await?;
    if let Err(e) = conn.request_name(BUS_NAME).await {
        tracing::error!("could not take {BUS_NAME}: {e}");
        release_all(&conn, &held).await;
        blocking(|| restore_with(marker_dir().as_deref(), None)).await;
        return Err(e.into());
    }
    tracing::info!("meeting mode on since {since}");

    let remind_after = remind_secs();
    let mut reminded = false;
    let mut reminder: Option<u32> = None;
    let mut actions: Option<zbus::proxy::SignalStream<'static>> = None;
    let mut tick = tokio::time::interval(Duration::from_secs(remind_after.min(60)));

    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut int = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    loop {
        tokio::select! {
            _ = term.recv() => break,
            _ = int.recv() => break,
            _ = tick.tick() => {
                if due(since, unix_now(), remind_after, reminded) {
                    reminded = true;
                    if let Some((id, owner)) = remind(&conn).await {
                        tracing::info!("reminder shown (id {id})");
                        reminder = Some(id);
                        actions = watch_actions(&conn, &owner).await;
                    }
                }
            }
            act = next_action(&mut actions) => {
                match act {
                    Some((id, key)) if Some(id) == reminder && key == REMINDER_ACTION_KEY => {
                        tracing::info!("turned off from the reminder");
                        stop_self(&conn).await;
                        break;
                    }
                    Some(_) => {}
                    None => actions = None,
                }
            }
            ev = owner_changes.next() => {
                let Some(ev) = ev else { break };
                let Ok(args) = ev.args() else { continue };
                let Some(i) = SERVICES.iter().position(|s| s.name == args.name().as_str()) else { continue };
                let old_owner = args.old_owner().as_ref().map(|o| o.to_string()).unwrap_or_default();
                let new_owner = args.new_owner().as_ref().map(|o| o.to_string()).unwrap_or_default();
                if should_reinhibit(held[i].as_ref(), &new_owner) {
                    // The old owner is gone, so its cookie is stale: drop it, do not UnInhibit.
                    held[i] = None;
                    match inhibit(&conn, &SERVICES[i]).await {
                        Ok(h) => {
                            tracing::info!("re-inhibit {} ok (cookie {})", SERVICES[i].name, h.cookie);
                            held[i] = Some(h);
                        }
                        Err((class, e)) => {
                            tracing::warn!("re-inhibit {} failed ({class:?}): {e}", SERVICES[i].name)
                        }
                    }
                } else if new_owner.is_empty() && held[i].as_ref().is_some_and(|h| h.owner == old_owner) {
                    tracing::info!("{} left the bus", SERVICES[i].name);
                    held[i] = None;
                }
                sync_props(&conn, &held).await;
            }
        }
    }

    tracing::info!("stopping");
    release_all(&conn, &held).await;
    let _ = conn.release_name(BUS_NAME).await;
    // Under systemd, ExecStopPost runs `restore`. On its own, do it here.
    if std::env::var_os("INVOCATION_ID").is_none() {
        blocking(|| restore_with(marker_dir().as_deref(), None)).await;
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_ansi(false)
        .with_target(false)
        .without_time()
        .init();
    let code = match std::env::args().nth(1).as_deref() {
        Some("run") => match run().await {
            Ok(()) => 0,
            Err(e) => {
                tracing::error!("{e}");
                1
            }
        },
        Some("restore") => {
            restore_with(marker_dir().as_deref(), None);
            0
        }
        _ => {
            eprintln!("usage: arka-meeting run|restore");
            2
        }
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(o: &str) -> Held {
        Held { owner: o.into(), path: "/x", cookie: 7 }
    }

    #[test]
    fn reinhibit_on_new_owner() {
        assert!(should_reinhibit(Some(&h(":1.5")), ":1.9"));
    }
    #[test]
    fn no_reinhibit_same_owner() {
        assert!(!should_reinhibit(Some(&h(":1.5")), ":1.5"));
    }
    #[test]
    fn no_reinhibit_when_owner_leaves() {
        assert!(!should_reinhibit(Some(&h(":1.5")), ""));
        assert!(!should_reinhibit(None, ""));
    }
    #[test]
    fn inhibit_when_late_service_appears() {
        assert!(should_reinhibit(None, ":1.3"));
    }
    fn class(n: &str) -> Class {
        classify_name(&format!("org.freedesktop.DBus.Error.{n}"))
    }
    #[test]
    fn classify_absent() {
        assert_eq!(class("ServiceUnknown"), Class::Absent);
        assert_eq!(class("NameHasNoOwner"), Class::Absent);
    }
    #[test]
    fn classify_unsupported() {
        for n in ["UnknownMethod", "UnknownInterface", "UnknownObject"] {
            assert_eq!(class(n), Class::Unsupported, "{n}");
        }
    }
    #[test]
    fn classify_refused() {
        for n in ["Failed", "AccessDenied", "NoReply", "Timeout"] {
            assert_eq!(class(n), Class::Refused, "{n}");
        }
        assert_eq!(classify_name("com.example.UnknownMethod"), Class::Refused);
        assert_eq!(classify(&zbus::Error::Failure("Inhibit timed out".into())), Class::Refused);
    }
    #[test]
    fn classify_fdo_variant() {
        let e = zbus::Error::FDO(Box::new(zbus::fdo::Error::NameHasNoOwner("x".into())));
        assert_eq!(classify(&e), Class::Absent);
    }

    #[test]
    fn due_only_once_and_after_the_wait() {
        assert!(!due(100, 100 + 10799, 10800, false));
        assert!(due(100, 100 + 10800, 10800, false));
        assert!(!due(100, 100 + 20000, 10800, true));
        assert!(!due(u64::MAX, 5, 10, false));
    }
    #[test]
    fn marker_paths() {
        let d = Path::new("/run/user/1000/arka");
        assert_eq!(unit_marker(d, "a.service"), d.join("meeting-unit-a.service"));
    }
    #[test]
    fn unit_names() {
        assert!(valid_unit("app-org.kde.discover.notifier@autostart.service"));
        assert!(!valid_unit("--now"));
        assert!(!valid_unit("a b.service"));
        assert!(!valid_unit("x.timer"));
    }
    #[test]
    fn baloo_status_text() {
        assert!(baloo_running("Baloo File Indexer is running\nIndexer state: Idle"));
        assert!(!baloo_running("Baloo File Indexer is not running"));
        assert!(!baloo_running("Baloo File Indexer is running\nIndexer state: Suspended"));
        assert!(!baloo_running(""));
    }

    /// A scratch dir with fake balooctl6 and systemctl that log their arguments.
    struct Fakes {
        root: PathBuf,
    }
    impl Fakes {
        fn new(tag: &str, baloo_status: &str, active_units: &str) -> Self {
            let root = std::env::temp_dir().join(format!("arka-meeting-test-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("bin")).unwrap();
            let log = root.join("log");
            let script = |name: &str, body: String| {
                use std::os::unix::fs::PermissionsExt;
                let f = root.join("bin").join(name);
                std::fs::write(&f, format!("#!/bin/sh\necho \"{name} $*\" >> {}\n{body}\n", log.display())).unwrap();
                std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
            };
            script("balooctl6", format!("[ \"$1\" = status ] && echo '{baloo_status}'; exit 0"));
            // `is-active --quiet X` succeeds for the listed units and for the session target.
            script(
                "systemctl",
                format!("if [ \"$2\" = is-active ]; then case \" {active_units} \" in *\" $4 \"*) exit 0;; esac; exit 3; fi; exit 0"),
            );
            Fakes { root }
        }
        fn path(&self) -> std::ffi::OsString {
            self.root.join("bin").into_os_string()
        }
        fn dir(&self) -> PathBuf {
            self.root.join("run").join(MARKER_DIR)
        }
        fn log(&self) -> String {
            std::fs::read_to_string(self.root.join("log")).unwrap_or_default()
        }
    }
    impl Drop for Fakes {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    const NOTIFIER: &str = "app-org.kde.discover.notifier@autostart.service";

    #[test]
    fn extras_then_restore_is_idempotent() {
        let f = Fakes::new("a", "Baloo File Indexer is running", &format!("{NOTIFIER} graphical-session.target"));
        let (d, p) = (f.dir(), f.path());
        start_extras(Some(&d), Some(&p));
        assert!(d.join(BALOO_MARKER).exists());
        assert!(unit_marker(&d, NOTIFIER).exists());
        assert!(f.log().contains("balooctl6 suspend"));
        assert!(f.log().contains(&format!("systemctl --user stop {NOTIFIER}")));
        restore_with(Some(&d), Some(&p));
        let log = f.log();
        assert!(log.contains("balooctl6 resume"));
        assert!(log.contains(&format!("systemctl --user start {NOTIFIER}")));
        assert!(!d.join(BALOO_MARKER).exists());
        assert!(!unit_marker(&d, NOTIFIER).exists());
        restore_with(Some(&d), Some(&p));
        assert_eq!(f.log(), log, "second restore must do nothing");
    }
    #[test]
    fn nothing_running_nothing_touched() {
        let f = Fakes::new("b", "Baloo File Indexer is not running", "");
        let (d, p) = (f.dir(), f.path());
        start_extras(Some(&d), Some(&p));
        assert!(!d.join(BALOO_MARKER).exists());
        assert!(!unit_marker(&d, NOTIFIER).exists());
        assert!(!f.log().contains("suspend") && !f.log().contains("--user stop "));
        restore_with(Some(&d), Some(&p));
        assert!(!f.log().contains("resume") && !f.log().contains("--user start "));
    }
    #[test]
    fn restore_does_not_start_notifier_after_logout() {
        let f = Fakes::new("c", "Baloo File Indexer is running", NOTIFIER);
        let (d, p) = (f.dir(), f.path());
        start_extras(Some(&d), Some(&p));
        restore_with(Some(&d), Some(&p));
        assert!(!f.log().contains("--user start"));
        assert!(!unit_marker(&d, NOTIFIER).exists());
    }
    #[test]
    fn no_runtime_dir_means_no_changes() {
        let f = Fakes::new("d", "Baloo File Indexer is running", NOTIFIER);
        start_extras(None, Some(&f.path()));
        assert_eq!(f.log(), "");
    }
}
