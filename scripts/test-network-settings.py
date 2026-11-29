"""arka-network-settings call order, failure paths and policy, using fake commands; never touches the host."""
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "arka-network-settings"
# Captured from `firewall-cmd --permanent --zone=arkaos --list-all` on the closed zone, in an ArkaOS VM
# running Fedora 44 (2026-11-29).
CLOSED = (ROOT / "scripts/testdata/firewalld-zone-closed-listall.txt").read_text()

DISABLE = "sys disable --now avahi-daemon.socket avahi-daemon.service"
P_REMOVE = "fw --permanent --zone=arkaos --remove-service=mdns"
R_REMOVE = "fw --zone=arkaos --remove-service=mdns"
LISTING = "fw --permanent --zone=arkaos --list-all"
DEFAULTS = "fw --permanent --load-zone-defaults=arkaos"
P_ADD = "fw --permanent --zone=arkaos --add-service=mdns"
R_ADD = "fw --zone=arkaos --add-service=mdns"
ENABLE = "sys enable --now avahi-daemon.socket avahi-daemon.service"

FAKE = '#!/bin/sh\necho "%s $*" >> "$TEST_LOG"\n' \
       '[ -z "$TEST_FAIL" ] || case "%s $*" in *"$TEST_FAIL"*) exit "${TEST_FAIL_CODE:-1}";; esac\n%s\nexit 0\n'


def make_fakes(root, listing):
    log = root / "calls"
    log.touch()
    (root / "listing").write_text(listing)
    for name, extra in (("sys", ""), ("fw", 'case "$*" in *--list-all*) cat "$TEST_LISTING";; esac')):
        p = root / name
        p.write_text(FAKE % (name, name, extra))
        p.chmod(0o755)
    return log


class NetworkSettingsTest(unittest.TestCase):
    def run_helper(self, args, fail_on=None, fail_code=1, listing=CLOSED, missing=None):
        with tempfile.TemporaryDirectory(prefix="arka-net-test-") as tmp:
            root = Path(tmp)
            log = make_fakes(root, listing)
            old = root / "zone.old"
            old.touch()
            marker = root / "run" / "mdns-changed"
            env = {k: v for k, v in os.environ.items() if not k.startswith(("TEST_", "ARKA_"))}
            env.update(
                TEST_LOG=str(log), TEST_FAIL=fail_on or "", TEST_FAIL_CODE=str(fail_code),
                TEST_LISTING=str(root / "listing"),
                ARKA_SYSTEMCTL=str(root / ("nothing" if missing == "sys" else "sys")),
                ARKA_FIREWALL_CMD=str(root / ("nothing" if missing == "fw" else "fw")),
                ARKA_ZONE_OLD=str(old), ARKA_MDNS_MARKER=str(marker),
            )
            r = subprocess.run(["bash", str(SCRIPT), *args], env=env, capture_output=True, text=True, timeout=10)
            self.marker_touched = marker.exists()
            return r, [l.replace(str(root) + "/", "") for l in log.read_text().splitlines()], old.exists()

    def test_off_with_a_closed_zone_goes_back_to_the_shipped_zone(self):
        r, calls, old_left = self.run_helper(["mdns", "off"])
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(calls, [DISABLE, P_REMOVE, R_REMOVE, LISTING, DEFAULTS])
        self.assertFalse(old_left)

    def test_off_keeps_the_zone_when_anything_else_was_changed(self):
        for old, new in (("  ports: \n", "  ports: 8080/tcp\n"), ("services: dhcpv6-client", "services: dhcpv6-client ssh"),
                         ("target: %%REJECT%%", "target: ACCEPT"), ("  sources: \n", "  sources: 10.0.0.0/8\n"),
                         ("  rich rules: \n", "  rich rules: \n\trule family=ipv4 accept\n")):
            with self.subTest(change=new):
                self.assertIn(old, CLOSED)
                r, calls, old_left = self.run_helper(["mdns", "off"], listing=CLOSED.replace(old, new))
                self.assertEqual(r.returncode, 0, r.stderr)
                self.assertEqual(calls, [DISABLE, P_REMOVE, R_REMOVE, LISTING])
                self.assertTrue(old_left)

    def test_on_order(self):
        r, calls, _ = self.run_helper(["mdns", "on"])
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(calls, [P_ADD, R_ADD, ENABLE])

    def test_any_failing_command_fails_the_helper_with_exit_1(self):
        off = [DISABLE, P_REMOVE, R_REMOVE, LISTING, DEFAULTS]
        for verb, expected in (("off", off), ("on", [P_ADD, R_ADD, ENABLE])):
            for i, call in enumerate(expected):
                for code in (1, 126, 127):
                    with self.subTest(verb=verb, failing=call, code=code):
                        r, calls, _ = self.run_helper(["mdns", verb], fail_on=call, fail_code=code)
                        self.assertEqual(r.returncode, 1)
                        self.assertEqual(calls[: i + 1], expected[: i + 1])

    def test_a_missing_command_is_exit_1_never_126_or_127(self):
        for verb, missing in (("on", "fw"), ("on", "sys"), ("off", "fw"), ("off", "sys")):
            with self.subTest(verb=verb, missing=missing):
                r, _, _ = self.run_helper(["mdns", verb], missing=missing)
                self.assertEqual(r.returncode, 1)

    def test_failed_start_closes_the_firewall_again(self):
        r, calls, _ = self.run_helper(["mdns", "on"], fail_on=ENABLE)
        self.assertEqual(r.returncode, 1)
        self.assertEqual(calls, [P_ADD, R_ADD, ENABLE, P_REMOVE, R_REMOVE])

    def test_marker_is_touched_after_a_change_and_a_rollback(self):
        for args, kwargs in ((["mdns", "on"], {}), (["mdns", "off"], {}), (["mdns", "on"], {"fail_on": ENABLE})):
            with self.subTest(args=args, kwargs=kwargs):
                self.run_helper(args, **kwargs)
                self.assertTrue(self.marker_touched)

    def test_marker_is_not_touched_when_nothing_changed(self):
        for args, kwargs in (([ "mdns", "toggle"], {}), (["mdns", "on"], {"fail_on": P_ADD}), (["mdns", "off"], {"fail_on": DISABLE})):
            with self.subTest(args=args, kwargs=kwargs):
                self.run_helper(args, **kwargs)
                self.assertFalse(self.marker_touched)

    def test_bad_verbs_exit_2_and_run_nothing(self):
        for args in ([], ["mdns"], ["mdns", "toggle"], ["ssh", "on"], ["mdns", "on", "extra"], ["mdns", ""]):
            with self.subTest(args=args):
                r, calls, _ = self.run_helper(args)
                self.assertEqual(r.returncode, 2)
                self.assertEqual(calls, [])


class RootIgnoresOverridesTest(unittest.TestCase):
    def become_root(self, script_args, env):
        """Runs the helper as root; returns (result, how) or None when no way worked."""
        tried = []
        if shutil.which("unshare"):
            r = subprocess.run(["unshare", "-r", "true"], capture_output=True)
            if r.returncode == 0:
                return subprocess.run(["unshare", "-r", "bash", *script_args], env=env, capture_output=True, text=True, timeout=10), tried
            tried.append("unshare -r (failed: %s)" % r.stderr.decode().strip()[:80])
        else:
            tried.append("unshare (not installed)")
        if shutil.which("sudo") and subprocess.run(["sudo", "-n", "true"], capture_output=True).returncode == 0:
            keep = [f"{k}={env[k]}" for k in env if k == "PATH" or k.startswith(("TEST_", "ARKA_"))]
            return subprocess.run(["sudo", "-n", "env", *keep, "bash", *script_args], env=env, capture_output=True, text=True, timeout=10), tried
        tried.append("sudo -n (no passwordless sudo)")
        return None, tried

    def test_overrides_are_ignored_when_root(self):
        with tempfile.TemporaryDirectory(prefix="arka-net-root-") as tmp:
            root = Path(tmp)
            bindir = root / "bin"
            bindir.mkdir()
            log = make_fakes(root, CLOSED)
            for name, fake in (("systemctl", "sys"), ("firewall-cmd", "fw")):
                shutil.copy(root / fake, bindir / name)
            # Fake mkdir and touch (logged, not run), so a root run never writes to the host's /run.
            for name in ("mkdir", "touch"):
                f = bindir / name
                f.write_text(f'#!/bin/sh\necho "{name} $*" >> "$TEST_LOG"\n')
                f.chmod(0o755)
            decoy = root / "decoy"
            decoy.write_text('#!/bin/sh\necho "OVERRIDE $*" >> "$TEST_LOG"\n')
            decoy.chmod(0o755)
            marker = root / "decoy-marker"
            env = {k: v for k, v in os.environ.items() if not k.startswith(("TEST_", "ARKA_"))}
            env.update(PATH=f"{bindir}:/usr/bin:/bin", TEST_LOG=str(log), TEST_FAIL="", TEST_LISTING=str(root / "listing"),
                       ARKA_SYSTEMCTL=str(decoy), ARKA_FIREWALL_CMD=str(decoy), ARKA_MDNS_MARKER=str(marker))
            r, tried = self.become_root([str(SCRIPT), "mdns", "on"], env)
            if r is None:
                msg = "cannot run the helper as root; tried: " + "; ".join(tried)
                if os.environ.get("CI"):
                    self.fail(msg)
                self.skipTest(msg)
            self.assertEqual(r.returncode, 0, r.stderr)
            calls = log.read_text()
            self.assertNotIn("OVERRIDE", calls)
            self.assertFalse(marker.exists(), "the marker override must be ignored as root")
            self.assertIn("mkdir -p /run/arkaos", calls)
            self.assertIn("touch /run/arkaos/mdns-changed", calls)
            self.assertIn("sys enable --now", calls)
            self.assertIn("fw --permanent --zone=arkaos --add-service=mdns", calls)


class PolicyTest(unittest.TestCase):
    def test_policy_needs_an_administrator_password_every_time(self):
        action = ET.parse(ROOT / "org.arkaos.network-settings.policy").getroot().find("action")
        self.assertEqual(action.get("id"), "org.arkaos.network-settings")
        d = action.find("defaults")
        self.assertEqual(
            [(c.tag, c.text) for c in d],
            [("allow_any", "no"), ("allow_inactive", "no"), ("allow_active", "auth_admin")])
        exec_path = [a.text for a in action.findall("annotate") if a.get("key") == "org.freedesktop.policykit.exec.path"]
        copy = re.search(r"^COPY arka-network-settings (\S+)$", (ROOT / "Containerfile").read_text(), re.M)
        self.assertEqual(exec_path, [copy.group(1)])
        self.assertEqual(action.find("description").text, "Change how this computer behaves on the network")
        self.assertEqual(action.find("message").text, "Changing this network setting needs an administrator password.")


if __name__ == "__main__":
    unittest.main()
