use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use arka_shell_common::DnsStatus;
use crate::config::Config;
use crate::error::ArkadError;
use crate::state::SharedState;
use super::AsyncEnforcer;

const RESOLVED_CONF: &str = "/etc/systemd/resolved.conf.d/99-arkad-dot.conf";

type EventLog = Arc<dyn Fn(&str, &str, &str) + Send + Sync>;

pub struct DnsEnforcer {
    server: String,
    tls_name: String,
    log: EventLog,
    pauses: Mutex<PauseTracker>,
    probe: Arc<dyn NmProbe>,
    reach: Arc<Mutex<ReachTracker>>,
    prober: Arc<dyn ReachProbe>,
    /// How long a LIMITED or PORTAL reading must hold before it is probed.
    settle: Duration,
}

/// Remembers which connections have encrypted DNS paused for a sign-in page
/// (the running connection's connection.dns-over-tls is "no" while the saved
/// profile is not), so the start and the end are each written to the event log
/// once. It also counts consecutive checks in which the network reports full
/// internet access on the paused device itself: after two, the pause is lifted
/// by the daemon (the backstop for a tray that was closed or never saw the
/// sign-in finish). Each connection is counted on its own.
#[derive(Default)]
struct PauseTracker {
    active: BTreeSet<String>,
    full: BTreeMap<String, (u8, Instant)>,
}

/// Two "full access" checks closer together than this count as one: a reconcile
/// can ask for the status twice within a moment.
const FULL_CHECK_GAP: Duration = Duration::from_secs(20);

impl PauseTracker {
    /// `paused` is `Some` only when this check could tell which connections are
    /// paused (none included). `None` changes nothing, so a failed check never
    /// logs an end.
    fn observe(&mut self, paused: Option<BTreeSet<String>>) -> Vec<(&'static str, String)> {
        let Some(now) = paused else { return Vec::new() };
        let mut events = Vec::new();
        for name in now.difference(&self.active) {
            events.push(("paused", format!(
                "Encrypted DNS is paused on the connection \"{}\" for its sign-in page: the running connection has connection.dns-over-tls \"no\"; the saved profile is unchanged",
                shown(name)
            )));
        }
        for name in self.active.difference(&now) {
            events.push(("paused-ended", format!(
                "Encrypted DNS is no longer paused on the connection \"{}\"",
                shown(name)
            )));
        }
        self.active = now;
        let active = &self.active;
        self.full.retain(|name, _| active.contains(name));
        events
    }

    /// Feed one reading for a paused connection's device: `full` is whether it
    /// has full access. True when that has held on two checks in a row.
    fn note_full(&mut self, conn: &str, full: bool, at: Instant) -> bool {
        if !full {
            self.full.remove(conn);
            return false;
        }
        let entry = self.full.entry(conn.to_string()).or_insert((0, at));
        // The first check counts at once; a later one counts only after the gap.
        if entry.0 > 0 && at.duration_since(entry.1) < FULL_CHECK_GAP {
            return false;
        }
        *entry = (entry.0 + 1, at);
        if entry.0 >= 2 {
            self.full.remove(conn);
            return true;
        }
        false
    }
}

/// NetworkManager's NMConnectivityState values.
const NM_CONNECTIVITY_NONE: u32 = 1;
const NM_CONNECTIVITY_PORTAL: u32 = 2;
const NM_CONNECTIVITY_LIMITED: u32 = 3;

/// One check per limited episode, and at most this often: a network that flips
/// between LIMITED and FULL cannot make the daemon query every few minutes.
const REACH_COOLDOWN: Duration = Duration::from_secs(600);

/// While NetworkManager reports FULL access: lookups can fail all the same (its
/// answer is up to five minutes old, and one name resolving says little about
/// the next), so one is tried this often. Ten seconds short of five minutes, so
/// a reconcile that lands a moment early still counts.
const FULL_RECHECK: Duration = Duration::from_secs(290);

/// With FULL access and a failed check on record: tried again at the next
/// reconcile, so a network that recovered is not shown as failing for long.
const FAILING_RECHECK: Duration = Duration::from_secs(45);

/// A reading of NetworkManager's connectivity: the global value, the primary
/// connection's device values (Ip4, Ip6) when there is one, the D-Bus path of
/// the primary active connection (a new one for every connection made), and
/// whether NetworkManager's own connectivity check is running at all.
#[derive(Debug, Clone, PartialEq)]
struct NmReading {
    global: u32,
    primary: Option<(u32, u32)>,
    activation: Option<String>,
    checks_on: bool,
}

/// What a reading means for the reachability check.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Conn {
    /// Not known (NetworkManager gave no clear answer): changes nothing.
    Unknown,
    /// No connection at all.
    Down,
    /// LIMITED or PORTAL, or, with NetworkManager's connectivity check switched
    /// off (it then never reports LIMITED), a connection of unknown quality.
    Limited,
    /// Internet access confirmed, on the global value or on the primary device
    /// over IPv4 or IPv6.
    Full,
}

fn classify_connectivity(r: Option<&NmReading>) -> Conn {
    let Some(r) = r else { return Conn::Unknown };
    let device_full = r.primary.is_some_and(|(a, b)| a == NM_CONNECTIVITY_FULL || b == NM_CONNECTIVITY_FULL);
    // With NetworkManager's check off, it guesses FULL for any activated device that has a default
    // route (nm-device.c concheck_update_state, NM_CONNECTIVITY_FAKE). That is no evidence of internet access.
    if r.checks_on && (r.global == NM_CONNECTIVITY_FULL || device_full) { return Conn::Full; }
    match r.global {
        NM_CONNECTIVITY_NONE => Conn::Down,
        NM_CONNECTIVITY_PORTAL | NM_CONNECTIVITY_LIMITED => Conn::Limited,
        _ if !r.checks_on && r.activation.is_some() => Conn::Limited,
        _ => Conn::Unknown,
    }
}

/// What a failed reachability check found.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Reach {
    /// The network is up but lookups to the encrypted DNS server fail.
    ServerUnreachable,
    /// The server can't be connected to either: no internet here, a sign-in
    /// page first, or a network that blocks it.
    Offline,
}

impl From<Reach> for DnsStatus {
    fn from(r: Reach) -> Self {
        match r {
            Reach::ServerUnreachable => DnsStatus::ServerUnreachable,
            Reach::Offline => DnsStatus::Offline,
        }
    }
}

/// Decides when to check that encrypted DNS still works.
///
/// LIMITED or PORTAL (an "episode"): one check, from the moment connectivity
/// becomes limited until it is FULL or NONE again, at most one per ten minutes.
/// LIMITED turning into PORTAL is the same episode.
///
/// FULL: one check every five minutes, and every reconcile while the last one
/// failed.
///
/// A failed answer is kept until a later check succeeds, the connection goes
/// down or changes, or encrypted DNS is not what is being reported.
///
/// Every such reset bumps `epoch`; a check carries the epoch it began in and its
/// answer is dropped when the epoch moved on.
#[derive(Default)]
struct ReachTracker {
    /// A wait for the reading to settle is running (set by `observe`).
    pending: bool,
    pending_at: Option<Instant>,
    /// The check of the current limited episode has been allowed.
    episode: bool,
    epoch: u64,
    result: Option<Reach>,
    /// The primary active connection everything above belongs to.
    activation: Option<String>,
    /// When the last check of any kind, and of a limited episode, started on
    /// this connection.
    last_probe: Option<Instant>,
    last_limited: Option<Instant>,
}

impl ReachTracker {
    fn clear(&mut self) {
        self.epoch += 1;
        self.pending = false;
        self.episode = false;
        self.result = None;
    }

    /// Encrypted DNS is not what is being reported (paused for a sign-in page,
    /// allowed unencrypted, not set up): nothing to check, nothing to keep.
    fn deactivate(&mut self) {
        // After a failed check, the first reading once the pause or exception is
        // lifted probes at once instead of waiting out the cooldown.
        if self.result.is_some() {
            self.last_probe = None;
            self.last_limited = None;
        }
        self.clear();
    }

    /// True when a check is due and the caller should wait for the reading to
    /// settle (see `settled`). False while that wait is already running.
    /// Another primary connection starts everything over.
    fn observe(&mut self, conn: Conn, activation: Option<&str>, now: Instant) -> bool {
        if self.activation.as_deref() != activation {
            self.clear();
            self.last_probe = None;
            self.last_limited = None;
            self.activation = activation.map(String::from);
        }
        let recent = |t: Option<Instant>, gap| t.is_some_and(|t| now.saturating_duration_since(t) < gap);
        match conn {
            Conn::Unknown => return false,
            Conn::Down => { self.clear(); return false; }
            Conn::Limited => {
                if self.pending || self.episode || recent(self.last_limited, REACH_COOLDOWN) {
                    return false;
                }
            }
            Conn::Full => {
                // Just back from a limited episode with a failed answer: ask again now.
                if std::mem::take(&mut self.episode) && self.result.is_some() {
                    self.last_probe = None;
                }
                let gap = if self.result.is_some() { FAILING_RECHECK } else { FULL_RECHECK };
                if self.pending || recent(self.last_probe, gap) {
                    return false;
                }
            }
        }
        self.pending = true;
        self.pending_at = Some(now);
        true
    }

    /// The reading after the settle wait. True when the check should run now;
    /// false when it was cancelled or is out of date.
    fn settled(&mut self, epoch: u64, conn: Conn, activation: Option<&str>) -> bool {
        if epoch != self.epoch || !self.pending { return false; }
        if self.activation.as_deref() != activation {
            self.pending = false;
            return false;
        }
        match conn {
            Conn::Limited | Conn::Full => {
                self.pending = false;
                self.last_probe = self.pending_at;
                if conn == Conn::Limited {
                    self.episode = true;
                    self.last_limited = self.pending_at;
                }
                true
            }
            Conn::Unknown => { self.pending = false; false }
            Conn::Down => { self.clear(); false }
        }
    }

    fn epoch(&self) -> u64 { self.epoch }

    /// Stores a check's outcome unless it was reset while it ran.
    fn record(&mut self, epoch: u64, result: Option<Reach>) -> bool {
        if epoch != self.epoch { return false; }
        self.result = result;
        true
    }

    fn result(&self) -> Option<Reach> { self.result }
}

/// The two checks of an episode. A trait so tests can count them.
#[async_trait::async_trait]
trait ReachProbe: Send + Sync {
    /// One A lookup through the system resolver, no cache. True when it answers.
    async fn lookup(&self, host: &str) -> bool;
    /// A TCP connect to the DoT server's port 443. Nothing is sent.
    async fn connect(&self, ip: IpAddr) -> bool;
}

struct SystemReach;

#[async_trait::async_trait]
impl ReachProbe for SystemReach {
    async fn lookup(&self, host: &str) -> bool {
        tracing::info!("encrypted DNS reachability check: one lookup of {host}");
        crate::command::run_within(
            "resolvectl",
            &["query", "--cache=no", "--legend=no", "-t", "A", host],
            Duration::from_secs(6),
        ).await.is_ok()
    }

    async fn connect(&self, ip: IpAddr) -> bool {
        tracing::info!("encrypted DNS reachability check: one connection to {ip} port 443");
        matches!(
            tokio::time::timeout(Duration::from_secs(3), tokio::net::TcpStream::connect((ip, 443))).await,
            Ok(Ok(_))
        )
    }
}

/// The host of NetworkManager's ConnectivityCheckUri, only when it is a name a
/// lookup can test (not an address, and plain enough to hand to resolvectl).
fn check_host(uri: &str) -> Option<String> {
    let rest = uri.trim().split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let hostport = authority.rsplit('@').next()?;
    let host = if hostport.starts_with('[') { return None } else { hostport.split(':').next()? };
    let ok = !host.is_empty()
        && host.len() <= 253
        && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && !host.starts_with(['-', '.'])
        && host.parse::<IpAddr>().is_err()
        && host.chars().any(|c| c.is_ascii_alphabetic());
    ok.then(|| host.to_ascii_lowercase())
}

/// The check of one episode: wait for the reading to settle, then one lookup,
/// and only if that fails one TCP connect. None: nothing was checked. Some(None):
/// the lookup worked. Some(Some(r)): what the failure means. The caller stores
/// the outcome.
async fn reach_episode(
    tracker: &Mutex<ReachTracker>,
    epoch: u64,
    nm: &dyn NmProbe,
    prober: &dyn ReachProbe,
    server: &str,
    settle: Duration,
) -> Option<Option<Reach>> {
    tokio::time::sleep(settle).await;
    let reading = nm.connectivity().await;
    let conn = classify_connectivity(reading.as_ref());
    let activation = reading.and_then(|r| r.activation);
    let go = tracker.lock().unwrap_or_else(|p| p.into_inner()).settled(epoch, conn, activation.as_deref());
    if !go { return None; }
    let host = nm.check_uri().await.as_deref().and_then(check_host)?;
    if prober.lookup(&host).await { return Some(None); }
    // Not an address: a connect would need a lookup, which is what failed.
    let ip = server.trim().parse::<IpAddr>().ok()?;
    Some(Some(if prober.connect(ip).await { Reach::ServerUnreachable } else { Reach::Offline }))
}

/// NetworkManager's NMConnectivityState FULL.
const NM_CONNECTIVITY_FULL: u32 = 4;

/// What arkad asks NetworkManager over D-Bus. A trait so tests can answer
/// without a bus.
#[async_trait::async_trait]
trait NmProbe: Send + Sync {
    /// The running connection's connection.dns-over-tls (Device.GetAppliedConnection):
    /// Some(-1) default, Some(0) no, None when it is unset or cannot be read.
    async fn applied_dns_over_tls(&self, iface: &str) -> Option<i32>;
    /// The device's own (Ip4Connectivity, Ip6Connectivity). Not the Manager's
    /// overall value: a working ethernet link must not lift the pause on Wi-Fi
    /// that is still waiting for its sign-in.
    async fn device_connectivity(&self, iface: &str) -> Option<(u32, u32)>;
    /// The Manager's Connectivity and the primary connection's device values.
    async fn connectivity(&self) -> Option<NmReading>;
    /// The Manager's ConnectivityCheckUri.
    async fn check_uri(&self) -> Option<String>;
}

struct DbusProbe;

const NM_DEST: &str = "org.freedesktop.NetworkManager";

#[async_trait::async_trait]
impl NmProbe for DbusProbe {
    async fn applied_dns_over_tls(&self, iface: &str) -> Option<i32> {
        tokio::time::timeout(Duration::from_secs(5), async {
            let conn = zbus::Connection::system().await.ok()?;
            let mgr = zbus::Proxy::new(&conn, NM_DEST, "/org/freedesktop/NetworkManager", NM_DEST).await.ok()?;
            let path: zbus::zvariant::OwnedObjectPath = mgr.call("GetDeviceByIpIface", &(iface,)).await.ok()?;
            let dev = zbus::Proxy::new(&conn, NM_DEST, path.as_str(), "org.freedesktop.NetworkManager.Device").await.ok()?;
            let (settings, _version): (
                std::collections::HashMap<String, std::collections::HashMap<String, zbus::zvariant::OwnedValue>>,
                u64,
            ) = dev.call("GetAppliedConnection", &(0u32,)).await.ok()?;
            let value = settings.get("connection")?.get("dns-over-tls")?.try_clone().ok()?;
            i32::try_from(value).ok()
        }).await.ok().flatten()
    }

    async fn device_connectivity(&self, iface: &str) -> Option<(u32, u32)> {
        tokio::time::timeout(Duration::from_secs(5), async {
            let conn = zbus::Connection::system().await.ok()?;
            let mgr = zbus::Proxy::new(&conn, NM_DEST, "/org/freedesktop/NetworkManager", NM_DEST).await.ok()?;
            let path: zbus::zvariant::OwnedObjectPath = mgr.call("GetDeviceByIpIface", &(iface,)).await.ok()?;
            let dev = zbus::Proxy::new(&conn, NM_DEST, path.as_str(), "org.freedesktop.NetworkManager.Device").await.ok()?;
            let ip4 = dev.get_property::<u32>("Ip4Connectivity").await.ok()?;
            let ip6 = dev.get_property::<u32>("Ip6Connectivity").await.ok()?;
            Some((ip4, ip6))
        }).await.ok().flatten()
    }

    async fn connectivity(&self) -> Option<NmReading> {
        tokio::time::timeout(Duration::from_secs(2), async {
            let conn = zbus::Connection::system().await.ok()?;
            let mgr = zbus::Proxy::new(&conn, NM_DEST, "/org/freedesktop/NetworkManager", NM_DEST).await.ok()?;
            let global = mgr.get_property::<u32>("Connectivity").await.ok()?;
            // NetworkManager's own check can be unavailable or switched off; it
            // then never reports LIMITED. An unreadable property counts as on.
            let available = mgr.get_property::<bool>("ConnectivityCheckAvailable").await.unwrap_or(true);
            let enabled = mgr.get_property::<bool>("ConnectivityCheckEnabled").await.unwrap_or(true);
            let active: zbus::zvariant::OwnedObjectPath = mgr.get_property("PrimaryConnection").await.ok()?;
            let activation = (active.as_str() != "/").then(|| active.as_str().to_string());
            let primary = async {
                let activation = activation.as_deref()?;
                let ac = zbus::Proxy::new(&conn, NM_DEST, activation, "org.freedesktop.NetworkManager.Connection.Active").await.ok()?;
                let devices: Vec<zbus::zvariant::OwnedObjectPath> = ac.get_property("Devices").await.ok()?;
                let dev = zbus::Proxy::new(&conn, NM_DEST, devices.first()?.as_str(), "org.freedesktop.NetworkManager.Device").await.ok()?;
                Some((dev.get_property::<u32>("Ip4Connectivity").await.ok()?, dev.get_property::<u32>("Ip6Connectivity").await.ok()?))
            }.await;
            Some(NmReading { global, primary, activation, checks_on: available && enabled })
        }).await.ok().flatten()
    }

    async fn check_uri(&self) -> Option<String> {
        tokio::time::timeout(Duration::from_secs(5), async {
            let conn = zbus::Connection::system().await.ok()?;
            let mgr = zbus::Proxy::new(&conn, NM_DEST, "/org/freedesktop/NetworkManager", NM_DEST).await.ok()?;
            mgr.get_property::<String>("ConnectivityCheckUri").await.ok()
        }).await.ok().flatten()
    }
}

/// A connection name as written to the event log. The name is chosen outside
/// arkad, so control characters are replaced and the length is bounded.
fn shown(name: &str) -> String {
    let mut out: String = name.chars().take(64).map(|c| if c.is_control() { '?' } else { c }).collect();
    if name.chars().count() > 64 { out.push_str("..."); }
    out
}

impl DnsEnforcer {
    pub fn new(cfg: &Config) -> Self {
        Self::with_log(cfg, Arc::new(crate::log::log_event))
    }

    fn with_log(cfg: &Config, log: EventLog) -> Self {
        Self::with_log_and_probe(cfg, log, Arc::new(DbusProbe))
    }

    fn with_log_and_probe(cfg: &Config, log: EventLog, probe: Arc<dyn NmProbe>) -> Self {
        Self::with_probes(cfg, log, probe, Arc::new(SystemReach), Duration::from_secs(5))
    }

    fn with_probes(cfg: &Config, log: EventLog, probe: Arc<dyn NmProbe>, prober: Arc<dyn ReachProbe>, settle: Duration) -> Self {
        Self {
            server: cfg.dns.server.clone(),
            tls_name: cfg.dns.tls_name.clone(),
            log,
            pauses: Mutex::new(PauseTracker::default()),
            probe,
            reach: Arc::new(Mutex::new(ReachTracker::default())),
            prober,
            settle,
        }
    }

    /// Reports whether encrypted DNS is reachable on this network. Only while
    /// the status is Encrypted, and only when `ReachTracker` says a check is
    /// due (with NetworkManager's own check off: once per new connection):
    /// then one check runs in the background (it waits `settle`
    /// first, so a brief LIMITED never probes), and the answer is written to the
    /// state when it arrives, because a reconcile has 15 seconds per control.
    /// Returns the stored answer for this episode, if any.
    async fn reach_check(&self, state: &SharedState, encrypted: bool, now: Instant)
        -> (Option<Reach>, Option<tokio::task::JoinHandle<()>>)
    {
        let (start, epoch, result) = if encrypted {
            let reading = self.probe.connectivity().await;
            let conn = classify_connectivity(reading.as_ref());
            // No reading at all (NetworkManager did not answer): change nothing.
            let Some(reading) = reading else {
                return (self.reach.lock().unwrap_or_else(|p| p.into_inner()).result(), None);
            };
            let mut t = self.reach.lock().unwrap_or_else(|p| p.into_inner());
            let start = t.observe(conn, reading.activation.as_deref(), now);
            (start, t.epoch(), t.result())
        } else {
            let mut t = self.reach.lock().unwrap_or_else(|p| p.into_inner());
            t.deactivate();
            (false, t.epoch(), None)
        };
        if !start { return (result, None); }
        let (tracker, nm, prober, server, settle, state) = (
            self.reach.clone(), self.probe.clone(), self.prober.clone(),
            self.server.clone(), self.settle, state.clone(),
        );
        let handle = tokio::spawn(async move {
            let Some(outcome) = reach_episode(&tracker, epoch, nm.as_ref(), prober.as_ref(), &server, settle).await
                else { return };
            // The state first, then the tracker: the answer is stored and shown
            // only if the episode it belongs to is still the current one.
            let mut st = state.write().await;
            let stored = tracker.lock().unwrap_or_else(|p| p.into_inner()).record(epoch, outcome);
            if let (true, Some(found)) = (stored, outcome) {
                if st.dns_status.is_encrypted() {
                    st.dns_status = found.into();
                    st.privacy_score = crate::score::compute(&st);
                }
            }
        });
        (result, Some(handle))
    }

    /// Logs pauses that started or ended since the last check.
    fn note_pauses(&self, paused: Option<BTreeSet<String>>) {
        let events = self.pauses.lock().unwrap_or_else(|p| p.into_inner()).observe(paused);
        for (ev, msg) in events {
            (self.log)("dns", ev, &msg);
        }
    }

    /// While a pause is active: after two checks in a row in which the paused
    /// device itself has full internet access (IPv4 or IPv6), turn encrypted DNS
    /// back on for that connection.
    async fn lift_pause_when_online(&self, nmcli: &str, paused: &BTreeMap<String, String>) {
        // With NetworkManager's check off, its device values are guesses (FULL for any device with a
        // default route), so nothing here can show that a sign-in page was passed.
        if self.probe.connectivity().await.is_some_and(|r| !r.checks_on) { return; }
        for (conn, dev) in paused {
            let full = self.probe.device_connectivity(dev).await
                .is_some_and(|(ip4, ip6)| ip4 == NM_CONNECTIVITY_FULL || ip6 == NM_CONNECTIVITY_FULL);
            let lift = self.pauses.lock().unwrap_or_else(|p| p.into_inner()).note_full(conn, full, Instant::now());
            if !lift { continue; }
            let msg = if crate::command::run(nmcli, &["device", "reapply", dev]).await.is_ok() {
                format!("The network reports full internet access, so encrypted DNS was turned back on for the connection \"{}\"", shown(conn))
            } else {
                format!("The network reports full internet access, but turning encrypted DNS back on for the connection \"{}\" failed", shown(conn))
            };
            (self.log)("dns", "paused-restored", &msg);
        }
    }

    fn conf_content(&self) -> String {
        format!(
            "[Resolve]\nDNS={}#{}\nDNSOverTLS=yes\nFallbackDNS=\nDNSSEC=allow-downgrade\n",
            self.server, self.tls_name
        )
    }
}

#[async_trait::async_trait]
impl AsyncEnforcer for DnsEnforcer {
    fn name(&self) -> &'static str { "dns" }

    async fn enforce(&self) -> Result<(), ArkadError> {
        let expected = self.conf_content();
        let changed = std::fs::read_to_string(RESOLVED_CONF).map(|s| s != expected).unwrap_or(true);
        std::fs::create_dir_all("/etc/systemd/resolved.conf.d")?;
        if changed { std::fs::write(RESOLVED_CONF, expected)?; }
        let running = crate::command::run("systemctl", &["is-active", "--quiet", "systemd-resolved"]).await.is_ok();
        if changed || !running {
            crate::command::run("systemctl", &["restart", "systemd-resolved"]).await?;
        }
        // Conflicting per-link/VPN settings stay unconfirmed. Repeated retries
        // must not restart a healthy resolver or silently rewrite a user's VPN.
        Ok(())
    }

    async fn update_state(&self, state: &SharedState) {
        let configured = std::fs::read_to_string(RESOLVED_CONF)
            .map(|c| c == self.conf_content()).unwrap_or(false);
        let stub = std::fs::read_to_string("/etc/resolv.conf")
            .map(|s| uses_stub_only(&s)).unwrap_or(false);
        // `excepted` stays None unless this check can tell which connections
        // use the exception.
        let mut excepted = None;
        let mut paused: Option<BTreeSet<String>> = None;
        let mut paused_links = BTreeMap::new();
        let status = match crate::command::run("resolvectl", &["--no-pager", "status"]).await {
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stdout);
                if configured && stub && strict_tls_scopes(&text) {
                    excepted = Some(BTreeSet::new());
                    DnsStatus::Encrypted
                } else if !(configured && stub) {
                    DnsStatus::Degraded
                } else if let Some(links) = classify_plaintext_links("nmcli", self.probe.as_ref(), &text).await {
                    if links.paused.is_empty() {
                        // The user chose "allow unencrypted DNS on this network only"
                        // (NetworkManager connection.dns-over-tls=no). Report it as
                        // such, never as encrypted.
                        excepted = Some(links.excepted);
                        DnsStatus::ForcedPlaintext
                    } else {
                        // Encrypted DNS is switched off on the running connection only,
                        // for a sign-in page. Never reported as encrypted.
                        excepted = Some(links.excepted);
                        paused = Some(links.paused.keys().cloned().collect());
                        paused_links = links.paused;
                        DnsStatus::PausedForSignIn
                    }
                } else {
                    DnsStatus::Degraded
                }
            }
            Err(_) => DnsStatus::Error,
        };
        if excepted.is_some() && paused.is_none() {
            paused = Some(BTreeSet::new());
        }
        self.note_pauses(paused);
        if status == DnsStatus::PausedForSignIn {
            self.lift_pause_when_online("nmcli", &paused_links).await;
        }
        let _ = self.reach_check(state, status.is_encrypted(), Instant::now()).await;
        // The state first, then the tracker (the same order as the background
        // check), so a result stored meanwhile is not overwritten by an older one.
        let mut st = state.write().await;
        let found = self.reach.lock().unwrap_or_else(|p| p.into_inner()).result();
        st.dns_status = match (status, found) {
            (DnsStatus::Encrypted, Some(r)) => r.into(),
            (other, _) => other,
        };
    }
}

fn uses_stub_only(contents: &str) -> bool {
    let servers: Vec<_> = contents.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some("nameserver")).then(|| words.next().unwrap_or(""))
    }).collect();
    !servers.is_empty() && servers.iter().all(|s| *s == "127.0.0.53")
}

/// Plaintext links found on a check, by NetworkManager connection name.
#[derive(Debug, PartialEq)]
struct PlaintextLinks {
    /// Connections whose saved profile has connection.dns-over-tls "no".
    excepted: BTreeSet<String>,
    /// Connections whose running setting is "no" while the saved profile is
    /// not (a pause for a sign-in page), with the interface name.
    paused: BTreeMap<String, String>,
}

/// The connection names, when the global scope is strict and every non-strict
/// link is either a connection the user exempted (saved connection.dns-over-tls
/// "no") or one paused for a sign-in page (running setting "no"). None in every
/// other case.
async fn classify_plaintext_links(nmcli: &str, probe: &dyn NmProbe, resolvectl: &str) -> Option<PlaintextLinks> {
    let scopes = scopes(resolvectl);
    let global_ok = scopes.iter().any(|s| s.name.is_none() && s.has_dns && s.strict);
    let plain: Vec<_> = scopes.iter().filter(|s| s.has_dns && !s.strict).collect();
    if !global_ok || plain.is_empty() { return None; }
    let mut links = PlaintextLinks { excepted: BTreeSet::new(), paused: BTreeMap::new() };
    for scope in plain {
        let dev = scope.name.as_deref()?;
        let out = crate::command::run(nmcli, &["-g", "GENERAL.CONNECTION", "device", "show", dev]).await.ok()?;
        let conn = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if conn.is_empty() { return None; }
        let out = crate::command::run(nmcli, &["-g", "connection.dns-over-tls", "connection", "show", &conn]).await.ok()?;
        if is_user_exception(&String::from_utf8_lossy(&out.stdout)) {
            links.excepted.insert(conn);
        } else if probe.applied_dns_over_tls(dev).await == Some(0) {
            links.paused.insert(conn, dev.to_string());
        } else {
            return None;
        }
    }
    Some(links)
}

/// The connection names, when the global scope is strict and every non-strict
/// link belongs to a NetworkManager connection the user exempted. None in every
/// other case, including a pause for a sign-in page.
#[cfg(test)]
async fn user_exception_connections(nmcli: &str, resolvectl: &str) -> Option<BTreeSet<String>> {
    struct NoProbe;
    #[async_trait::async_trait]
    impl NmProbe for NoProbe {
        async fn applied_dns_over_tls(&self, _: &str) -> Option<i32> { None }
        async fn device_connectivity(&self, _: &str) -> Option<(u32, u32)> { None }
        async fn connectivity(&self) -> Option<NmReading> { None }
        async fn check_uri(&self) -> Option<String> { None }
    }
    let links = classify_plaintext_links(nmcli, &NoProbe, resolvectl).await?;
    links.paused.is_empty().then_some(links.excepted)
}

/// nmcli prints the setting as "no", "0" or "0 (no)" depending on version.
fn is_user_exception(value: &str) -> bool {
    let v = value.trim();
    v == "no" || v == "0" || v.starts_with("0 ")
}

struct Scope { name: Option<String>, strict: bool, has_dns: bool }

/// resolvectl status scopes: Global (name None) and "Link N (ifname)".
fn scopes(text: &str) -> Vec<Scope> {
    let mut out = Vec::new();
    let mut cur: Option<Scope> = None;
    for line in text.lines() {
        let line = line.trim();
        if line == "Global" || line.starts_with("Link ") {
            if let Some(s) = cur.take() { out.push(s); }
            let name = line.strip_prefix("Link ").and_then(|l| {
                let (a, b) = (l.find('(')?, l.rfind(')')?);
                Some(l[a + 1..b].to_string())
            });
            cur = Some(Scope { name, strict: false, has_dns: false });
        } else if let Some(s) = cur.as_mut() {
            if let Some(p) = line.strip_prefix("Protocols:") {
                s.strict = p.split_whitespace().any(|v| v == "+DNSOverTLS");
            }
            if let Some(v) = line.strip_prefix("DNS Servers:") {
                s.has_dns = !v.trim().is_empty();
            }
        }
    }
    if let Some(s) = cur { out.push(s); }
    out
}

// Check every scope that has DNS servers, including VPN/split-DNS links.
// A recognized strict TLS token is required; opportunistic TLS is insufficient.
// This observes resolver policy, not arbitrary application traffic or uptime.
fn strict_tls_scopes(text: &str) -> bool {
    let mut scopes = Vec::new();
    let mut current: Option<(bool, bool)> = None; // strict TLS, has DNS servers
    for line in text.lines() {
        let line = line.trim();
        if line == "Global" || line.starts_with("Link ") {
            if let Some(scope) = current.take() { scopes.push(scope); }
            current = Some((false, false));
        } else if let Some(scope) = current.as_mut() {
            if let Some(protocols) = line.strip_prefix("Protocols:") {
                scope.0 = protocols.split_whitespace().any(|v| v == "+DNSOverTLS");
            }
            if let Some(servers) = line.strip_prefix("DNS Servers:") {
                scope.1 = !servers.trim().is_empty();
            }
        }
    }
    if let Some(scope) = current { scopes.push(scope); }
    let dns_scopes: Vec<_> = scopes.into_iter().filter(|s| s.1).collect();
    !dns_scopes.is_empty() && dns_scopes.iter().all(|s| s.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_resolver_bypass_and_empty_configuration() {
        assert!(uses_stub_only("# local resolver\nnameserver 127.0.0.53\n"));
        assert!(!uses_stub_only("nameserver 127.0.0.53\nnameserver 8.8.8.8"));
        assert!(!uses_stub_only("# nameserver 127.0.0.53"));
    }
    #[test]
    fn plaintext_split_dns_cannot_hide_behind_encrypted_global_dns() {
        let global = "Global\n Protocols: -LLMNR +DNSOverTLS\n DNS Servers: 9.9.9.9#dns.quad9.net\n";
        assert!(strict_tls_scopes(global));
        assert!(!strict_tls_scopes(&format!("{global}Link 2 (vpn)\n Protocols: -DNSOverTLS\n DNS Servers: 10.0.0.1")));
        assert!(!strict_tls_scopes(&global.replace("+DNSOverTLS", "DNSOverTLS=opportunistic")));
        assert!(!strict_tls_scopes(""));
        assert!(!strict_tls_scopes("Global\n Protocols: +DNSOverTLS"));
    }
    #[test]
    fn finds_the_plaintext_link_by_interface_name() {
        let t = "Global\n Protocols: +DNSOverTLS\n DNS Servers: 9.9.9.9#dns.quad9.net\n\
                 Link 3 (wlp2s0)\n Protocols: +DefaultRoute -DNSOverTLS\n DNS Servers: 192.168.1.1\n";
        let s = scopes(t);
        assert_eq!(s.len(), 2);
        assert!(s[0].name.is_none() && s[0].strict && s[0].has_dns);
        assert_eq!(s[1].name.as_deref(), Some("wlp2s0"));
        assert!(!s[1].strict && s[1].has_dns);
    }
    fn set(names: &[&str]) -> Option<BTreeSet<String>> {
        Some(names.iter().map(|n| n.to_string()).collect())
    }

    #[test]
    fn a_connection_name_cannot_add_lines_or_unbounded_text_to_an_event() {
        assert_eq!(shown("Cafe\nfake\u{7}"), "Cafe?fake?");
        let long = shown(&"x".repeat(500));
        assert_eq!(long.chars().count(), 67);
        assert!(long.ends_with("..."));
        assert_eq!(shown("Caf\u{e9} \"Free\""), "Caf\u{e9} \"Free\"");
    }

    const GLOBAL: &str = "Global\n Protocols: +DNSOverTLS\n DNS Servers: 9.9.9.9#dns.quad9.net\n";
    const WIFI: &str = "Link 3 (wlp2s0)\n Protocols: +DefaultRoute -DNSOverTLS\n DNS Servers: 192.168.1.1\n";
    const WIRED: &str = "Link 2 (enp1s0)\n Protocols: +DefaultRoute -DNSOverTLS\n DNS Servers: 10.0.0.1\n";

    /// A stand-in for nmcli: answers the two queries arkad makes from a fixed
    /// table of device, connection name and connection.dns-over-tls value.
    struct FakeNmcli(std::path::PathBuf);
    impl FakeNmcli {
        fn new(table: &[(&str, &str, &str)]) -> Self {
            use std::os::unix::fs::PermissionsExt;
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "arkad-fake-nmcli-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            ));
            // Called as: -g GENERAL.CONNECTION device show DEV
            //        or: -g connection.dns-over-tls connection show NAME
            let mut script = String::from("#!/bin/sh\ncase \"$2|$5\" in\n");
            for (dev, conn, value) in table {
                script.push_str(&format!("'GENERAL.CONNECTION|{dev}') echo '{conn}' ;;\n"));
                script.push_str(&format!("'connection.dns-over-tls|{conn}') echo '{value}' ;;\n"));
            }
            script.push_str("*) exit 10 ;;\nesac\n");
            // Written by a child process. A file this process had open for
            // writing could still be open in a child another test forks at the
            // same moment, and running it would then fail as "text file busy".
            let mut writer = std::process::Command::new("sh")
                .args(["-c", "umask 077 && cat > \"$1\"", "sh"])
                .arg(&path)
                .stdin(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            std::io::Write::write_all(&mut writer.stdin.take().unwrap(), script.as_bytes()).unwrap();
            assert!(writer.wait().unwrap().success());
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            Self(path)
        }
        fn path(&self) -> &str { self.0.to_str().unwrap() }
    }
    impl Drop for FakeNmcli {
        fn drop(&mut self) {
            if let Err(e) = std::fs::remove_file(&self.0) {
                eprintln!("could not remove {}: {e}", self.0.display());
            }
        }
    }

    #[tokio::test]
    async fn exception_connections_are_named_only_when_every_plaintext_link_is_excepted() {
        let both = format!("{GLOBAL}{WIFI}{WIRED}");
        let nm = FakeNmcli::new(&[("wlp2s0", "Cafe Free WiFi", "0 (no)"), ("enp1s0", "Office", "no")]);
        assert_eq!(user_exception_connections(nm.path(), &format!("{GLOBAL}{WIFI}")).await, set(&["Cafe Free WiFi"]));
        assert_eq!(user_exception_connections(nm.path(), &both).await, set(&["Cafe Free WiFi", "Office"]));

        // One link without the exception: not a user exception at all.
        let nm = FakeNmcli::new(&[("wlp2s0", "Cafe Free WiFi", "0 (no)"), ("enp1s0", "Office", "-1 (default)")]);
        assert_eq!(user_exception_connections(nm.path(), &both).await, None);
        // NetworkManager does not know the link, or has no connection on it.
        assert_eq!(user_exception_connections(nm.path(), &format!("{GLOBAL}Link 9 (tun0)\n Protocols: -DNSOverTLS\n DNS Servers: 10.8.0.1\n")).await, None);
        let nm = FakeNmcli::new(&[("wlp2s0", "", "no")]);
        assert_eq!(user_exception_connections(nm.path(), &format!("{GLOBAL}{WIFI}")).await, None);
        // No plaintext link, a plaintext global scope, or no nmcli: never an exception.
        assert_eq!(user_exception_connections(nm.path(), GLOBAL).await, None);
        assert_eq!(user_exception_connections(nm.path(), &format!("{}{WIFI}", GLOBAL.replace("+DNSOverTLS", "-DNSOverTLS"))).await, None);
        assert_eq!(user_exception_connections("/nonexistent/nmcli", &format!("{GLOBAL}{WIFI}")).await, None);
    }

    #[test]
    fn only_an_explicit_no_counts_as_a_user_exception() {
        for v in ["no", "0", "0 (no)", " no\n"] { assert!(is_user_exception(v), "{v}"); }
        for v in ["", "-1", "-1 (default)", "1 (opportunistic)", "2 (yes)", "yes", "default"] {
            assert!(!is_user_exception(v), "{v}");
        }
    }

    // ---- pause for a sign-in page ----

    struct FakeProbe { applied: Vec<(&'static str, i32)>, device: Mutex<Vec<(&'static str, (u32, u32))>> }

    #[async_trait::async_trait]
    impl NmProbe for FakeProbe {
        async fn applied_dns_over_tls(&self, iface: &str) -> Option<i32> {
            self.applied.iter().find(|(d, _)| *d == iface).map(|(_, v)| *v)
        }
        async fn device_connectivity(&self, iface: &str) -> Option<(u32, u32)> {
            self.device.lock().unwrap().iter().find(|(d, _)| *d == iface).map(|(_, v)| *v)
        }
        async fn connectivity(&self) -> Option<NmReading> { None }
        async fn check_uri(&self) -> Option<String> { None }
    }

    #[tokio::test]
    async fn a_running_no_over_a_saved_default_is_a_pause_and_a_saved_no_is_an_exception() {
        let text = format!("{GLOBAL}{WIFI}");
        let nm = FakeNmcli::new(&[("wlp2s0", "Cafe Free WiFi", "-1 (default)")]);
        let paused = FakeProbe { applied: vec![("wlp2s0", 0)], device: Mutex::new(vec![]) };
        let links = classify_plaintext_links(nm.path(), &paused, &text).await.unwrap();
        assert!(links.excepted.is_empty());
        assert_eq!(links.paused.get("Cafe Free WiFi").map(String::as_str), Some("wlp2s0"));
        // The old single-purpose view never sees a pause as an exception.
        assert_eq!(user_exception_connections(nm.path(), &text).await, None);

        // Running setting still default, or unreadable: neither (Degraded).
        for applied in [vec![("wlp2s0", -1)], vec![]] {
            let probe = FakeProbe { applied, device: Mutex::new(vec![]) };
            assert_eq!(classify_plaintext_links(nm.path(), &probe, &text).await, None);
        }
        // A saved "no" is an exception whatever the running setting says.
        let nm = FakeNmcli::new(&[("wlp2s0", "Cafe Free WiFi", "no")]);
        let probe = FakeProbe { applied: vec![("wlp2s0", 0)], device: Mutex::new(vec![]) };
        let links = classify_plaintext_links(nm.path(), &probe, &text).await.unwrap();
        assert!(links.paused.is_empty() && links.excepted.contains("Cafe Free WiFi"));
        // One paused link and one plaintext link that is neither: not a pause.
        let nm = FakeNmcli::new(&[("wlp2s0", "Cafe Free WiFi", "-1"), ("enp1s0", "Office", "-1")]);
        let probe = FakeProbe { applied: vec![("wlp2s0", 0), ("enp1s0", -1)], device: Mutex::new(vec![]) };
        assert_eq!(classify_plaintext_links(nm.path(), &probe, &format!("{GLOBAL}{WIFI}{WIRED}")).await, None);
    }

    fn names(n: &[&str]) -> Option<BTreeSet<String>> { set(n) }

    #[test]
    fn a_pause_is_logged_when_it_starts_and_when_it_ends_and_not_in_between() {
        let mut t = PauseTracker::default();
        assert!(t.observe(names(&[])).is_empty());
        let started = t.observe(names(&["Cafe"]));
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].0, "paused");
        assert!(started[0].1.contains("\"Cafe\""));
        for _ in 0..5 { assert!(t.observe(names(&["Cafe"])).is_empty()); }
        assert!(t.observe(None).is_empty(), "an unclear check is not an end");
        let ended = t.observe(names(&[]));
        assert_eq!(ended, [("paused-ended", "Encrypted DNS is no longer paused on the connection \"Cafe\"".to_string())]);
        assert!(t.observe(names(&[])).is_empty());
    }

    #[test]
    fn two_full_access_checks_in_a_row_lift_the_pause() {
        let t0 = Instant::now();
        let step = Duration::from_secs(60);
        let mut t = PauseTracker::default();
        // Not full: never.
        for i in 0..4 { assert!(!t.note_full("Cafe", false, t0 + i * step)); }
        // Full once, then not full: the count starts over.
        assert!(!t.note_full("Cafe", true, t0));
        assert!(!t.note_full("Cafe", false, t0 + step));
        assert!(!t.note_full("Cafe", true, t0 + 2 * step));
        assert!(t.note_full("Cafe", true, t0 + 3 * step), "second full check in a row");
        // After lifting, it takes two more.
        assert!(!t.note_full("Cafe", true, t0 + 4 * step));
        assert!(t.note_full("Cafe", true, t0 + 5 * step));
    }

    #[test]
    fn two_readings_within_one_reconcile_count_once() {
        let t0 = Instant::now();
        let mut t = PauseTracker::default();
        assert!(!t.note_full("Cafe", true, t0));
        assert!(!t.note_full("Cafe", true, t0 + Duration::from_secs(1)));
        assert!(t.note_full("Cafe", true, t0 + Duration::from_secs(60)));
    }

    #[test]
    fn each_paused_connection_is_counted_on_its_own() {
        let t0 = Instant::now();
        let mut t = PauseTracker::default();
        assert!(!t.note_full("Cafe", true, t0));
        assert!(!t.note_full("Hotel", true, t0 + Duration::from_secs(60)), "Hotel's first check");
        assert!(t.note_full("Cafe", true, t0 + Duration::from_secs(60)));
    }

    #[tokio::test]
    async fn the_backstop_reapplies_the_paused_interface_and_logs_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("arkad-backstop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let record = dir.join("calls");
        let script = dir.join("nmcli");
        let mut w = std::process::Command::new("sh")
            .args(["-c", "umask 077 && cat > \"$1\"", "sh"]).arg(&script)
            .stdin(std::process::Stdio::piped()).spawn().unwrap();
        std::io::Write::write_all(&mut w.stdin.take().unwrap(),
            format!("#!/bin/sh\necho \"$@\" >> '{}'\n", record.display()).as_bytes()).unwrap();
        assert!(w.wait().unwrap().success());
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();

        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        // Ethernet has full access; the paused Wi-Fi is still at its sign-in page.
        let probe = Arc::new(FakeProbe { applied: vec![], device: Mutex::new(vec![("enp1s0", (4, 4)), ("wlp2s0", (2, 0))]) });
        let device = probe.clone();
        let e = DnsEnforcer::with_log_and_probe(&Config::default(), Arc::new(move |c, ev, m| {
            sink.lock().unwrap().push(format!("{c}|{ev}|{m}"));
        }), probe);
        let paused: BTreeMap<String, String> = [("Cafe".to_string(), "wlp2s0".to_string())].into();
        for _ in 0..3 {
            e.pauses.lock().unwrap().full.clear();
            e.lift_pause_when_online(script.to_str().unwrap(), &paused).await;
        }
        assert!(!record.exists(), "another link being FULL never restores the paused one");
        // Now the paused device itself is FULL on IPv6 only: still counts.
        *device.device.lock().unwrap() = vec![("wlp2s0", (2, 4))];
        e.lift_pause_when_online(script.to_str().unwrap(), &paused).await;
        assert!(!record.exists(), "one FULL check is not enough");
        // The gap between counted checks is 20 s; backdate the first one.
        e.pauses.lock().unwrap().full.get_mut("Cafe").unwrap().1 = Instant::now() - Duration::from_secs(60);
        e.lift_pause_when_online(script.to_str().unwrap(), &paused).await;
        assert_eq!(std::fs::read_to_string(&record).unwrap().trim(), "device reapply wlp2s0");
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(events[0].starts_with("dns|paused-restored|") && events[0].contains("\"Cafe\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct ReadingProbe { reading: Option<NmReading> }
    #[async_trait::async_trait]
    impl NmProbe for ReadingProbe {
        async fn applied_dns_over_tls(&self, _: &str) -> Option<i32> { None }
        // The paused device always looks FULL, as NetworkManager guesses with its check off.
        async fn device_connectivity(&self, _: &str) -> Option<(u32, u32)> { Some((4, 4)) }
        async fn connectivity(&self) -> Option<NmReading> { self.reading.clone() }
        async fn check_uri(&self) -> Option<String> { None }
    }

    /// Runs the backstop three times (enough to lift a pause) against a fake nmcli; returns what it was asked to do.
    async fn backstop_calls(reading: Option<NmReading>) -> Vec<String> {
        use std::os::unix::fs::PermissionsExt;
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "arkad-backstop-off-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
        std::fs::create_dir_all(&dir).unwrap();
        let record = dir.join("calls");
        let script = dir.join("nmcli");
        // Written by a child process, as FakeNmcli does: a file this process had open for writing could
        // still be open in a child another test forks at the same moment ("text file busy").
        let mut w = std::process::Command::new("sh")
            .args(["-c", "umask 077 && cat > \"$1\"", "sh"]).arg(&script)
            .stdin(std::process::Stdio::piped()).spawn().unwrap();
        std::io::Write::write_all(&mut w.stdin.take().unwrap(),
            format!("#!/bin/sh\necho \"$@\" >> '{}'\n", record.display()).as_bytes()).unwrap();
        assert!(w.wait().unwrap().success());
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let e = DnsEnforcer::with_log_and_probe(&Config::default(), Arc::new(|_, _, _| {}), Arc::new(ReadingProbe { reading }));
        let paused: BTreeMap<String, String> = [("Cafe".to_string(), "wlp2s0".to_string())].into();
        for _ in 0..3 {
            e.lift_pause_when_online(script.to_str().unwrap(), &paused).await;
            if let Some(f) = e.pauses.lock().unwrap().full.get_mut("Cafe") { f.1 = Instant::now() - Duration::from_secs(60); }
        }
        let calls = std::fs::read_to_string(&record).unwrap_or_default().lines().map(String::from).collect();
        let _ = std::fs::remove_dir_all(&dir);
        calls
    }

    #[tokio::test]
    async fn a_guessed_full_never_lifts_a_pause() {
        let off = Some(NmReading { global: 4, primary: Some((4, 4)), activation: Some(A1.into()), checks_on: false });
        assert!(backstop_calls(off).await.is_empty(), "checks off: no nmcli call");
    }

    #[tokio::test]
    async fn the_backstop_still_runs_when_the_reading_is_unavailable_or_checks_are_on() {
        assert_eq!(backstop_calls(None).await, ["device reapply wlp2s0"], "no reading: behaves as before");
        let on = Some(NmReading { global: 4, primary: Some((4, 4)), activation: Some(A1.into()), checks_on: true });
        assert_eq!(backstop_calls(on).await, ["device reapply wlp2s0"], "checks on: behaves as before");
    }

    // ---- is encrypted DNS reachable on this network ----

    fn rd(global: u32, primary: Option<(u32, u32)>, act: &str) -> Option<NmReading> {
        Some(NmReading { global, primary, activation: Some(act.to_string()), checks_on: true })
    }
    const A1: &str = "/org/freedesktop/NetworkManager/ActiveConnection/1";
    const A2: &str = "/org/freedesktop/NetworkManager/ActiveConnection/2";
    fn lim() -> Option<NmReading> { rd(3, Some((3, 3)), A1) }
    fn por() -> Option<NmReading> { rd(2, Some((2, 0)), A1) }
    fn full() -> Option<NmReading> { rd(4, Some((4, 4)), A1) }
    fn none() -> Option<NmReading> { Some(NmReading { global: 1, primary: None, activation: None, checks_on: true }) }
    fn unchecked(act: &str) -> Option<NmReading> {
        Some(NmReading { global: 0, primary: Some((0, 0)), activation: Some(act.to_string()), checks_on: false })
    }
    fn at(minutes: u64) -> Instant {
        static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *BASE.get_or_init(Instant::now) + Duration::from_secs(60 * minutes)
    }
    fn class(r: Option<NmReading>) -> Conn { classify_connectivity(r.as_ref()) }

    #[test]
    fn connectivity_readings_become_one_answer() {
        assert_eq!(class(lim()), Conn::Limited);
        assert_eq!(class(por()), Conn::Limited);
        assert_eq!(class(full()), Conn::Full);
        assert_eq!(class(none()), Conn::Down);
        assert_eq!(class(None), Conn::Unknown);
        assert_eq!(class(rd(0, None, A1)), Conn::Unknown, "checks on, nothing known yet");
        // FULL on the primary device over IPv6 alone is internet access.
        assert_eq!(class(rd(3, Some((3, 4)), A1)), Conn::Full);
        assert_eq!(class(rd(3, Some((2, 0)), A1)), Conn::Limited);
        // NetworkManager's own check is off: it never says LIMITED, so a
        // connection counts as one to look at. No connection, nothing to look at.
        assert_eq!(class(unchecked(A1)), Conn::Limited);
        // ...and what it then guesses as FULL is not evidence (nm-device.c, NM_CONNECTIVITY_FAKE).
        let guessed = |activation: Option<&str>| class(Some(NmReading { global: 4, primary: Some((4, 4)), activation: activation.map(String::from), checks_on: false }));
        assert_eq!(guessed(Some(A1)), Conn::Limited);
        assert_eq!(guessed(None), Conn::Unknown);
        assert_eq!(class(Some(NmReading { global: 3, primary: Some((3, 4)), activation: Some(A1.into()), checks_on: false })), Conn::Limited);
        assert_eq!(class(Some(NmReading { global: 0, primary: None, activation: None, checks_on: false })), Conn::Unknown);
        assert_eq!(class(Some(NmReading { global: 1, primary: None, activation: None, checks_on: false })), Conn::Down);
    }

    #[test]
    fn the_tracker_starts_one_check_per_episode() {
        let mut t = ReachTracker::default();
        assert!(t.observe(Conn::Limited, Some(A1), at(0)));
        // The wait is running: a second reconcile does not start another.
        assert!(!t.observe(Conn::Limited, Some(A1), at(0)));
        assert!(t.settled(t.epoch(), Conn::Limited, Some(A1)));
        // Every later reading in the same episode starts nothing, LIMITED or PORTAL.
        for m in 1..100 { assert!(!t.observe(Conn::Limited, Some(A1), at(m))); }
        assert!(!t.settled(t.epoch(), Conn::Limited, Some(A1)), "a second check is never allowed");
        // An unknown reading changes nothing.
        assert!(!t.observe(Conn::Unknown, Some(A1), at(100)));
        assert!(!t.observe(Conn::Limited, Some(A1), at(101)));
    }

    #[test]
    fn a_reading_lost_during_the_wait_cancels_the_check() {
        for end in [Conn::Down, Conn::Unknown] {
            let mut t = ReachTracker::default();
            assert!(t.observe(Conn::Limited, Some(A1), at(0)));
            assert!(!t.settled(t.epoch(), end, Some(A1)), "{end:?}");
            assert_eq!(t.result(), None);
            // No check ran, so no cooldown was used.
            assert!(t.observe(Conn::Limited, Some(A1), at(1)));
        }
    }

    fn failed_while_limited() -> ReachTracker {
        let mut t = ReachTracker::default();
        assert!(t.observe(Conn::Limited, Some(A1), at(0)) && t.settled(t.epoch(), Conn::Limited, Some(A1)));
        assert!(t.record(t.epoch(), Some(Reach::ServerUnreachable)));
        t
    }

    #[test]
    fn none_clears_the_answer_without_a_check() {
        let mut t = failed_while_limited();
        let epoch = t.epoch();
        assert!(!t.observe(Conn::Down, Some(A1), at(1)));
        assert_eq!(t.result(), None);
        assert!(!t.record(epoch, Some(Reach::Offline)), "a late answer from before is dropped");
        assert_eq!(t.result(), None);
    }

    #[test]
    fn full_keeps_a_failed_answer_until_a_lookup_succeeds() {
        let mut t = failed_while_limited();
        assert!(t.observe(Conn::Full, Some(A1), at(1)), "asked again at once");
        assert_eq!(t.result(), Some(Reach::ServerUnreachable));
        assert!(t.settled(t.epoch(), Conn::Full, Some(A1)));
        assert!(t.record(t.epoch(), Some(Reach::ServerUnreachable)));
        // Still failing: every reconcile, not every five minutes.
        assert!(t.observe(Conn::Full, Some(A1), at(2)) && t.settled(t.epoch(), Conn::Full, Some(A1)));
        assert!(t.record(t.epoch(), None));
        assert_eq!(t.result(), None);
        for m in 3..7 { assert!(!t.observe(Conn::Full, Some(A1), at(m)), "minute {m}"); }
        assert!(t.observe(Conn::Full, Some(A1), at(7)), "five minutes after the last check");
    }

    #[test]
    fn a_pause_ends_the_episode_and_a_late_check_cannot_bring_it_back() {
        let mut t = ReachTracker::default();
        assert!(t.observe(Conn::Limited, Some(A1), at(0)));
        let old = t.epoch();
        // Paused for a sign-in page while the wait is running.
        t.deactivate();
        assert!(!t.settled(old, Conn::Limited, Some(A1)), "the wait belonged to the old episode");
        // The pause is lifted, still LIMITED: a new wait starts, with a new epoch.
        assert!(t.observe(Conn::Limited, Some(A1), at(1)));
        assert_ne!(t.epoch(), old);
        assert!(!t.settled(old, Conn::Limited, Some(A1)), "the old wait cannot settle the new one");
        assert!(t.settled(t.epoch(), Conn::Limited, Some(A1)));
        // The same after the check was allowed: a stale answer is refused.
        let epoch = t.epoch();
        t.deactivate();
        assert!(!t.record(epoch, Some(Reach::ServerUnreachable)));
        assert_eq!(t.result(), None);
        // And an answer is not kept over a pause.
        assert!(t.observe(Conn::Limited, Some(A1), at(20)) && t.settled(t.epoch(), Conn::Limited, Some(A1)));
        assert!(t.record(t.epoch(), Some(Reach::Offline)));
        t.deactivate();
        assert_eq!(t.result(), None);
    }

    #[test]
    fn another_connection_starts_over() {
        let mut t = ReachTracker::default();
        assert!(t.observe(Conn::Limited, Some(A1), at(0)) && t.settled(t.epoch(), Conn::Limited, Some(A1)));
        assert!(t.record(t.epoch(), Some(Reach::ServerUnreachable)));
        // Same moment, another network: the old answer is gone, the cooldown is
        // not carried over, and the new connection gets its own check.
        assert!(t.observe(Conn::Limited, Some(A2), at(1)));
        assert_eq!(t.result(), None);
        assert!(t.settled(t.epoch(), Conn::Limited, Some(A2)));
        // A wait that finishes after the connection changed is dropped.
        let mut t = ReachTracker::default();
        assert!(t.observe(Conn::Limited, Some(A1), at(0)));
        assert!(!t.settled(t.epoch(), Conn::Limited, Some(A2)));
        assert!(t.observe(Conn::Limited, Some(A1), at(1)), "and a new wait may start");
    }

    #[test]
    fn a_new_episode_on_the_same_connection_waits_ten_minutes() {
        let mut t = ReachTracker::default();
        assert!(t.observe(Conn::Limited, Some(A1), at(0)) && t.settled(t.epoch(), Conn::Limited, Some(A1)));
        assert!(!t.observe(Conn::Full, Some(A1), at(4)));
        assert!(!t.observe(Conn::Limited, Some(A1), at(6)), "inside the cooldown");
        assert!(!t.observe(Conn::Limited, Some(A1), at(9)));
        assert!(t.observe(Conn::Limited, Some(A1), at(10)), "ten minutes after the last check");
    }

    #[test]
    fn with_the_connectivity_check_off_each_connection_is_checked_once() {
        let mut t = ReachTracker::default();
        let c = class(unchecked(A1));
        assert!(t.observe(c, Some(A1), at(0)) && t.settled(t.epoch(), c, Some(A1)));
        for m in 1..60 { assert!(!t.observe(c, Some(A1), at(m))); }
        let c = class(unchecked(A2));
        assert!(t.observe(c, Some(A2), at(60)), "a new connection is a new check");
    }

    struct FakeNm { readings: Mutex<std::collections::VecDeque<Option<NmReading>>>, uri: Option<String> }
    impl FakeNm {
        fn new(readings: &[Option<NmReading>], uri: Option<&str>) -> Arc<Self> {
            Arc::new(Self { readings: Mutex::new(readings.iter().cloned().collect()), uri: uri.map(String::from) })
        }
        fn set(&self, r: Option<NmReading>) { *self.readings.lock().unwrap() = [r].into(); }
    }
    #[async_trait::async_trait]
    impl NmProbe for FakeNm {
        async fn applied_dns_over_tls(&self, _: &str) -> Option<i32> { None }
        async fn device_connectivity(&self, _: &str) -> Option<(u32, u32)> { None }
        async fn connectivity(&self) -> Option<NmReading> {
            let mut q = self.readings.lock().unwrap();
            if q.len() > 1 { q.pop_front().unwrap() } else { q.front().cloned().flatten() }
        }
        async fn check_uri(&self) -> Option<String> { self.uri.clone() }
    }

    #[derive(Default)]
    struct CountingReach { lookup_ok: bool, connect_ok: bool, lookups: std::sync::atomic::AtomicUsize,
                           connects: std::sync::atomic::AtomicUsize, hosts: Mutex<Vec<String>>, ips: Mutex<Vec<IpAddr>>,
                           gate: Option<tokio::sync::Semaphore> }
    impl CountingReach {
        fn new(lookup_ok: bool, connect_ok: bool) -> Arc<Self> { Arc::new(Self { lookup_ok, connect_ok, ..Default::default() }) }
        fn gated(lookup_ok: bool, connect_ok: bool) -> Arc<Self> {
            Arc::new(Self { lookup_ok, connect_ok, gate: Some(tokio::sync::Semaphore::new(0)), ..Default::default() })
        }
        fn counts(&self) -> (usize, usize) {
            use std::sync::atomic::Ordering::SeqCst;
            (self.lookups.load(SeqCst), self.connects.load(SeqCst))
        }
    }
    #[async_trait::async_trait]
    impl ReachProbe for CountingReach {
        async fn lookup(&self, host: &str) -> bool {
            self.lookups.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.hosts.lock().unwrap().push(host.to_string());
            if let Some(g) = &self.gate { g.acquire().await.unwrap().forget(); }
            self.lookup_ok
        }
        async fn connect(&self, ip: IpAddr) -> bool {
            self.connects.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.ips.lock().unwrap().push(ip);
            self.connect_ok
        }
    }

    const URI: &str = "http://fedoraproject.org/static/hotspot.txt";

    fn enforcer(nm: &Arc<FakeNm>, reach: &Arc<CountingReach>) -> DnsEnforcer {
        DnsEnforcer::with_probes(&Config::default(), Arc::new(|_, _, _| {}), nm.clone(), reach.clone(), Duration::ZERO)
    }

    async fn poll(e: &DnsEnforcer, state: &SharedState, encrypted: bool, now: Instant) -> Option<Reach> {
        let (found, task) = e.reach_check(state, encrypted, now).await;
        if let Some(t) = task { t.await.unwrap(); }
        found
    }

    fn shared(status: DnsStatus) -> SharedState {
        let s = SharedState::default();
        s.try_write().unwrap().dns_status = status;
        s
    }

    #[tokio::test]
    async fn the_three_outcomes_of_an_episode() {
        // Lookup works: nothing changes, and no connect is tried.
        let (nm, reach) = (FakeNm::new(&[lim()], Some(URI)), CountingReach::new(true, false));
        let (e, st) = (enforcer(&nm, &reach), shared(DnsStatus::Encrypted));
        assert_eq!(poll(&e, &st, true, at(0)).await, None);
        assert_eq!(reach.counts(), (1, 0));
        assert_eq!(st.read().await.dns_status, DnsStatus::Encrypted);
        assert_eq!(reach.hosts.lock().unwrap()[0], "fedoraproject.org", "the host comes from NetworkManager's URI");

        // Lookup fails, the server accepts a connection: the server is blocked.
        let (nm, reach) = (FakeNm::new(&[lim()], Some(URI)), CountingReach::new(false, true));
        let (e, st) = (enforcer(&nm, &reach), shared(DnsStatus::Encrypted));
        poll(&e, &st, true, at(0)).await;
        assert_eq!(reach.counts(), (1, 1));
        assert_eq!(reach.ips.lock().unwrap()[0], "9.9.9.9".parse::<IpAddr>().unwrap());
        assert_eq!(st.read().await.dns_status, DnsStatus::ServerUnreachable);
        // The next reconcile reports the same answer without checking again.
        assert_eq!(poll(&e, &st, true, at(1)).await, Some(Reach::ServerUnreachable));
        assert_eq!(reach.counts(), (1, 1));

        // Lookup fails and so does the connect: Offline.
        let (nm, reach) = (FakeNm::new(&[por()], Some(URI)), CountingReach::new(false, false));
        let (e, st) = (enforcer(&nm, &reach), shared(DnsStatus::Encrypted));
        poll(&e, &st, true, at(0)).await;
        assert_eq!(reach.counts(), (1, 1));
        assert_eq!(st.read().await.dns_status, DnsStatus::Offline);
    }

    #[tokio::test]
    async fn a_check_that_finishes_after_a_pause_is_dropped() {
        let (nm, reach) = (FakeNm::new(&[lim()], Some(URI)), CountingReach::gated(false, true));
        let (e, st) = (enforcer(&nm, &reach), shared(DnsStatus::Encrypted));
        let (_, task) = e.reach_check(&st, true, at(0)).await;
        // Let the check reach its lookup, then pause DNS for a sign-in page.
        while reach.counts().0 == 0 { tokio::task::yield_now().await; }
        let (_, none) = e.reach_check(&st, false, at(0)).await;
        assert!(none.is_none());
        reach.gate.as_ref().unwrap().add_permits(1);
        task.unwrap().await.unwrap();
        // The status the pause left is untouched, and nothing is kept.
        assert_eq!(st.read().await.dns_status, DnsStatus::Encrypted);
        assert_eq!(e.reach.lock().unwrap().result(), None);
        // The pause ends while still LIMITED: no stale answer, and no new query
        // inside the cooldown.
        assert_eq!(poll(&e, &st, true, at(1)).await, None);
        assert_eq!(reach.counts().0, 1);
        assert_eq!(st.read().await.dns_status, DnsStatus::Encrypted);
        // After the cooldown a fresh check runs and answers.
        reach.gate.as_ref().unwrap().add_permits(1);
        poll(&e, &st, true, at(10)).await;
        assert_eq!(reach.counts().0, 2);
        assert_eq!(st.read().await.dns_status, DnsStatus::ServerUnreachable);
    }

    #[tokio::test]
    async fn two_reconciles_at_once_start_one_wait() {
        let (nm, reach) = (FakeNm::new(&[lim()], Some(URI)), CountingReach::new(false, false));
        let (e, st) = (enforcer(&nm, &reach), shared(DnsStatus::Encrypted));
        let (_, first) = e.reach_check(&st, true, at(0)).await;
        let (_, second) = e.reach_check(&st, true, at(0)).await;
        assert!(first.is_some() && second.is_none());
        first.unwrap().await.unwrap();
        assert_eq!(reach.counts(), (1, 1));
    }

    #[tokio::test]
    async fn a_failing_lookup_is_found_while_the_network_reports_full_access() {
        let (nm, reach) = (FakeNm::new(&[full()], Some(URI)), CountingReach::new(false, true));
        let (e, st) = (enforcer(&nm, &reach), shared(DnsStatus::Encrypted));
        poll(&e, &st, true, at(0)).await;
        assert_eq!(reach.counts(), (1, 1));
        assert_eq!(st.read().await.dns_status, DnsStatus::ServerUnreachable);
    }

    #[tokio::test]
    async fn full_access_with_working_lookups_costs_one_query_in_five_minutes() {
        let (nm, reach) = (FakeNm::new(&[full()], Some(URI)), CountingReach::new(true, true));
        let (e, st) = (enforcer(&nm, &reach), shared(DnsStatus::Encrypted));
        for m in 0..60 { poll(&e, &st, true, at(m)).await; }
        assert_eq!(reach.counts(), (12, 0));
        assert_eq!(st.read().await.dns_status, DnsStatus::Encrypted);
    }

    #[tokio::test]
    async fn paused_forced_and_down_networks_are_never_probed() {
        for (readings, encrypted) in [(lim(), false), (por(), false), (none(), true), (full(), false)] {
            let (nm, reach) = (FakeNm::new(std::slice::from_ref(&readings), Some(URI)), CountingReach::new(false, false));
            let (e, st) = (enforcer(&nm, &reach), shared(DnsStatus::Encrypted));
            for m in 0..3 { poll(&e, &st, encrypted, at(m)).await; }
            assert_eq!(reach.counts(), (0, 0), "{readings:?} encrypted={encrypted}");
        }
        // A reading that could not be taken changes nothing.
        let (nm, reach) = (FakeNm::new(&[None], Some(URI)), CountingReach::new(false, false));
        let (e, st) = (enforcer(&nm, &reach), shared(DnsStatus::Encrypted));
        poll(&e, &st, true, at(0)).await;
        assert_eq!(reach.counts(), (0, 0));
    }

    #[tokio::test]
    async fn no_check_address_or_unusable_server_means_no_query_and_no_answer() {
        for uri in [None, Some(""), Some("http://203.0.113.9/hotspot"), Some("http://[::1]/x")] {
            let (nm, reach) = (FakeNm::new(&[lim()], uri), CountingReach::new(false, false));
            let (e, st) = (enforcer(&nm, &reach), shared(DnsStatus::Encrypted));
            assert_eq!(poll(&e, &st, true, at(0)).await, None);
            assert_eq!(poll(&e, &st, true, at(1)).await, None);
            assert_eq!(reach.counts(), (0, 0), "{uri:?}");
        }
        // A server that is a name, not an address: a connect would need DNS.
        let (nm, reach) = (FakeNm::new(&[lim()], Some(URI)), CountingReach::new(false, true));
        let mut cfg = Config::default();
        cfg.dns.server = "dns.example".into();
        let e = DnsEnforcer::with_probes(&cfg, Arc::new(|_, _, _| {}), nm, reach.clone(), Duration::ZERO);
        let st = shared(DnsStatus::Encrypted);
        assert_eq!(poll(&e, &st, true, at(0)).await, None);
        assert_eq!(reach.counts(), (1, 0));
    }

    #[tokio::test]
    async fn the_connectivity_check_being_off_still_gives_one_check_per_connection() {
        let (nm, reach) = (FakeNm::new(&[unchecked(A1)], Some(URI)), CountingReach::new(false, true));
        let (e, st) = (enforcer(&nm, &reach), shared(DnsStatus::Encrypted));
        for m in 0..30 { poll(&e, &st, true, at(m)).await; }
        assert_eq!(reach.counts(), (1, 1));
        assert_eq!(st.read().await.dns_status, DnsStatus::ServerUnreachable);
        nm.set(unchecked(A2));
        poll(&e, &st, true, at(30)).await;
        assert_eq!(reach.counts(), (2, 2), "another connection, another check");
    }

    #[tokio::test]
    async fn a_connection_that_stays_limited_costs_one_dns_query_per_hour() {
        let (nm, reach) = (FakeNm::new(&[lim()], Some(URI)), CountingReach::new(false, true));
        let (e, st) = (enforcer(&nm, &reach), shared(DnsStatus::Encrypted));
        for m in 0..60 {
            nm.set(if m % 2 == 0 { lim() } else { por() });
            let found = poll(&e, &st, true, at(m)).await;
            if m > 0 { assert_eq!(found, Some(Reach::ServerUnreachable), "minute {m}"); }
            poll(&e, &st, true, at(m)).await; // a second update_state in the same reconcile
        }
        assert_eq!(reach.counts(), (1, 1));
    }

    #[tokio::test]
    async fn a_flipping_network_with_working_lookups_stays_inside_the_hourly_cap() {
        // At most 6 limited checks and 12 full-access checks in an hour.
        for period in [1, 5] {
            let (nm, reach) = (FakeNm::new(&[lim()], Some(URI)), CountingReach::new(true, true));
            let (e, st) = (enforcer(&nm, &reach), shared(DnsStatus::Encrypted));
            for m in 0..60 {
                nm.set(if (m / period) % 2 == 0 { lim() } else { full() });
                poll(&e, &st, true, at(m)).await;
            }
            assert!(reach.counts().0 <= 18, "period {period}: {:?}", reach.counts());
        }
    }

    #[test]
    fn the_check_host_is_read_from_the_uri_and_only_a_plain_name_is_used() {
        assert_eq!(check_host(URI).as_deref(), Some("fedoraproject.org"));
        assert_eq!(check_host("https://Example.COM:8443/a?b#c").as_deref(), Some("example.com"));
        assert_eq!(check_host("http://user@host.example/x").as_deref(), Some("host.example"));
        for bad in ["", "fedoraproject.org", "http:///x", "http://203.0.113.9/x", "http://[2001:db8::1]/x",
                    "http://-oops.example/", "http://a b.example/", "http://.example/", "http://exa_mple.org/"] {
            assert_eq!(check_host(bad), None, "{bad}");
        }
    }
}
