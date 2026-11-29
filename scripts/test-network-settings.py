"""arka-network-settings call order, failure paths and policy, using fake commands; never touches the host."""
import os
from pathlib import Path
import configparser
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
    # "bus" answers like NetworkManager would after a reload: from the conf.d file, unless TEST_BUS_FIXED forces an answer.
    bus = ('f="$ARKA_NM_CONF_DIR/90-arkaos-connectivity-check.conf"\n'
           'if [ -n "$TEST_BUS_FIXED" ]; then echo "$TEST_BUS_FIXED"\n'
           'elif grep -qx "enabled=false" "$f" 2>/dev/null; then echo "b false"; else echo "b true"; fi')
    for name, extra in (("sys", ""), ("fw", 'case "$*" in *--list-all*) cat "$TEST_LISTING";; esac'), ("nm", ""), ("bus", bus)):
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


NM_RELOAD = "nm general reload conf"
BUS_READ = ("bus --system get-property org.freedesktop.NetworkManager /org/freedesktop/NetworkManager "
            "org.freedesktop.NetworkManager ConnectivityCheckEnabled")
CONF_NAME = "90-arkaos-connectivity-check.conf"
CONF_TEXT = "[connectivity]\nenabled=false\n"


class ConnectivityCheckTest(unittest.TestCase):
    def run_check(self, args, fail_on=None, missing=None, bus_fixed="", before=None, times=1):
        """Runs the helper `times` times; returns (result, calls, conf text or None, conf mode or None)."""
        with tempfile.TemporaryDirectory(prefix="arka-conn-test-") as tmp:
            root = Path(tmp)
            log = make_fakes(root, CLOSED)
            confdir = root / "conf.d"
            confdir.mkdir()
            conf = confdir / CONF_NAME
            if before is not None:
                conf.write_text(before)
            env = {k: v for k, v in os.environ.items() if not k.startswith(("TEST_", "ARKA_"))}
            env.update(
                TEST_LOG=str(log), TEST_FAIL=fail_on or "", TEST_LISTING=str(root / "listing"), TEST_BUS_FIXED=bus_fixed,
                ARKA_SYSTEMCTL=str(root / "sys"), ARKA_FIREWALL_CMD=str(root / "fw"),
                ARKA_NMCLI=str(root / ("nothing" if missing == "nm" else "nm")),
                ARKA_BUSCTL=str(root / ("nothing" if missing == "bus" else "bus")),
                ARKA_NM_CONF_DIR=str(confdir), ARKA_READBACK_SECONDS="1", ARKA_MDNS_MARKER=str(root / "marker"),
            )
            for _ in range(times):
                r = subprocess.run(["bash", str(SCRIPT), *args], env=env, capture_output=True, text=True, timeout=20)
            calls = [l.replace(str(root) + "/", "") for l in log.read_text().splitlines()]
            leftovers = [p.name for p in confdir.iterdir() if p.name != CONF_NAME]
            self.assertEqual(leftovers, [], "no temporary files left in the conf.d directory")
            return r, calls, (conf.read_text() if conf.exists() else None), (conf.stat().st_mode & 0o777 if conf.exists() else None)

    def test_off_writes_the_file_then_reloads_then_reads_back(self):
        r, calls, text, mode = self.run_check(["connectivity-check", "off"])
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(calls, [NM_RELOAD, BUS_READ])
        self.assertEqual(text, CONF_TEXT)
        self.assertEqual(mode, 0o644)

    def test_on_removes_the_file_then_reloads_then_reads_back(self):
        r, calls, text, _ = self.run_check(["connectivity-check", "on"], before=CONF_TEXT)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(calls, [NM_RELOAD, BUS_READ])
        self.assertIsNone(text)

    def test_the_same_verb_twice_is_fine(self):
        for verb, before in (("off", None), ("on", None), ("on", CONF_TEXT)):
            with self.subTest(verb=verb):
                r, calls, text, _ = self.run_check(["connectivity-check", verb], before=before, times=2)
                self.assertEqual(r.returncode, 0, r.stderr)
                self.assertEqual(calls, [NM_RELOAD, BUS_READ] * 2)
                self.assertEqual(text, CONF_TEXT if verb == "off" else None)

    def test_one_reload_and_never_a_restart(self):
        for verb in ("on", "off"):
            _, calls, _, _ = self.run_check(["connectivity-check", verb])
            self.assertEqual([c for c in calls if c.startswith("nm")], [NM_RELOAD])
            self.assertFalse([c for c in calls if c.startswith("sys")])

    def test_a_reading_that_disagrees_restores_the_file_and_exits_1(self):
        # NetworkManager keeps saying "enabled" (for example a value set over D-Bus earlier overrides conf.d).
        r, calls, text, _ = self.run_check(["connectivity-check", "off"], bus_fixed="b true")
        self.assertEqual(r.returncode, 1)
        self.assertIsNone(text, "the file that was not there before is gone again")
        self.assertEqual(calls[0], NM_RELOAD)
        self.assertEqual(calls[-1], NM_RELOAD, "reloaded again after restoring")
        # Turning it on while NetworkManager still says "disabled": the old file comes back byte for byte.
        old = "[connectivity]\nenabled=false\n# mine\n"
        r, calls, text, _ = self.run_check(["connectivity-check", "on"], bus_fixed="b false", before=old)
        self.assertEqual(r.returncode, 1)
        self.assertEqual(text, old)
        self.assertEqual(calls[-1], NM_RELOAD)

    def test_an_unreadable_answer_counts_as_a_mismatch(self):
        for bus_fixed in ("garbage", "b  false", "u 0"):
            with self.subTest(bus_fixed=bus_fixed):
                r, _, text, _ = self.run_check(["connectivity-check", "off"], bus_fixed=bus_fixed)
                self.assertEqual(r.returncode, 1)
                self.assertIsNone(text)

    def test_each_failing_command_exits_1_and_leaves_no_file_behind(self):
        for verb in ("off", "on"):
            for failing in (NM_RELOAD, BUS_READ):
                with self.subTest(verb=verb, failing=failing):
                    r, _, text, _ = self.run_check(["connectivity-check", verb], fail_on=failing, before=None if verb == "off" else CONF_TEXT)
                    self.assertEqual(r.returncode, 1)
                    self.assertEqual(text, None if verb == "off" else CONF_TEXT)

    def test_a_missing_command_exits_1(self):
        for verb in ("off", "on"):
            for missing in ("nm", "bus"):
                with self.subTest(verb=verb, missing=missing):
                    r, _, text, _ = self.run_check(["connectivity-check", verb], missing=missing, before=None if verb == "off" else CONF_TEXT)
                    self.assertEqual(r.returncode, 1)
                    self.assertEqual(text, None if verb == "off" else CONF_TEXT)

    def test_bad_verbs_exit_2_and_change_nothing(self):
        for args in (["connectivity-check", "maybe"], ["connectivity-check"], ["connectivity-check", "on", "x"],
                     ["connectivity-check", ""], ["connectivity", "on"]):
            with self.subTest(args=args):
                r, calls, text, _ = self.run_check(args)
                self.assertEqual(r.returncode, 2)
                self.assertEqual(calls, [])
                self.assertIsNone(text)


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
            for name, fake in (("systemctl", "sys"), ("firewall-cmd", "fw"), ("nmcli", "nm"), ("busctl", "bus")):
                shutil.copy(root / fake, bindir / name)
            # Every command the helper runs that could change a file is a logged fake here (never run), so a
            # root run, including under `sudo -n` in CI, cannot touch the host's /run or /etc. What stays real is
            # `dirname` (pure string work) and shell builtins. The helper must call these by bare name.
            for name in ("mkdir", "touch", "rm", "chmod", "mv", "sleep", "cat"):
                f = bindir / name
                f.write_text(f'#!/bin/sh\necho "{name} $*" >> "$TEST_LOG"\n')
                f.chmod(0o755)
            fake_tmp = root / "fake-mktemp-file"
            f = bindir / "mktemp"
            f.write_text('#!/bin/sh\necho "mktemp $*" >> "$TEST_LOG"\necho "$TEST_FAKE_TMP"\n')
            f.chmod(0o755)
            decoy = root / "decoy"
            decoy.write_text('#!/bin/sh\necho "OVERRIDE $*" >> "$TEST_LOG"\n')
            decoy.chmod(0o755)
            marker = root / "decoy-marker"
            decoy_conf_dir = root / "decoy-conf.d"
            decoy_conf_dir.mkdir()
            decoy_conf = decoy_conf_dir / CONF_NAME
            decoy_conf.write_text(CONF_TEXT)
            env = {k: v for k, v in os.environ.items() if not k.startswith(("TEST_", "ARKA_"))}
            env.update(PATH=f"{bindir}:/usr/bin:/bin", TEST_LOG=str(log), TEST_FAIL="", TEST_BUS_FIXED="b true", TEST_FAKE_TMP=str(fake_tmp), TEST_LISTING=str(root / "listing"),
                       ARKA_SYSTEMCTL=str(decoy), ARKA_FIREWALL_CMD=str(decoy), ARKA_MDNS_MARKER=str(marker),
                       ARKA_NMCLI=str(decoy), ARKA_BUSCTL=str(decoy), ARKA_NM_CONF_DIR=str(decoy_conf_dir))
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
            # The connectivity-check verb as root: nmcli and busctl come from PATH, and the real conf.d
            # directory is the one named, never the decoy directory.
            real_conf = "/etc/NetworkManager/conf.d/90-arkaos-connectivity-check.conf"
            before = len(log.read_text().splitlines())
            r = self.become_root([str(SCRIPT), "connectivity-check", "on"], env)[0]
            self.assertEqual(r.returncode, 0, r.stderr)
            new = log.read_text().splitlines()[before:]
            self.assertNotIn("OVERRIDE", "\n".join(new))
            self.assertIn(NM_RELOAD, new)
            self.assertIn(f"rm -f {real_conf}", new)
            self.assertTrue(decoy_conf.exists(), "ARKA_NM_CONF_DIR must be ignored as root")
            # ...and off: the file is written through a temporary file in the real directory, via fakes.
            before = len(log.read_text().splitlines())
            env_off = dict(env, TEST_BUS_FIXED="b false")
            r = self.become_root([str(SCRIPT), "connectivity-check", "off"], env_off)[0]
            self.assertEqual(r.returncode, 0, r.stderr)
            new = log.read_text().splitlines()[before:]
            self.assertNotIn("OVERRIDE", "\n".join(new))
            self.assertIn("mktemp /etc/NetworkManager/conf.d/.arkaos-connectivity.XXXXXX", new)
            self.assertIn(f"chmod 0644 {fake_tmp}", new)
            self.assertIn(f"mv {fake_tmp} {real_conf}", new)
            self.assertEqual(fake_tmp.read_text(), CONF_TEXT)
            self.assertEqual(decoy_conf.read_text(), CONF_TEXT, "the decoy directory is untouched")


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


class DhcpHostnameConfTest(unittest.TestCase):
    def test_the_computer_name_is_not_sent_to_dhcp_servers(self):
        path = ROOT / "networkmanager/30-arkaos-no-dhcp-hostname.conf"
        conf = configparser.ConfigParser(interpolation=None)
        conf.optionxform = str
        conf.read_string(path.read_text())
        # NetworkManager reads a [connection] section as the default for connections whose own value is
        # "default"; 0 is false (NMTernary), and a connection that sets the value itself keeps its own.
        self.assertEqual(conf.sections(), ["connection"])
        self.assertEqual(dict(conf["connection"]), {"ipv4.dhcp-send-hostname": "0", "ipv6.dhcp-send-hostname": "0"})
        copy = re.search(r"^COPY networkmanager/30-arkaos-no-dhcp-hostname\.conf (\S+)$", (ROOT / "Containerfile").read_text(), re.M)
        self.assertEqual(copy.group(1), "/usr/lib/NetworkManager/conf.d/30-arkaos-no-dhcp-hostname.conf")
        self.assertTrue(path.read_text().startswith("# ArkaOS:"), "says why, first")


if __name__ == "__main__":
    unittest.main()
