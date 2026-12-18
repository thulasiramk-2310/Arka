//! Test double: owns one well-known name on the session bus and prints every
//! Inhibit/UnInhibit call. Modes: notif, screen, power; screen-legacy (object
//! only at /ScreenSaver); notif-bare (no Inhibit method); notif-fail and
//! power-fail (Inhibit returns an error).
//! Only for dbus-run-session integration checks.
use std::collections::HashMap;
use zbus::zvariant::OwnedValue;

struct Fake {
    tag: &'static str,
    next: u32,
}

impl Fake {
    fn inhibit(&mut self, extra: &str) -> u32 {
        self.next += 1;
        println!("{} INHIBIT cookie={} {extra}", self.tag, self.next);
        self.next
    }
}

struct Notif(Fake);
#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notif {
    /// Prints what was asked for. With FAKE_ACTION=1 it then answers with the
    /// "turn-off" action after a moment, as a click on the button would.
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        app: String,
        _replaces: u32,
        icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        _expire: i32,
    ) -> u32 {
        let mut k: Vec<_> = hints.iter().map(|(k, v)| format!("{k}={v:?}")).collect();
        k.sort();
        println!("notif NOTIFY app={app:?} icon={icon:?} summary={summary:?} body={body:?} actions={actions:?} hints={k:?}");
        if std::env::var_os("FAKE_ACTION").is_some() {
            let c = conn.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                let _ = c
                    .emit_signal(
                        None::<&str>,
                        "/org/freedesktop/Notifications",
                        "org.freedesktop.Notifications",
                        "ActionInvoked",
                        &(42u32, "turn-off"),
                    )
                    .await;
            });
        }
        42
    }

    fn inhibit(&mut self, app: String, reason: String, hints: HashMap<String, OwnedValue>) -> u32 {
        let k: Vec<_> = hints.keys().cloned().collect();
        self.0.inhibit(&format!("app={app:?} reason={reason:?} hints={k:?}"))
    }
    fn un_inhibit(&mut self, cookie: u32) {
        println!("{} UNINHIBIT cookie={cookie}", self.0.tag);
    }
}

/// A notification server without Inhibit, as in a window manager that has no notification server of its own.
struct Bare;
#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Bare {
    fn close_notification(&self, _id: u32) {}
}

struct Refusing;
#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Refusing {
    fn inhibit(&self, _e: String, _r: String, _h: HashMap<String, OwnedValue>) -> zbus::fdo::Result<u32> {
        println!("notif REFUSED");
        Err(zbus::fdo::Error::Failed("no".into()))
    }
}

struct PowerRefusing;
#[zbus::interface(name = "org.freedesktop.PowerManagement.Inhibit")]
impl PowerRefusing {
    fn inhibit(&self, _app: String, _reason: String) -> zbus::fdo::Result<u32> {
        println!("power REFUSED");
        Err(zbus::fdo::Error::AccessDenied("no".into()))
    }
}

struct Plain(Fake);
#[zbus::interface(name = "org.freedesktop.ScreenSaver")]
impl Plain {
    fn inhibit(&mut self, app: String, reason: String) -> u32 {
        self.0.inhibit(&format!("app={app:?} reason={reason:?}"))
    }
    fn un_inhibit(&mut self, cookie: u32) {
        println!("{} UNINHIBIT cookie={cookie}", self.0.tag);
    }
}

struct Power(Fake);
#[zbus::interface(name = "org.freedesktop.PowerManagement.Inhibit")]
impl Power {
    fn inhibit(&mut self, app: String, reason: String) -> u32 {
        self.0.inhibit(&format!("app={app:?} reason={reason:?}"))
    }
    fn un_inhibit(&mut self, cookie: u32) {
        println!("{} UNINHIBIT cookie={cookie}", self.0.tag);
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> zbus::Result<()> {
    let which = std::env::args().nth(1).unwrap_or_default();
    let b = zbus::connection::Builder::session()?;
    let conn = match which.as_str() {
        "notif" => b
            .serve_at("/org/freedesktop/Notifications", Notif(Fake { tag: "notif", next: 100 }))?
            .name("org.freedesktop.Notifications")?,
        "notif-bare" => b
            .serve_at("/org/freedesktop/Notifications", Bare)?
            .name("org.freedesktop.Notifications")?,
        "notif-fail" => b
            .serve_at("/org/freedesktop/Notifications", Refusing)?
            .name("org.freedesktop.Notifications")?,
        "power-fail" => b
            .serve_at("/org/freedesktop/PowerManagement/Inhibit", PowerRefusing)?
            .name("org.freedesktop.PowerManagement")?,
        "screen-legacy" => b
            .serve_at("/ScreenSaver", Plain(Fake { tag: "screen", next: 200 }))?
            .name("org.freedesktop.ScreenSaver")?,
        "screen" => b
            .serve_at("/org/freedesktop/ScreenSaver", Plain(Fake { tag: "screen", next: 200 }))?
            .name("org.freedesktop.ScreenSaver")?,
        "power" => b
            .serve_at("/org/freedesktop/PowerManagement/Inhibit", Power(Fake { tag: "power", next: 300 }))?
            .name("org.freedesktop.PowerManagement")?,
        _ => panic!("unknown mode, see the file header"),
    }
    .build()
    .await?;
    println!("{which} READY");
    let _keep = conn;
    std::future::pending::<()>().await;
    Ok(())
}
