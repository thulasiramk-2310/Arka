use super::*;
use std::sync::Mutex;

fn saver(units: &[&str]) -> Saver {
    let mut s = Saver::new(false);
    s.set_units(units.iter().map(|u| u.to_string()).collect());
    s
}

const A: &str = "app-org.mozilla.firefox-1.scope";
const B: &str = "app-org.kde.okular-2.scope";
const T: &str = "app-org.kde.konsole-3.scope";

#[test]
fn plugged_in_or_above_twenty_percent_does_nothing() {
    let mut s = saver(&[A, B]);
    s.set_power(false, 5.0);
    assert!(s.step().is_empty());
    s.set_power(true, 21.0);
    assert!(s.step().is_empty());
    assert!(!s.is_on());
}

#[test]
fn on_battery_at_twenty_turns_on_once_with_notification_hold_and_caps() {
    let mut s = saver(&[A, B]);
    s.set_front(Some(A.into()));
    s.set_power(true, 20.0);
    assert_eq!(s.step(), vec![Action::Notify, Action::Hold, Action::Cap(B.into())]);
    assert!(s.step().is_empty());
    s.set_power(true, 15.0);
    assert!(s.step().is_empty());
}

#[test]
fn plugging_in_releases_and_lifts_every_cap() {
    let mut s = saver(&[A, B]);
    s.set_power(true, 10.0);
    s.step();
    s.set_power(false, 10.0);
    assert_eq!(s.step(), vec![Action::Release, Action::Uncap(B.into()), Action::Uncap(A.into())]);
    assert!(!s.is_on());
}

#[test]
fn manual_on_needs_the_battery_and_is_cleared_by_the_charger() {
    let mut s = saver(&[A]);
    s.set_power(true, 90.0);
    assert!(s.set_manual(true));
    assert_eq!(s.step(), vec![Action::Notify, Action::Hold, Action::Cap(A.into())]);
    s.set_power(false, 90.0);
    assert!(!s.manual());
    assert_eq!(s.step(), vec![Action::Release, Action::Uncap(A.into())]);
    // On the charger it cannot be turned on at all.
    assert!(!s.manual_allowed());
    assert!(!s.set_manual(true));
    assert!(s.step().is_empty());
    // Turning it off is always fine.
    assert!(s.set_manual(false));
}

#[test]
fn a_manual_flag_left_from_before_a_restart_is_cleared_when_the_charger_is_seen() {
    let mut s = saver(&[A]);
    s.set_manual(true); // loaded from the file before the first power reading
    s.set_power(false, 80.0);
    assert!(!s.manual());
    assert!(s.step().is_empty());
}

#[test]
fn manual_off_while_low_on_battery_stays_on() {
    let mut s = saver(&[A]);
    s.set_manual(true);
    s.set_power(true, 10.0);
    s.step();
    s.set_manual(false);
    assert!(s.step().is_empty());
    assert!(s.is_on());
}

#[test]
fn terminals_and_the_front_app_are_never_capped() {
    let mut s = saver(&[A, B, T, "app-org.gnome.Ptyxis-4.scope", "app-kitty-5.scope"]);
    s.set_front(Some(B.into()));
    s.set_power(true, 5.0);
    assert_eq!(s.step(), vec![Action::Notify, Action::Hold, Action::Cap(A.into())]);
}

#[test]
fn terminal_matching_is_by_name_not_by_prefix_of_another_app() {
    assert!(is_terminal("app-org.kde.konsole-3298.scope"));
    assert!(is_terminal("app-org.gnome.Ptyxis@autostart.service"));
    assert!(is_terminal("app-foot-9.scope"));
    assert!(!is_terminal("app-footprint-9.scope"));
    assert!(!is_terminal("app-stellarium-1.scope"));
    assert!(!is_terminal("app-org.mozilla.firefox-1.scope"));
}

#[test]
fn front_change_while_on_lifts_the_new_front_and_caps_the_old_one() {
    let mut s = saver(&[A, B]);
    s.set_front(Some(A.into()));
    s.set_power(true, 5.0);
    s.step();
    s.set_front(Some(B.into()));
    assert_eq!(s.step(), vec![Action::Uncap(B.into()), Action::Cap(A.into())]);
}

#[test]
fn new_apps_are_capped_and_gone_apps_forgotten() {
    let mut s = saver(&[A]);
    s.set_power(true, 5.0);
    s.step();
    s.set_units(vec![A.into(), B.into()]);
    assert_eq!(s.step(), vec![Action::Cap(B.into())]);
    s.set_units(vec![B.into()]);
    // A is gone from the list: lifting it is harmless and keeps the books honest.
    assert_eq!(s.step(), vec![Action::Uncap(A.into())]);
}

#[test]
fn a_hold_released_elsewhere_lifts_the_caps_until_the_next_turn_on() {
    let mut s = saver(&[A]);
    s.set_power(true, 5.0);
    s.step();
    s.profile_released();
    assert_eq!(s.step(), vec![Action::Uncap(A.into())]);
    // Still on, but nothing is limited again, not even apps that start later.
    s.set_units(vec![A.into(), B.into()]);
    s.set_power(true, 4.0);
    assert!(s.step().is_empty());
    assert!(s.is_on());
    s.set_power(false, 4.0);
    assert!(s.step().is_empty()); // no Release: the hold is already gone
    s.set_power(true, 4.0);
    assert_eq!(s.step(), vec![Action::Notify, Action::Hold, Action::Cap(B.into()), Action::Cap(A.into())]);
}

#[test]
fn nothing_is_capped_in_meeting_mode_and_caps_return_after_it() {
    let mut s = saver(&[A]);
    s.set_meeting(true);
    s.set_power(true, 5.0);
    assert_eq!(s.step(), vec![Action::Notify, Action::Hold]);
    s.set_meeting(false);
    assert_eq!(s.step(), vec![Action::Cap(A.into())]);
    s.set_meeting(true);
    assert_eq!(s.step(), vec![Action::Uncap(A.into())]);
}

#[test]
fn shutdown_undoes_everything_even_a_manual_saver() {
    let mut s = saver(&[A, B]);
    s.set_manual(true);
    s.step();
    assert_eq!(s.shutdown(), vec![Action::Release, Action::Uncap(B.into()), Action::Uncap(A.into())]);
    assert!(s.shutdown().is_empty());
}

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<String>>,
    fail_hold: bool,
    fail_unit: Option<&'static str>,
}

impl Backend for Fake {
    async fn set_quota(&self, unit: &str, q: u64) -> Result<(), String> {
        if self.fail_unit == Some(unit) {
            return Err("gone".into());
        }
        self.calls.lock().unwrap().push(format!("quota {unit} {q}"));
        Ok(())
    }
    async fn hold(&self) -> Result<u32, String> {
        if self.fail_hold {
            return Err("no ppd".into());
        }
        self.calls.lock().unwrap().push("hold".into());
        Ok(77)
    }
    async fn release(&self, c: u32) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("release {c}"));
        Ok(())
    }
    async fn notify(&self, s: &str, b: &str) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("notify {s} | {b}"));
        Ok(())
    }
}

#[tokio::test]
async fn applier_records_cap_hold_release_and_uncap_calls() {
    let f = Fake::default();
    let mut s = saver(&[A]);
    let mut ap = Applier::default();
    s.set_power(true, 5.0);
    let acts = s.step();
    ap.apply(&f, &mut s, acts).await;
    s.set_power(false, 5.0);
    let acts = s.step();
    ap.apply(&f, &mut s, acts).await;
    assert_eq!(
        *f.calls.lock().unwrap(),
        vec![
            "notify Battery saver is on | Background apps get less processor time until you plug in.".to_string(),
            "hold".into(),
            format!("quota {A} 500000"),
            "release 77".into(),
            format!("quota {A} {}", u64::MAX),
        ]
    );
    assert_eq!(ap.cookie(), None);
}

#[tokio::test]
async fn release_signal_for_our_cookie_stops_a_second_release() {
    let f = Fake::default();
    let mut s = saver(&[]);
    let mut ap = Applier::default();
    s.set_power(true, 5.0);
    let acts = s.step();
    ap.apply(&f, &mut s, acts).await;
    assert!(!ap.released(5, &mut s));
    assert!(ap.released(77, &mut s));
    s.set_power(false, 5.0);
    let acts = s.step();
    ap.apply(&f, &mut s, acts).await;
    assert!(!f.calls.lock().unwrap().iter().any(|c| c.starts_with("release")));
}

#[tokio::test]
async fn a_failed_hold_or_cap_is_not_remembered() {
    let f = Fake { fail_hold: true, fail_unit: Some(A), ..Default::default() };
    let mut s = saver(&[A, B]);
    let mut ap = Applier::default();
    s.set_power(true, 5.0);
    let acts = s.step();
    ap.apply(&f, &mut s, acts).await;
    assert_eq!(ap.cookie(), None);
    // A failed, so the next scan tries it again; B is not repeated.
    assert_eq!(s.step(), vec![Action::Cap(A.into())]);
    // Plugging in has nothing to release and lifts what is recorded as capped.
    s.set_power(false, 5.0);
    assert_eq!(s.step(), vec![Action::Uncap(B.into()), Action::Uncap(A.into())]);
}

#[test]
fn the_manual_flag_is_kept_in_a_file_and_only_when_on() {
    let dir = std::env::temp_dir().join(format!("arka-bs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let p = dir.join("arka/battery-saver");
    assert!(!load_manual(&p));
    save_manual(&p, true).unwrap();
    assert!(load_manual(&p));
    save_manual(&p, false).unwrap();
    assert!(!p.exists());
    save_manual(&p, false).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn the_start_sweep_lifts_only_the_recorded_units_and_empties_the_record() {
    let dir = std::env::temp_dir().join(format!("arka-sweep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let p = dir.join("arka-priority/capped");
    let rec: BTreeSet<String> = [A.to_string()].into();
    save_capped(&p, &rec).unwrap();
    assert_eq!(load_capped(&p), vec![A.to_string()]);
    let f = Fake::default();
    sweep(&f, &p).await;
    // B has a quota somebody else set: it is not on the list, so it is never touched.
    assert_eq!(*f.calls.lock().unwrap(), vec![format!("quota {A} {}", u64::MAX)]);
    assert!(load_capped(&p).is_empty());
    sweep(&f, &p).await;
    assert_eq!(f.calls.lock().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_capped_record_follows_what_the_saver_limits() {
    let mut s = saver(&[A, B]);
    s.set_front(Some(A.into()));
    s.set_power(true, 5.0);
    s.step();
    assert_eq!(s.capped().iter().collect::<Vec<_>>(), vec![B]);
}
