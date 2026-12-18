use super::*;
use std::sync::{Arc, Mutex};

const HEAD: &str = "0::/user.slice/user-1000.slice/user@1000.service";

fn app(rest: &str) -> Target {
    classify(&format!("{HEAD}/{rest}\n"))
}

fn dir(rest: &str) -> Target {
    Target::App(format!("user.slice/user-1000.slice/user@1000.service/{rest}"))
}

#[test]
fn app_scope_is_marked() {
    assert_eq!(app("app.slice/app-org.mozilla.firefox-4242.scope"), dir("app.slice/app-org.mozilla.firefox-4242.scope"));
}

#[test]
fn app_service_is_marked() {
    assert_eq!(app("app.slice/app-foo@autostart.service"), dir("app.slice/app-foo@autostart.service"));
}

#[test]
fn nested_main_scope_resolves_to_the_unit_above() {
    assert_eq!(
        app("app.slice/app-org.kde.konsole-3298.scope/main.scope"),
        dir("app.slice/app-org.kde.konsole-3298.scope")
    );
    assert_eq!(
        app("app.slice/app-org.kde.konsole-3298.scope/tab(1958).scope"),
        dir("app.slice/app-org.kde.konsole-3298.scope")
    );
}

#[test]
fn session_slice_and_other_slices_are_skipped() {
    assert_eq!(app("session.slice/plasma-kwin_wayland.service"), Target::Skip);
    assert_eq!(app("background.slice/foo.service"), Target::Skip);
    assert_eq!(classify("0::/user.slice/user-1000.slice/session-3.scope\n"), Target::Skip);
    assert_eq!(classify("0::/system.slice/app.slice/app-x.scope\n"), Target::Skip);
}

#[test]
fn a_unit_that_is_not_a_direct_child_or_not_app_is_skipped() {
    assert_eq!(app("app.slice/app-org.gnome.slice/app-x.scope"), Target::Skip);
    assert_eq!(app("app.slice/dbus-:1.5-org.x.service"), Target::Skip);
    assert_eq!(app("app.slice"), Target::Skip);
}

#[test]
fn desktop_pieces_are_never_marked() {
    for u in [
        "app-plasma\\x2dplasmashell@autostart.service",
        "app-org.kde.plasma.browser_integration-1.scope",
        "app-xdg\\x2ddesktop\\x2dportal.service",
        "app-kwin_wayland-9.scope",
        "app-arka\\x2ddock@autostart.service",
        "app-arka\\x2dprivacy\\x2ddots@autostart.service",
        "app-arka\\x2dwheel@autostart.service",
        "app-org.arka.Wheel-5.scope",
        "app-crystal\\x2ddock-77.scope",
    ] {
        assert_eq!(app(&format!("app.slice/{u}")), Target::Skip, "{u}");
    }
}

#[test]
fn other_lines_and_garbage_are_skipped() {
    assert_eq!(classify(""), Target::Skip);
    assert_eq!(classify("1:name=systemd:/x\n"), Target::Skip);
    assert_eq!(target_for_pid(0), Target::Skip);
    assert_eq!(target_for_pid(-5), Target::Skip);
}

#[test]
fn a_pid_that_is_gone_is_skipped() {
    assert_eq!(target_for_pid(i32::MAX), Target::Skip);
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Vec<(String, String)>>>);

impl Marker for Fake {
    fn set(&mut self, d: &str, v: &str) -> std::io::Result<()> {
        if d.contains("gone") {
            return Err(std::io::Error::from_raw_os_error(libc::ENOENT));
        }
        self.0.lock().unwrap().push((d.into(), v.into()));
        Ok(())
    }
}

fn now() -> i64 {
    123456
}

fn t(n: &str) -> Target {
    Target::App(n.into())
}

#[test]
fn focus_marks_new_app_active_and_old_one_inactive_with_a_timestamp() {
    let log = Fake::default();
    let mut f = Focus::new(log.clone(), now);
    f.focus(t("a"));
    f.focus(t("b"));
    let l = log.0.lock().unwrap().clone();
    assert_eq!(l, vec![("a".into(), "-1".into()), ("a".into(), "123456".into()), ("b".into(), "-1".into())]);
    assert_eq!(f.active(), Some("b"));
}

#[test]
fn same_app_again_and_desktop_pieces_write_nothing() {
    let log = Fake::default();
    let mut f = Focus::new(log.clone(), now);
    f.focus(t("a"));
    f.focus(t("a"));
    f.focus(Target::Skip);
    assert_eq!(log.0.lock().unwrap().len(), 1);
    assert_eq!(f.active(), Some("a"));
}

#[test]
fn stop_puts_back_what_it_touched_and_only_once() {
    let log = Fake::default();
    let mut f = Focus::new(log.clone(), now);
    f.focus(t("a"));
    f.deactivate();
    f.deactivate();
    let l = log.0.lock().unwrap().clone();
    assert_eq!(l, vec![("a".into(), "-1".into()), ("a".into(), "123456".into())]);
    assert_eq!(f.active(), None);
}

#[test]
fn a_cgroup_that_vanished_does_not_stick() {
    let log = Fake::default();
    let mut f = Focus::new(log.clone(), now);
    f.focus(t("gone-app"));
    assert_eq!(f.active(), None);
    f.focus(t("a"));
    f.focus(t("gone-2")); // marking fails after a was released
    assert_eq!(f.active(), None);
}

#[tokio::test(start_paused = true)]
async fn debounce_returns_only_the_last_value_after_quiet() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    tx.send(1).unwrap();
    tx.send(2).unwrap();
    let tx2 = tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        tx2.send(3).unwrap();
    });
    let start = tokio::time::Instant::now();
    let v = debounce(&mut rx, Duration::from_millis(300)).await;
    assert_eq!(v, Some(3));
    assert!(start.elapsed() >= Duration::from_millis(500));
}

#[tokio::test(start_paused = true)]
async fn debounce_on_a_closed_channel_ends() {
    let (tx, mut rx) = mpsc::unbounded_channel::<i32>();
    tx.send(7).unwrap();
    drop(tx);
    assert_eq!(debounce(&mut rx, Duration::from_millis(300)).await, Some(7));
    assert_eq!(debounce(&mut rx, Duration::from_millis(300)).await, None);
}

#[test]
fn monotonic_clock_moves_forward() {
    let a = monotonic_micros();
    assert!(a > 0 && monotonic_micros() >= a);
}

#[test]
fn stale_front_marks_are_cleared_on_start() {
    let root = std::env::temp_dir().join(format!("arka-prio-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for d in ["app-a.scope", "app-b.scope", "app-c.scope"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    let (a, b, c) = (root.join("app-a.scope"), root.join("app-b.scope"), root.join("app-c.scope"));
    if set_attr(&a, "-1").is_err() {
        // This filesystem has no user xattrs (tmpfs on older kernels): nothing to check here.
        let _ = std::fs::remove_dir_all(&root);
        return;
    }
    set_attr(&b, "-1").unwrap();
    set_attr(&c, "42").unwrap();
    assert_eq!(clear_stale(&root, 999), 2);
    assert_eq!(get_attr(&a).as_deref(), Some("999"));
    assert_eq!(get_attr(&b).as_deref(), Some("999"));
    assert_eq!(get_attr(&c).as_deref(), Some("42"));
    assert_eq!(clear_stale(&root, 1000), 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn clearing_a_missing_directory_does_nothing() {
    assert_eq!(clear_stale(Path::new("/nonexistent/arka-prio"), 1), 0);
}
