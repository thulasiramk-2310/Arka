//! arka-priority: the app in front gets a larger share of the processor and the disk when apps compete.
//!
//! KWin tells this service which window is in front (`org.arka.Priority.Focused(pid)`, sent by the
//! `arka-focus` KWin script). The service finds the app's systemd unit and marks its cgroup the way GNOME
//! Shell does: the extended attribute `user.xdg.inactive-since` holds `-1` while the app is in front, and a
//! CLOCK_MONOTONIC timestamp in microseconds otherwise.
//!
//! Why the attribute and not `SetUnitProperties` (decided from evidence, 17 Dec 2026):
//! * uresourced is in the image (user service `uresourced.service`, `/etc/uresourced.conf` `[AppBoost]`
//!   ActiveCPUWeight=300 ActiveIOWeight=300). Its source (r-app-monitor.c, r-app-policy.c) watches every cgroup
//!   under `app.slice` with inotify (IN_ATTRIB), reads `xattr::xdg.inactive-since` through GIO (that is the
//!   `user.` namespace), and treats exactly the value `-1` as "active"; it then calls `SetUnitProperties`
//!   itself. KWin writes nothing, so without this service that boost never happens on ArkaOS.
//! * An ordinary user may write that attribute on the cgroups of its own apps: checked on a live cgroup2
//!   (kernel 7.1, scope owned by the user): set, read back, remove all worked without privileges.
//! * Two services setting CPUWeight on the same unit would fight; letting uresourced own the weights keeps
//!   one writer and the weights stay in `/etc/uresourced.conf`.
//! * Removing the attribute would NOT put an app back: uresourced keeps the old value when the attribute is
//!   missing. So "back to normal" is a fresh timestamp, never a removal.
//!
//! Fallback if the VM shows uresourced does not react: call the user manager's
//! `SetUnitProperties(unit, true, [CPUWeight, IOWeight])` instead (not built, nothing to fall back from yet).
//!
//! Only the unit directly under `app.slice` whose name starts with `app-` and ends in `.scope` or `.service`
//! is touched; desktop pieces (Plasma, xdg portals, KWin, the ArkaOS shell) are never marked.
//!
//! The same service also runs the battery saver, see `battery.rs`.

use std::ffi::CString;
mod battery;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use battery::{Applier, Backend, Saver};
use futures_util::stream::{self, select_all, Stream, StreamExt};
use tokio::sync::mpsc;
use zbus::zvariant::Value;
use zbus::{interface, Connection};

const BUS_NAME: &str = "org.arka.Priority";
const OBJ_PATH: &str = "/org/arka/Priority";
const ATTR: &str = "user.xdg.inactive-since";
const CGROUP_ROOT: &str = "/sys/fs/cgroup";
const DEBOUNCE: Duration = Duration::from_millis(300);
const RESCAN: Duration = Duration::from_secs(30);

/// Unit names (after `app-`, with `\x2d` unescaped) that are part of the desktop and are never marked.
const DENY_PREFIXES: &[&str] = &[
    "plasma", "org.kde.plasma", "xdg-", "kwin", "org.kde.kwin", "org.kde.kded", "org.kde.polkit",
    "polkit", "arka-", "org.arka.", "crystal-dock", "org.kde.crystal", "gmenudbusmenuproxy",
    "kdeconnect", "org.kde.kdeconnect", "at-spi", "pipewire", "wireplumber", "ibus", "fcitx",
];

/// What a pid is, as far as this service cares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The cgroup directory (below the cgroup root) of an app unit that may be marked.
    App(String),
    /// A desktop piece or something outside `app.slice`.
    Skip,
}

fn unescape(name: &str) -> String {
    name.replace("\\x2d", "-")
}

fn denied(unit: &str) -> bool {
    let bare = unescape(unit);
    let bare = bare.strip_prefix("app-").unwrap_or(&bare);
    DENY_PREFIXES.iter().any(|p| bare.starts_with(p))
}

/// True for the name of a unit that may be marked or limited: `app-*.scope` or `app-*.service`, not a
/// desktop piece.
pub fn eligible(unit: &str) -> bool {
    unit.starts_with("app-") && (unit.ends_with(".scope") || unit.ends_with(".service")) && !denied(unit)
}

/// Reads the cgroup v2 line of `/proc/<pid>/cgroup` (`0::/user.slice/.../app.slice/app-x.scope/main.scope`).
pub fn classify(proc_cgroup: &str) -> Target {
    let Some(path) = proc_cgroup.lines().find_map(|l| l.strip_prefix("0::")) else {
        return Target::Skip;
    };
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let Some(i) = parts.iter().position(|p| *p == "app.slice") else { return Target::Skip };
    // The unit must be the direct child of app.slice, inside the user's own manager.
    if !parts.iter().take(i).any(|p| p.starts_with("user@") && p.ends_with(".service")) {
        return Target::Skip;
    }
    let Some(unit) = parts.get(i + 1) else { return Target::Skip };
    if !eligible(unit) {
        return Target::Skip;
    }
    Target::App(parts[..=i + 1].join("/"))
}

pub fn target_for_pid(pid: i32) -> Target {
    if pid <= 0 {
        return Target::Skip;
    }
    match std::fs::read_to_string(format!("/proc/{pid}/cgroup")) {
        Ok(s) => classify(&s),
        Err(_) => Target::Skip, // the window's process is gone
    }
}

/// Writes the attribute on a cgroup directory. Abstracted so the logic can be tested without cgroupfs.
pub trait Marker {
    fn set(&mut self, cgroup_dir: &str, value: &str) -> std::io::Result<()>;
}

pub struct CgroupMarker;

fn cstr(path: &Path) -> std::io::Result<CString> {
    CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))
}

fn set_attr(path: &Path, value: &str) -> std::io::Result<()> {
    let c = cstr(path)?;
    let a = CString::new(ATTR).expect("no NUL");
    // SAFETY: valid NUL-terminated strings and a value buffer of the stated length.
    let r = unsafe { libc::setxattr(c.as_ptr(), a.as_ptr(), value.as_ptr().cast(), value.len(), 0) };
    if r == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn get_attr(path: &Path) -> Option<String> {
    let c = cstr(path).ok()?;
    let a = CString::new(ATTR).expect("no NUL");
    let mut buf = [0u8; 64];
    // SAFETY: valid strings; buf is writable for its full length.
    let n = unsafe { libc::getxattr(c.as_ptr(), a.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
    if n < 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&buf[..n as usize]).trim().to_string())
}

impl Marker for CgroupMarker {
    fn set(&mut self, cgroup_dir: &str, value: &str) -> std::io::Result<()> {
        set_attr(&Path::new(CGROUP_ROOT).join(cgroup_dir.trim_start_matches('/')), value)
    }
}

/// A crash or restart can leave apps marked as in front. Gives every direct child of `app_slice` that is
/// still marked `-1` a fresh timestamp; returns how many it cleared.
pub fn clear_stale(app_slice: &Path, now: i64) -> usize {
    let Ok(entries) = std::fs::read_dir(app_slice) else { return 0 };
    let mut cleared = 0;
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() && get_attr(&p).as_deref() == Some("-1") && set_attr(&p, &now.to_string()).is_ok() {
            tracing::info!("cleared stale front mark on {}", p.display());
            cleared += 1;
        }
    }
    cleared
}

fn own_app_slice() -> PathBuf {
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("{CGROUP_ROOT}/user.slice/user-{uid}.slice/user@{uid}.service/app.slice"))
}

fn monotonic_micros() -> i64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: ts is a valid out pointer.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec * 1_000_000 + ts.tv_nsec / 1000
}

/// Which app is marked active right now, and how to put it back.
pub struct Focus<M: Marker> {
    marker: M,
    now: fn() -> i64,
    active: Option<String>,
}

impl<M: Marker> Focus<M> {
    pub fn new(marker: M, now: fn() -> i64) -> Self {
        Focus { marker, now, active: None }
    }

    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }

    /// A window of `target` came to the front. Desktop pieces change nothing.
    pub fn focus(&mut self, target: Target) {
        let Target::App(dir) = target else { return };
        if self.active.as_deref() == Some(dir.as_str()) {
            return;
        }
        self.deactivate();
        match self.marker.set(&dir, "-1") {
            Ok(()) => self.active = Some(dir),
            Err(e) => tracing::warn!("could not mark {dir}: {e}"),
        }
    }

    /// Puts the marked app back to inactive: a fresh timestamp, because uresourced ignores a removed attribute.
    pub fn deactivate(&mut self) {
        if let Some(dir) = self.active.take() {
            let ts = (self.now)().to_string();
            if let Err(e) = self.marker.set(&dir, &ts) {
                // ENOENT: the app already exited and its cgroup is gone.
                tracing::debug!("could not release {dir}: {e}");
            }
        }
    }
}

/// Waits for a first value, then for `window` of quiet; returns the last value. None when the channel closed.
pub async fn debounce<T>(rx: &mut mpsc::UnboundedReceiver<T>, window: Duration) -> Option<T> {
    let mut last = rx.recv().await?;
    loop {
        match tokio::time::timeout(window, rx.recv()).await {
            Ok(Some(v)) => last = v,
            Ok(None) | Err(_) => return Some(last),
        }
    }
}

struct Priority {
    pid_tx: mpsc::UnboundedSender<i32>,
    manual_tx: mpsc::UnboundedSender<bool>,
    manual: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    can_manual: Arc<AtomicBool>,
}

#[interface(name = "org.arka.Priority")]
impl Priority {
    /// The process id of the window now in front. KWin sends a plain integer, so the argument is `i`.
    async fn focused(&self, pid: i32) {
        let _ = self.pid_tx.send(pid);
    }

    /// The battery saver switch (the manual flag). It can only be turned on while the laptop runs on battery,
    /// and plugging in clears it. The saver can also be on by itself on low battery; `Active` tells whether
    /// it is on right now.
    #[zbus(property)]
    async fn battery_saver(&self) -> bool {
        self.manual.load(Ordering::Relaxed)
    }

    #[zbus(property)]
    async fn set_battery_saver(&mut self, on: bool) -> zbus::fdo::Result<()> {
        if on && !self.can_manual.load(Ordering::Relaxed) {
            return Err(zbus::fdo::Error::Failed("only on battery".into()));
        }
        self.manual.store(on, Ordering::Relaxed);
        let _ = self.manual_tx.send(on);
        Ok(())
    }

    #[zbus(property)]
    async fn active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }
}

const PROFILES: [(&str, &str); 2] = [
    ("org.freedesktop.UPower.PowerProfiles", "/org/freedesktop/UPower/PowerProfiles"),
    ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles"),
];
const SYSTEMD: &str = "org.freedesktop.systemd1";

/// The real systemd (user manager, session bus), power profiles (system bus) and notifications.
struct Real {
    session: Connection,
    system: Option<Connection>,
    profile: Mutex<Option<usize>>,
}

impl Backend for Real {
    async fn set_quota(&self, unit: &str, quota: u64) -> Result<(), String> {
        let props = vec![("CPUQuotaPerSecUSec", Value::from(quota))];
        self.session
            .call_method(
                Some(SYSTEMD),
                "/org/freedesktop/systemd1",
                Some("org.freedesktop.systemd1.Manager"),
                "SetUnitProperties",
                &(unit, true, props),
            )
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    async fn hold(&self) -> Result<u32, String> {
        let sys = self.system.as_ref().ok_or("no system bus")?;
        let mut last = String::from("no power profile service");
        for (i, (dest, path)) in PROFILES.iter().enumerate() {
            match sys
                .call_method(Some(*dest), *path, Some(*dest), "HoldProfile", &("power-saver", "Battery saver", BUS_NAME))
                .await
            {
                Ok(m) => {
                    *self.profile.lock().unwrap() = Some(i);
                    return m.body().deserialize::<u32>().map_err(|e| e.to_string());
                }
                Err(e) => last = e.to_string(),
            }
        }
        Err(last)
    }

    async fn release(&self, cookie: u32) -> Result<(), String> {
        let sys = self.system.as_ref().ok_or("no system bus")?;
        let i = (*self.profile.lock().unwrap()).ok_or("nothing held")?;
        let (dest, path) = PROFILES[i];
        sys.call_method(Some(dest), path, Some(dest), "ReleaseProfile", &(cookie,))
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    async fn notify(&self, summary: &str, body: &str) -> Result<(), String> {
        let hints: HashMap<&str, Value> = HashMap::new();
        self.session
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &("ArkaOS", 0u32, "", summary, body, Vec::<&str>::new(), hints, -1i32),
            )
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// The app units now in `app.slice`.
fn list_units(app_slice: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(app_slice) else { return Vec::new() };
    entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| eligible(n))
        .collect()
}

async fn read_power(sys: &Connection) -> Option<(bool, f64)> {
    let up = zbus::Proxy::new(sys, "org.freedesktop.UPower", "/org/freedesktop/UPower", "org.freedesktop.UPower")
        .await
        .ok()?;
    let dev = zbus::Proxy::new(
        sys,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower/devices/DisplayDevice",
        "org.freedesktop.UPower.Device",
    )
    .await
    .ok()?;
    let on_battery: bool = up.get_property("OnBattery").await.ok()?;
    let percent: f64 = dev.get_property("Percentage").await.unwrap_or(100.0);
    Some((on_battery, percent))
}

type Ticks<'a> = Pin<Box<dyn Stream<Item = ()> + 'a>>;

/// Everything the main loop works on.
struct Daemon {
    backend: Real,
    saver: Saver,
    applier: Applier,
    app_slice: PathBuf,
    manual_path: PathBuf,
    capped_path: PathBuf,
    iface: zbus::object_server::InterfaceRef<Priority>,
    dbus: zbus::fdo::DBusProxy<'static>,
    manual: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    can_manual: Arc<AtomicBool>,
    last_manual: bool,
    last_active: bool,
    recorded: std::collections::BTreeSet<String>,
}

impl Daemon {
    fn record_capped(&mut self) {
        if &self.recorded != self.saver.capped() {
            self.recorded = self.saver.capped().clone();
            if let Err(e) = battery::save_capped(&self.capped_path, &self.recorded) {
                tracing::warn!("could not record the limited apps: {e}");
            }
        }
    }

    async fn refresh(&mut self) {
        let meeting = match "org.arka.Meeting1".try_into() {
            Ok(name) => self.dbus.name_has_owner(name).await.unwrap_or(false),
            Err(_) => false,
        };
        self.saver.set_meeting(meeting);
        self.saver.set_units(list_units(&self.app_slice));
        let actions = self.saver.step();
        self.record_capped();
        self.applier.apply(&self.backend, &mut self.saver, actions).await;
        self.record_capped();
        self.sync_flags().await;
    }

    /// Keeps the two properties and the manual file in line with the saver, and announces changes.
    async fn sync_flags(&mut self) {
        let on = self.saver.is_on();
        self.active.store(on, Ordering::Relaxed);
        if on != self.last_active {
            self.last_active = on;
            let iface = self.iface.get().await;
            let _ = iface.active_changed(self.iface.signal_emitter()).await;
        }
        let manual = self.saver.manual();
        let before = self.manual.swap(manual, Ordering::Relaxed);
        if manual {
            let _ = battery::save_manual(&self.manual_path, true);
        } else {
            let _ = battery::save_manual(&self.manual_path, false);
        }
        if manual != self.last_manual || before != manual {
            self.last_manual = manual;
            let iface = self.iface.get().await;
            let _ = iface.battery_saver_changed(self.iface.signal_emitter()).await;
        }
        self.can_manual.store(self.saver.manual_allowed(), Ordering::Relaxed);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let (pid_tx, mut pid_rx) = mpsc::unbounded_channel();
    let (manual_tx, mut manual_rx) = mpsc::unbounded_channel();
    let manual_path = battery::manual_path();
    let manual = Arc::new(AtomicBool::new(battery::load_manual(&manual_path)));
    let active = Arc::new(AtomicBool::new(false));
    let can_manual = Arc::new(AtomicBool::new(true));

    let conn: Connection = Connection::session().await?;
    conn.object_server()
        .at(
            OBJ_PATH,
            Priority {
                pid_tx,
                manual_tx,
                manual: manual.clone(),
                active: active.clone(),
                can_manual: can_manual.clone(),
            },
        )
        .await?;
    conn.request_name(BUS_NAME).await?;
    tracing::info!("ready");

    // The 300 ms wait lives in its own task: a select! arm that is dropped half way would lose the pid.
    let (front_tx, mut front_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(pid) = debounce(&mut pid_rx, DEBOUNCE).await {
            if front_tx.send(pid).is_err() {
                break;
            }
        }
    });

    let system = Connection::system().await.map_err(|e| tracing::warn!("no system bus: {e}")).ok();
    let backend = Real { session: conn.clone(), system: system.clone(), profile: Mutex::new(None) };

    // Watch the battery. Without UPower (a desktop) only the manual switch can turn the saver on.
    let mut ticks: Vec<Ticks> = Vec::new();
    let mut released: Option<zbus::MessageStream> = None;
    let up_proxy;
    let dev_proxy;
    if let Some(sys) = &system {
        up_proxy = zbus::Proxy::new(sys, "org.freedesktop.UPower", "/org/freedesktop/UPower", "org.freedesktop.UPower").await?;
        dev_proxy = zbus::Proxy::new(
            sys,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower/devices/DisplayDevice",
            "org.freedesktop.UPower.Device",
        )
        .await?;
        ticks.push(Box::pin(up_proxy.receive_property_changed::<bool>("OnBattery").await.map(|_| ())));
        ticks.push(Box::pin(dev_proxy.receive_property_changed::<f64>("Percentage").await.map(|_| ())));
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .member("ProfileReleased")?
            .build();
        released = zbus::MessageStream::for_match_rule(rule, sys, None).await.ok();
    }
    let mut power: Ticks = if ticks.is_empty() { Box::pin(stream::pending()) } else { Box::pin(select_all(ticks)) };

    let dbus = zbus::fdo::DBusProxy::new(&conn).await?;
    let mut meeting_changes = dbus.receive_name_owner_changed_with_args(&[(0, "org.arka.Meeting1")]).await?;

    let app_slice = own_app_slice();
    let capped_path = battery::capped_path();
    // A crash can leave limits behind: lift exactly the ones recorded, nothing else.
    battery::sweep(&backend, &capped_path).await;
    clear_stale(&app_slice, monotonic_micros());

    let mut saver = Saver::new(manual.load(Ordering::Relaxed));
    if let Some(sys) = &system {
        if let Some((b, p)) = read_power(sys).await {
            saver.set_power(b, p);
        }
    }
    let iface = conn.object_server().interface::<_, Priority>(OBJ_PATH).await?;
    let mut d = Daemon {
        backend,
        saver,
        applier: Applier::default(),
        app_slice,
        manual_path,
        capped_path,
        iface,
        dbus,
        manual,
        active,
        can_manual,
        last_manual: false,
        last_active: false,
        recorded: Default::default(),
    };
    d.refresh().await;

    let mut focus = Focus::new(CgroupMarker, monotonic_micros);
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut int = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    loop {
        // While the saver is on, look again now and then: apps that start later are limited at the next look.
        let scan_on = d.saver.is_on();
        let rescan = async {
            if scan_on {
                tokio::time::sleep(RESCAN).await
            } else {
                std::future::pending::<()>().await
            }
        };
        let released_next = async {
            match released.as_mut() {
                Some(s) => s.next().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = term.recv() => break,
            _ = int.recv() => break,
            pid = front_rx.recv() => {
                let Some(pid) = pid else { break };
                let target = target_for_pid(pid);
                focus.focus(target.clone());
                if let Target::App(dir) = target {
                    d.saver.set_front(dir.rsplit('/').next().map(str::to_string));
                    d.refresh().await;
                }
            }
            on = manual_rx.recv() => {
                let Some(on) = on else { break };
                if !d.saver.set_manual(on) {
                    tracing::info!("battery saver switch refused: not on battery");
                }
                d.refresh().await;
            }
            _ = power.next() => {
                if let Some(sys) = &system {
                    if let Some((b, p)) = read_power(sys).await {
                        d.saver.set_power(b, p);
                    }
                }
                d.refresh().await;
            }
            _ = meeting_changes.next() => d.refresh().await,
            msg = released_next => {
                if let Some(Ok(m)) = msg {
                    if let Ok(cookie) = m.body().deserialize::<u32>() {
                        if d.applier.released(cookie, &mut d.saver) {
                            tracing::info!("power-saver hold released by someone else: limits lifted");
                            d.refresh().await;
                        }
                    }
                }
            }
            _ = rescan => d.refresh().await,
        }
    }
    tracing::info!("stopping");
    let actions = d.saver.shutdown();
    d.applier.apply(&d.backend, &mut d.saver, actions).await;
    d.record_capped();
    // The manual flag file stays: it has to survive a restart of the service.
    d.active.store(false, Ordering::Relaxed);
    focus.deactivate();
    let _ = conn.release_name(BUS_NAME).await;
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
    if let Err(e) = run().await {
        tracing::error!("{e}");
        std::process::exit(1);
    }
}


#[cfg(test)]
mod tests;
