use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

use crate::config::Config;
use crate::error::ArkadError;
use crate::state::SharedState;
use super::AsyncEnforcer;

/// The ArkaOS zone (shipped in /usr/lib/firewalld/zones/arkaos.xml): rejects
/// unsolicited incoming connections; replies to the computer's own
/// connections are still allowed.
const ZONE: &str = "arkaos";

/// The full firewall-cmd check runs when firewalld reports a change and at least this often.
pub const FULL_CHECK_EVERY: Duration = Duration::from_secs(600);
/// While nobody is listening for firewalld's signals, the full check runs this often instead.
pub const UNWATCHED_CHECK_EVERY: Duration = Duration::from_secs(60);

/// The last full check: when it ran and what it found.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LastCheck {
    at: Instant,
    confirmed: bool,
    mdns_allowed: bool,
}

/// Does this observation need the full firewall-cmd check? Yes when firewalld reported a
/// change, there is no earlier result, the earlier result was not a confirmation (keep
/// retrying), or the earlier check is `every` old.
fn needs_full_check(last: Option<&LastCheck>, now: Instant, changed: bool, every: Duration) -> bool {
    match last {
        None => true,
        Some(l) => changed || !l.confirmed || now.duration_since(l.at) >= every,
    }
}

pub struct FirewallEnforcer {
    firewall_cmd: String,
    /// Set when firewalld reported a change; the next observation runs the full check.
    changed: Arc<AtomicBool>,
    last: Mutex<Option<LastCheck>>,
    full_every: Duration,
    /// True while the watcher is subscribed to firewalld's signals.
    watching: Arc<AtomicBool>,
    unwatched_every: Duration,
}

impl FirewallEnforcer {
    pub fn new(_cfg: &Config) -> Self { Self::with_command("firewall-cmd") }

    fn with_command(firewall_cmd: impl Into<String>) -> Self {
        Self { firewall_cmd: firewall_cmd.into(), changed: Arc::new(AtomicBool::new(false)),
               last: Mutex::new(None), full_every: FULL_CHECK_EVERY,
               watching: Arc::new(AtomicBool::new(false)), unwatched_every: UNWATCHED_CHECK_EVERY }
    }

    /// The flag the firewalld watcher sets to say "check now".
    pub fn changed_flag(&self) -> Arc<AtomicBool> { self.changed.clone() }

    /// The flag the watcher keeps true while it is subscribed.
    pub fn watching_flag(&self) -> Arc<AtomicBool> { self.watching.clone() }

    /// How old the last full check may get: ten minutes with the watcher up, a minute without it.
    fn check_every(&self) -> Duration {
        if self.watching.load(Ordering::SeqCst) { self.full_every } else { self.unwatched_every }
    }

    /// The full check: (firewall confirmed, mdns listed in the zone).
    async fn check(&self) -> (bool, bool) {
        let fw = self.firewall_cmd.as_str();
        // Check runtime rules, not just the zone's name: firewall-config and
        // other applications can add exceptions without changing that name.
        let (zones, rules, direct, passthroughs, policies, dhcp, mdns) = tokio::join!(
            crate::command::run_patient(fw, &["--get-active-zones"]),
            crate::command::run_patient(fw, &["--zone=arkaos", "--list-all"]),
            crate::command::run_patient(fw, &["--direct", "--get-all-rules"]),
            crate::command::run_patient(fw, &["--direct", "--get-all-passthroughs"]),
            crate::command::run_patient(fw, &["--list-all-policies"]),
            crate::command::run_patient(fw, &["--info-service=dhcpv6-client"]),
            crate::command::run_patient(fw, &["--info-service=mdns"]),
        );
        // A failed mdns lookup is empty text: restrictive_zone then accepts mdns only if it is not listed.
        let mdns_text = mdns.map(|m| String::from_utf8_lossy(&m.stdout).into_owned()).unwrap_or_default();
        let rules_text = rules.as_ref().map(|r| String::from_utf8_lossy(&r.stdout).into_owned()).unwrap_or_default();
        let on = match (zones, rules, direct, passthroughs, policies, dhcp) {
            (Ok(z), Ok(r), Ok(d), Ok(t), Ok(p), Ok(h)) =>
                only_zone_active(&String::from_utf8_lossy(&z.stdout), ZONE)
                && restrictive_zone(&String::from_utf8_lossy(&r.stdout), &mdns_text)
                && String::from_utf8_lossy(&d.stdout).trim().is_empty()
                && String::from_utf8_lossy(&t.stdout).trim().is_empty()
                && !has_inbound_policy(&String::from_utf8_lossy(&p.stdout))
                && dhcp_service_is_narrow(&String::from_utf8_lossy(&h.stdout)),
            _ => false,
        };
        (on, on && zone_lists_mdns(&rules_text))
    }
}

#[async_trait::async_trait]
impl AsyncEnforcer for FirewallEnforcer {
    fn name(&self) -> &'static str { "firewall" }

    async fn enforce(&self) -> Result<(), ArkadError> {
        // We are about to change the firewall: the check that follows must be a full one.
        self.changed.store(true, Ordering::SeqCst);
        if crate::command::run("systemctl", &["is-active", "--quiet", "firewalld"]).await.is_err() {
            crate::command::run("systemctl", &["start", "firewalld"]).await?;
        }
        let out = crate::command::run_patient(&self.firewall_cmd, &["--get-default-zone"]).await?;
        if String::from_utf8_lossy(&out.stdout).trim() != ZONE {
            crate::command::run_patient(&self.firewall_cmd, &["--set-default-zone", ZONE]).await?;
        }
        // Interfaces the user moved to another zone are left alone; they show
        // up as "Needs attention" instead of being silently changed back.
        Ok(())
    }

    async fn update_state(&self, state: &SharedState) {
        let changed = self.changed.swap(false, Ordering::SeqCst);
        let last = self.last.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (on, mdns) = if needs_full_check(last.as_ref(), Instant::now(), changed, self.check_every()) {
            let (confirmed, mdns_allowed) = self.check().await;
            *self.last.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(LastCheck { at: Instant::now(), confirmed, mdns_allowed });
            (confirmed, mdns_allowed)
        } else {
            last.map(|l| (l.confirmed, l.mdns_allowed)).unwrap_or((false, false))
        };
        let mut s = state.write().await;
        s.firewall = on;
        s.mdns_allowed = mdns;
    }
}

/// `firewall-cmd --get-active-zones` lists each zone name on an unindented
/// line, followed by indented "interfaces:"/"sources:" lines. Configured only
/// when at least one zone is active and every active zone is ours.
fn only_zone_active(text: &str, zone: &str) -> bool {
    let zones: Vec<&str> = text
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with(char::is_whitespace))
        .map(|l| l.split_whitespace().next().unwrap_or(""))
        .collect();
    !zones.is_empty() && zones.iter().all(|z| *z == zone)
}

// Missing fields or multiline rules are unconfirmed, never a successful check.
// `mdns` is the text of `firewall-cmd --info-service=mdns`; the service is accepted in the zone only
// when its definition is the narrow one.
fn restrictive_zone(text: &str, mdns: &str) -> bool {
    let field = |name: &str| text.lines().find_map(|line| {
        let (key, value) = line.trim().split_once(':')?;
        (key == name).then_some(value.trim())
    });
    field("target") == Some("%%REJECT%%")
        && field("services").is_some_and(|v| v.split_whitespace().all(|s| {
            s == "dhcpv6-client" || (s == "mdns" && mdns_service_is_narrow(mdns))
        }))
        && ["ports", "protocols", "source-ports", "forward-ports", "rich rules"]
            .iter().all(|key| field(key) == Some(""))
        && !text.lines().any(|l| l.trim_start().starts_with("rule "))
        && !text.lines().any(|l| l.trim_start().starts_with("port="))
}

// Service definitions can be overridden without changing the service name.
fn dhcp_service_is_narrow(text: &str) -> bool {
    let field = |name: &str| text.lines().find_map(|line| {
        let (key, value) = line.trim().split_once(':')?;
        (key == name).then_some(value.trim())
    });
    field("ports") == Some("546/udp")
        && field("destination") == Some("ipv6:fe80::/64")
        && ["protocols", "source-ports"].iter().all(|key| field(key) == Some(""))
        && ["helpers", "modules", "includes"].iter().all(|key| field(key).unwrap_or("").is_empty())
}

fn zone_lists_mdns(text: &str) -> bool {
    text.lines().find_map(|line| {
        let (key, value) = line.trim().split_once(':')?;
        (key == "services").then(|| value.split_whitespace().any(|s| s == "mdns"))
    }).unwrap_or(false)
}

// mDNS is multicast, to 224.0.0.251 and ff02::fb on UDP 5353 only. A service definition can be
// overridden without changing its name, so the definition itself is checked.
fn mdns_service_is_narrow(text: &str) -> bool {
    let field = |name: &str| text.lines().find_map(|line| {
        let (key, value) = line.trim().split_once(':')?;
        (key == name).then_some(value.trim())
    });
    let mut destination: Vec<&str> = field("destination").unwrap_or("").split_whitespace().collect();
    destination.sort_unstable();
    field("ports") == Some("5353/udp")
        && destination == ["ipv4:224.0.0.251", "ipv6:ff02::fb"]
        && ["protocols", "source-ports"].iter().all(|key| field(key) == Some(""))
        && ["helpers", "modules", "includes"].iter().all(|key| field(key).unwrap_or("").is_empty())
}

// An independent policy can let traffic in around the zone. Disabled policies
// do nothing. An active policy into this computer (egress HOST or ANY) is
// acceptable only if it opens no ports, services or protocols and its rules
// only accept ICMP message types: that is Fedora's allow-host-ipv6, which IPv6
// needs (neighbour discovery, router advertisements). Anything else, or
// anything we can't parse, is unconfirmed.
fn has_inbound_policy(text: &str) -> bool {
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        if !line.starts_with(char::is_whitespace) { blocks.push(vec![line]); }
        else if let Some(b) = blocks.last_mut() { b.push(line); }
        else { return true; }
    }
    blocks.iter().any(|b| !policy_is_harmless(b))
}

fn policy_is_harmless(block: &[&str]) -> bool {
    if block[0].contains("(disabled)") { return true; }
    let field = |name: &str| block[1..].iter().find_map(|l| {
        let (k, v) = l.trim().split_once(':')?;
        (k == name).then_some(v.trim())
    });
    let into_host = field("egress-zones").is_none_or(|v| v.split_whitespace().any(|z| z == "HOST" || z == "ANY"));
    let from_host = field("ingress-zones") == Some("HOST");
    if from_host || !into_host { return true; }
    let opens_nothing = ["services", "ports", "protocols", "source-ports", "forward-ports"]
        .iter().all(|k| field(k) == Some(""))
        && field("target").is_some_and(|t| t != "ACCEPT");
    // Judge rich rules by their keywords (whitespace-separated), never by
    // substrings: ICMP type names such as "mld-listener-report" contain "port".
    let only_icmp = block[1..].iter().filter(|l| l.trim_start().starts_with("rule ")).all(|l| {
        let words: Vec<&str> = l.split_whitespace().collect();
        words.last() == Some(&"accept")
            && words.iter().any(|w| *w == "icmp-type")
            && words.iter().all(|w| matches!(w.split('=').next(), Some("rule" | "family" | "icmp-type" | "name" | "accept")))
    });
    opens_nothing && only_icmp
}

#[cfg(test)]
mod tests {
    use super::*;
    const CLOSED: &str = "arkaos (active)\n  target: %%REJECT%%\n  services: dhcpv6-client\n  ports: \n  protocols: \n  source-ports: \n  forward-ports: \n  rich rules: \n";
    #[test]
    fn service_overrides_cannot_open_extra_ports() {
        let service = "dhcpv6-client\n  ports: 546/udp\n  protocols: \n  source-ports: \n  helpers: \n  destination: ipv6:fe80::/64\n  includes: \n";
        assert!(dhcp_service_is_narrow(service));
        assert!(!dhcp_service_is_narrow(&service.replace("546/udp", "546/udp 22/tcp")));
        assert!(!dhcp_service_is_narrow(&service.replace("includes: ", "includes: ssh")));
        assert!(!dhcp_service_is_narrow(""));
    }
    #[test]
    fn zone_name_does_not_prove_restrictive_rules() {
        assert!(restrictive_zone(CLOSED, ""));
        for (old, new) in [("%%REJECT%%", "ACCEPT"), ("services: dhcpv6-client", "services: dhcpv6-client ssh"), ("ports: ", "ports: 8080/tcp"), ("protocols: ", "protocols: tcp"), ("source-ports: ", "source-ports: 22/tcp")] {
            assert!(!restrictive_zone(&CLOSED.replace(old, new), ""));
        }
        assert!(!restrictive_zone(&format!("{CLOSED}    rule family=ipv4 accept\n"), ""));
        assert!(!restrictive_zone("arkaos\n", ""));
    }
    // `firewall-cmd --info-service=mdns` from firewalld 2.4.4 on Fedora 44, read from
    // /usr/lib/firewalld/services/mdns.xml (offline, 2026-11-29).
    const REAL_MDNS: &str = include_str!("testdata/fedora44-info-service-mdns.txt");

    #[test]
    fn mdns_listing_is_read_from_the_services_line_only() {
        assert!(!zone_lists_mdns(CLOSED));
        assert!(zone_lists_mdns(&CLOSED.replace("services: dhcpv6-client", "services: dhcpv6-client mdns")));
        assert!(!zone_lists_mdns(&CLOSED.replace("ports: \n", "ports: mdns\n")));
        assert!(!zone_lists_mdns(""));
    }
    #[test]
    fn mdns_is_accepted_in_the_zone_only_with_the_narrow_service() {
        let zone = CLOSED.replace("services: dhcpv6-client", "services: dhcpv6-client mdns");
        assert!(mdns_service_is_narrow(REAL_MDNS));
        assert!(restrictive_zone(&zone, REAL_MDNS));
        assert!(!restrictive_zone(&zone, ""), "an unreadable definition is unconfirmed");
        for (old, new) in [("5353/udp", "5353/udp 22/tcp"), ("ports: 5353/udp", "ports: 5353/tcp"),
                           ("ipv4:224.0.0.251", "ipv4:0.0.0.0/0"), (" ipv6:ff02::fb", ""),
                           ("includes: ", "includes: ssh"), ("helpers: ", "helpers: ftp"),
                           ("protocols: ", "protocols: tcp"), ("source-ports: ", "source-ports: 53/udp")] {
            assert!(!mdns_service_is_narrow(&REAL_MDNS.replace(old, new)), "{new}");
            assert!(!restrictive_zone(&zone, &REAL_MDNS.replace(old, new)), "{new}");
        }
        assert!(!restrictive_zone(&CLOSED.replace("services: dhcpv6-client", "services: ssh mdns"), REAL_MDNS));
    }
    // As printed by `firewall-cmd --list-all-policies` on Fedora 44 (VM, 2026-10-05).
    const FEDORA_POLICIES: &str = "allow-host-ipv6 (active)\n  priority: -15000\n  target: CONTINUE\n  ingress-zones: ANY\n  egress-zones: HOST\n  services: \n  ports: \n  protocols: \n  masquerade: no\n  forward-ports: \n  source-ports: \n  icmp-blocks: \n  rich rules: \n\trule family=\"ipv6\" icmp-type name=\"neighbour-advertisement\" accept\n\trule family=\"ipv6\" icmp-type name=\"neighbour-solicitation\" accept\n\trule family=\"ipv6\" icmp-type name=\"router-advertisement\" accept\n\trule family=\"ipv6\" icmp-type name=\"redirect\" accept\n\
gateway-world-to-HOST (disabled)\n  target: CONTINUE\n  ingress-zones: external public\n  egress-zones: HOST\n  services: ssh\n  ports: \n  protocols: \n  forward-ports: \n  source-ports: \n  rich rules: \n";

    // Captured verbatim from `firewall-cmd --list-all-policies` in an ArkaOS VM
    // (Fedora 44, 2026-10-11). Includes mld-listener-report, whose name contains
    // "port" and once made the check fail.
    const REAL_F44: &str = include_str!("testdata/fedora44-list-all-policies.txt");

    #[test]
    fn the_real_fedora_44_policy_listing_is_harmless() {
        assert!(REAL_F44.contains("mld-listener-report"));
        assert!(!has_inbound_policy(REAL_F44));
    }

    #[test]
    fn rich_rules_are_judged_by_keyword_not_substring() {
        let rule = |r: &str| REAL_F44.replacen("\trule family=\"ipv6\" icmp-type name=\"redirect\" accept", r, 1);
        for opened in [
            "\trule family=\"ipv4\" port port=\"22\" protocol=\"tcp\" accept",
            "\trule family=\"ipv4\" service name=\"ssh\" accept",
            "\trule family=\"ipv4\" source address=\"10.0.0.0/8\" accept",
            "\trule family=\"ipv6\" icmp-type name=\"echo-request\" source address=\"::/0\" accept",
            "\trule family=\"ipv4\" forward-port port=\"80\" protocol=\"tcp\" to-port=\"8080\" accept",
            "\trule family=\"ipv4\" accept",
        ] {
            assert!(has_inbound_policy(&rule(opened)), "{opened}");
        }
    }

    #[test]
    fn fedoras_ipv6_control_policy_and_disabled_policies_are_harmless() {
        assert!(!has_inbound_policy(FEDORA_POLICIES));
        assert!(!has_inbound_policy(""));
        assert!(!has_inbound_policy("outbound (active)\n  ingress-zones: HOST\n  egress-zones: ANY\n  services: ssh\n"));
    }

    #[test]
    fn an_active_policy_that_opens_anything_inbound_is_unconfirmed() {
        let opened = FEDORA_POLICIES.replace("allow-host-ipv6 (active)\n  priority: -15000\n  target: CONTINUE\n  ingress-zones: ANY\n  egress-zones: HOST\n  services: ",
                                               "allow-host-ipv6 (active)\n  priority: -15000\n  target: CONTINUE\n  ingress-zones: ANY\n  egress-zones: HOST\n  services: ssh");
        assert!(has_inbound_policy(&opened));
        for (old, new) in [("target: CONTINUE", "target: ACCEPT"), ("  ports: \n", "  ports: 22/tcp\n"),
                           ("name=\"redirect\" accept", "name=\"redirect\" accept\n\trule family=\"ipv4\" port port=\"22\" protocol=\"tcp\" accept"),
                           ("gateway-world-to-HOST (disabled)", "gateway-world-to-HOST (active)")] {
            assert!(has_inbound_policy(&FEDORA_POLICIES.replacen(old, new, 1)), "{new}");
        }
        assert!(has_inbound_policy("custom\n"), "unknown shape is unconfirmed");
        assert!(has_inbound_policy("  orphan: line\n"));
    }
    #[test]
    fn every_active_zone_must_be_the_arkaos_zone() {
        assert!(only_zone_active("arkaos (default)\n  interfaces: wlp2s0\n", "arkaos"));
        assert!(!only_zone_active("arkaos\n  interfaces: wlp2s0\nhome\n  interfaces: enp3s0\n", "arkaos"));
        assert!(!only_zone_active("FedoraWorkstation (default)\n  interfaces: wlp2s0\n", "arkaos"));
        assert!(!only_zone_active("", "arkaos"));
    }

    mod timing {
        use super::super::*;
        struct Fixture { dir: std::path::PathBuf, enforcer: FirewallEnforcer }

        impl Fixture {
            fn new(tag: &str) -> Self {
                let dir = std::env::temp_dir().join(format!("arkad-firewall-test-{}-{tag}", std::process::id()));
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).unwrap();
                let script = dir.join("firewall-cmd");
                std::fs::write(&script, format!(r#"#!/bin/sh
echo "$*" >> "{calls}"
case "$*" in
  "--get-active-zones") printf 'arkaos (default)\n  interfaces: eth0\n' ;;
  "--zone=arkaos --list-all") printf 'arkaos (active)\n  target: %%%%REJECT%%%%\n  services: dhcpv6-client\n  ports: \n  protocols: \n  source-ports: \n  forward-ports: \n  rich rules: \n' ;;
  "--info-service=dhcpv6-client") printf 'dhcpv6-client\n  ports: 546/udp\n  protocols: \n  source-ports: \n  helpers: \n  destination: ipv6:fe80::/64\n  includes: \n' ;;
  *) ;;
esac
"#, calls = dir.join("calls").display())).unwrap();
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
                let enforcer = FirewallEnforcer::with_command(script.to_str().unwrap());
                Fixture { dir, enforcer }
            }

            fn calls(&self) -> usize {
                std::fs::read_to_string(self.dir.join("calls")).map(|t| t.lines().count()).unwrap_or(0)
            }
        }

        impl Drop for Fixture {
            fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); }
        }

        // Real time with a short interval: paused time would also fast-forward the timeouts
        // around the firewall-cmd child processes. The ten-minute figure itself is tested below.
        #[tokio::test]
        async fn the_full_check_runs_when_signalled_and_when_the_interval_has_passed() {
            let mut f = Fixture::new("fallback");
            f.enforcer.full_every = Duration::from_millis(400);
            f.enforcer.watching_flag().store(true, Ordering::SeqCst);
            let state: SharedState = Default::default();
            f.enforcer.update_state(&state).await;
            let first = f.calls();
            assert!(first > 0 && state.read().await.firewall, "the fake zone must be confirmed");

            // Quiet observations: no firewall-cmd at all, and the last result stands.
            for _ in 0..5 { f.enforcer.update_state(&state).await; }
            assert_eq!(f.calls(), first, "no firewall-cmd call inside the interval");
            assert!(state.read().await.firewall);

            tokio::time::sleep(Duration::from_millis(450)).await;
            f.enforcer.update_state(&state).await;
            assert_eq!(f.calls(), first * 2, "a full check once the interval has passed");

            // A change reported by firewalld forces a check now, and the flag is spent.
            f.enforcer.changed_flag().store(true, Ordering::SeqCst);
            f.enforcer.update_state(&state).await;
            assert_eq!(f.calls(), first * 3);
            f.enforcer.update_state(&state).await;
            assert_eq!(f.calls(), first * 3);
        }

        #[tokio::test]
        async fn without_the_watcher_the_short_interval_applies() {
            let mut f = Fixture::new("unwatched");
            f.enforcer.full_every = Duration::from_secs(3600);
            f.enforcer.unwatched_every = Duration::from_millis(200);
            let state: SharedState = Default::default();
            f.enforcer.update_state(&state).await;
            let first = f.calls();
            f.enforcer.update_state(&state).await;
            assert_eq!(f.calls(), first, "inside the short interval nothing runs");
            tokio::time::sleep(Duration::from_millis(250)).await;
            f.enforcer.update_state(&state).await;
            assert_eq!(f.calls(), first * 2, "not watching: the short interval applies");
            // Watching again: back to the long one.
            f.enforcer.watching_flag().store(true, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(250)).await;
            f.enforcer.update_state(&state).await;
            assert_eq!(f.calls(), first * 2, "watching: the long interval applies");
        }

        #[test]
        fn the_shipped_intervals_are_ten_minutes_and_one_minute() {
            assert_eq!(UNWATCHED_CHECK_EVERY, Duration::from_secs(60));
            assert_eq!(FULL_CHECK_EVERY, Duration::from_secs(600));
        }

        #[tokio::test(start_paused = true)]
        async fn ten_minutes_pass_on_a_paused_clock() {
            let ten = FULL_CHECK_EVERY;
            let l = LastCheck { at: Instant::now(), confirmed: true, mdns_allowed: false };
            for _ in 0..9 {
                tokio::time::advance(Duration::from_secs(60)).await;
                assert!(!needs_full_check(Some(&l), Instant::now(), false, ten));
            }
            tokio::time::advance(Duration::from_secs(60)).await;
            assert!(needs_full_check(Some(&l), Instant::now(), false, ten));
        }

        #[test]
        fn the_decision_is_pure() {
            let now = Instant::now();
            let ten = Duration::from_secs(600);
            let l = LastCheck { at: now, confirmed: true, mdns_allowed: false };
            assert!(needs_full_check(None, now, false, ten));
            assert!(!needs_full_check(Some(&l), now, false, ten));
            assert!(needs_full_check(Some(&l), now, true, ten));
            assert!(needs_full_check(Some(&l), now + ten, false, ten));
            assert!(!needs_full_check(Some(&l), now + ten - Duration::from_secs(1), false, ten));
            assert!(needs_full_check(Some(&LastCheck { confirmed: false, ..l }), now, false, ten));
        }

        #[tokio::test]
        async fn a_failed_check_is_looked_at_again_at_once() {
            let state: SharedState = Default::default();
            // `false` fails every firewall-cmd call: not confirmed, so every observation checks again.
            let e = FirewallEnforcer::with_command("false");
            e.update_state(&state).await;
            assert!(!state.read().await.firewall);
            let last = e.last.lock().unwrap().clone();
            assert!(needs_full_check(last.as_ref(), Instant::now(), false, Duration::from_secs(600)));
        }
    }
}
