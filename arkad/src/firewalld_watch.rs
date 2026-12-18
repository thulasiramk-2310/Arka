//! Runs the firewall check when firewalld reports a change, instead of on every minute.
//! Listens to every signal firewalld sends (Reloaded and the zone, service, policy, direct and
//! config change signals all come from the name org.fedoraproject.FirewallD1) and to the name
//! gaining or losing its owner (firewalld restarted). A burst of signals counts as one change.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::{FutureExt, StreamExt};
use tokio::sync::mpsc::UnboundedSender;
use zbus::{Connection, MatchRule, MessageStream};

use crate::enforcers::AsyncEnforcer;
use crate::state::SharedState;

pub const NAME: &str = "org.fedoraproject.FirewallD1";
pub const DEBOUNCE: Duration = Duration::from_secs(1);

/// Opens a fresh connection to the system bus (a dropped connection cannot be reused).
pub type Connector = Arc<dyn Fn() -> BoxFuture<'static, zbus::Result<Connection>> + Send + Sync>;

pub fn system_connector() -> Connector {
    Arc::new(|| Box::pin(Connection::system()))
}

/// How long to wait before the first re-subscribe, and the longest wait.
pub const BACKOFF_START: Duration = Duration::from_secs(1);
pub const BACKOFF_MAX: Duration = Duration::from_secs(30);

/// Sends one `()` per burst of firewalld changes. Sets `watching` once both subscriptions are in
/// place. Ends when the connection drops or the receiver is gone; the caller clears `watching`.
/// With `announce`, sends one `()` right after subscribing: changes made while we were not
/// listening are unknown, so a check follows.
pub async fn events(conn: Connection, tx: &UnboundedSender<()>, debounce: Duration, name: &'static str,
                    watching: &AtomicBool, announce: bool) -> zbus::Result<()> {
    let signals = MatchRule::builder().msg_type(zbus::message::Type::Signal).sender(name)?.build();
    let owner = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.freedesktop.DBus")?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .add_arg(name)?
        .build();
    let mut a = MessageStream::for_match_rule(signals, &conn, None).await?;
    let mut b = MessageStream::for_match_rule(owner, &conn, None).await?;
    watching.store(true, Ordering::SeqCst);
    if announce && tx.send(()).is_err() { return Ok(()); }
    loop {
        tokio::select! {
            m = a.next() => { if m.is_none() { return Ok(()); } }
            m = b.next() => { if m.is_none() { return Ok(()); } }
        }
        // One window per burst: wait, then swallow whatever arrived meanwhile.
        tokio::time::sleep(debounce).await;
        while a.next().now_or_never().flatten().is_some() {}
        while b.next().now_or_never().flatten().is_some() {}
        if tx.send(()).is_err() { return Ok(()); }
    }
}

/// Keeps a subscription alive: when the bus connection drops, waits (1 s doubling to 30 s) and
/// connects again. `watching` is false whenever no subscription is in place.
pub async fn supervise(connect: Connector, tx: UnboundedSender<()>, debounce: Duration, name: &'static str,
                       watching: Arc<AtomicBool>, backoff_start: Duration, backoff_max: Duration) {
    let mut backoff = backoff_start;
    let mut announce = false;
    loop {
        match connect().await {
            Ok(conn) => {
                if let Err(e) = events(conn, &tx, debounce, name, &watching, announce).await {
                    tracing::warn!("firewalld watcher stopped: {e}");
                }
            }
            Err(e) => tracing::warn!("firewalld watcher could not connect: {e}"),
        }
        if watching.swap(false, Ordering::SeqCst) { backoff = backoff_start; }
        if tx.is_closed() { return; }
        tracing::warn!("not watching firewalld; the firewall is checked every minute until the watcher is back");
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(backoff_max);
        announce = true;
    }
}

/// On each change: mark the firewall dirty and check just the firewall control now.
#[allow(clippy::too_many_arguments)]
pub async fn run(connect: Connector, enforcers: Arc<Vec<Box<dyn AsyncEnforcer>>>, state: SharedState,
                 lock: Arc<tokio::sync::Mutex<()>>, changed: Arc<AtomicBool>, watching: Arc<AtomicBool>,
                 debounce: Duration, name: &'static str, backoff: (Duration, Duration)) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let sup = tokio::spawn(supervise(connect, tx, debounce, name, watching, backoff.0, backoff.1));
    while rx.recv().await.is_some() {
        changed.store(true, Ordering::SeqCst);
        let _guard = lock.lock().await;
        crate::reconcile::reconcile_only(&enforcers, &state, false, Some("firewall")).await;
    }
    sup.abort();
}

pub fn spawn(enforcers: Arc<Vec<Box<dyn AsyncEnforcer>>>, state: SharedState, lock: Arc<tokio::sync::Mutex<()>>,
             changed: Arc<AtomicBool>, watching: Arc<AtomicBool>) {
    tokio::spawn(run(system_connector(), enforcers, state, lock, changed, watching, DEBOUNCE, NAME,
                     (BACKOFF_START, BACKOFF_MAX)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::AtomicUsize;
    use crate::{error::ArkadError, state::ArkadState};

    const FAKE: &str = "org.arka.test.FakeFirewallD1";

    struct Bus { child: Child, addr: String }
    impl Drop for Bus { fn drop(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); } }

    /// A private bus at a fixed socket path, so a stopped bus can be brought back at the same address.
    fn bus_at(sock: &std::path::Path) -> Bus {
        let _ = std::fs::remove_file(sock);
        let addr = format!("unix:path={}", sock.display());
        let child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", &format!("--address={addr}")])
            .stdout(Stdio::null()).spawn().expect("dbus-daemon");
        for _ in 0..100 {
            if sock.exists() { break; }
            std::thread::sleep(Duration::from_millis(20));
        }
        Bus { child, addr }
    }

    fn sock(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("arkad-bus-{}-{name}", std::process::id()))
    }

    async fn peer(addr: &str) -> Connection {
        zbus::connection::Builder::address(addr).unwrap().build().await.unwrap()
    }

    fn connector(addr: String) -> Connector {
        Arc::new(move || { let a = addr.clone(); Box::pin(async move {
            zbus::connection::Builder::address(a.as_str())?.build().await
        }) })
    }

    struct Counting(Arc<AtomicUsize>);
    #[async_trait::async_trait]
    impl AsyncEnforcer for Counting {
        fn name(&self) -> &'static str { "firewall" }
        async fn enforce(&self) -> Result<(), ArkadError> { Ok(()) }
        async fn update_state(&self, s: &SharedState) { self.0.fetch_add(1, Ordering::SeqCst); s.write().await.firewall = true; }
    }

    async fn wait_for(n: &AtomicUsize, at_least: usize) -> bool {
        for _ in 0..200 {
            if n.load(Ordering::SeqCst) >= at_least { return true; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    async fn wait_flag(f: &AtomicBool, want: bool) -> bool {
        for _ in 0..200 {
            if f.load(Ordering::SeqCst) == want { return true; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    struct Setup { checks: Arc<AtomicUsize>, changed: Arc<AtomicBool>, watching: Arc<AtomicBool>, task: tokio::task::JoinHandle<()> }

    fn start(addr: &str, debounce_ms: u64) -> Setup {
        let checks = Arc::new(AtomicUsize::new(0));
        let es: Arc<Vec<Box<dyn AsyncEnforcer>>> = Arc::new(vec![Box::new(Counting(checks.clone()))]);
        let state: SharedState = Arc::new(tokio::sync::RwLock::new(ArkadState::default()));
        let (changed, watching) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let task = tokio::spawn(run(connector(addr.to_string()), es, state, Arc::new(tokio::sync::Mutex::new(())),
                                    changed.clone(), watching.clone(), Duration::from_millis(debounce_ms), FAKE,
                                    (Duration::from_millis(100), Duration::from_millis(400))));
        Setup { checks, changed, watching, task }
    }

    #[tokio::test]
    async fn a_firewalld_signal_is_followed_by_one_check_and_a_burst_counts_once() {
        let bus = bus_at(&sock("burst"));
        let fake = peer(&bus.addr).await;
        fake.request_name(FAKE).await.unwrap();
        let t = start(&bus.addr, 150);
        assert!(wait_flag(&t.watching, true).await, "watching once subscribed");
        tokio::time::sleep(Duration::from_millis(200)).await;

        for _ in 0..5 {
            fake.emit_signal(None::<&str>, "/org/fedoraproject/FirewallD1", "org.fedoraproject.FirewallD1", "Reloaded", &()).await.unwrap();
        }
        assert!(wait_for(&t.checks, 1).await, "no check followed the signal");
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(t.checks.load(Ordering::SeqCst), 1, "five signals in a burst are one change");
        assert!(t.changed.load(Ordering::SeqCst), "the firewall was marked changed");

        // A later signal, on another interface (a zone change), is a new change.
        fake.emit_signal(None::<&str>, "/org/fedoraproject/FirewallD1", "org.fedoraproject.FirewallD1.zone", "ServiceAdded", &("arka", "ssh", 0i32)).await.unwrap();
        assert!(wait_for(&t.checks, 2).await);
        t.task.abort();
    }

    #[tokio::test]
    async fn firewalld_restarting_triggers_a_check() {
        let bus = bus_at(&sock("restart"));
        let fake = peer(&bus.addr).await;
        fake.request_name(FAKE).await.unwrap();
        let t = start(&bus.addr, 100);
        assert!(wait_flag(&t.watching, true).await);
        tokio::time::sleep(Duration::from_millis(200)).await;
        fake.release_name(FAKE).await.unwrap();
        assert!(wait_for(&t.checks, 1).await, "losing the name was not noticed");
        fake.request_name(FAKE).await.unwrap();
        assert!(wait_for(&t.checks, 2).await, "getting the name back was not noticed");
        t.task.abort();
    }

    #[tokio::test]
    async fn when_the_bus_drops_watching_goes_false_and_comes_back_with_a_check() {
        let path = sock("drop");
        let mut bus = bus_at(&path);
        let t = start(&bus.addr, 100);
        assert!(wait_flag(&t.watching, true).await, "watching at the start");

        // The bus goes away: not watching any more.
        bus.child.kill().unwrap();
        bus.child.wait().unwrap();
        assert!(wait_flag(&t.watching, false).await, "watching must be false while the bus is gone");
        let before = t.checks.load(Ordering::SeqCst);

        // The bus comes back at the same address: the watcher reconnects and a check follows,
        // because changes made meanwhile are unknown.
        let bus2 = bus_at(&path);
        assert!(wait_flag(&t.watching, true).await, "watching again after the bus is back");
        assert!(wait_for(&t.checks, before + 1).await, "a check follows the re-subscribe");

        // And it really listens again.
        let fake = peer(&bus2.addr).await;
        fake.request_name(FAKE).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let n = t.checks.load(Ordering::SeqCst);
        fake.emit_signal(None::<&str>, "/org/fedoraproject/FirewallD1", "org.fedoraproject.FirewallD1", "Reloaded", &()).await.unwrap();
        assert!(wait_for(&t.checks, n + 1).await);
        t.task.abort();
    }
}
