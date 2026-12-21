"""arka-switch-to-nizho: every refusal, the exact switch call and the tag filter, with fake commands."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parent.parent / "arka-switch-to-nizho"
GIB = 1024 ** 3


def status_json(repo="ghcr.io/thulasiramk-2310/arka:latest", staged=False, rollback=False):
    return json.dumps({"status": {"booted": {"image": {"image": {"image": repo}}}, "staged": {"x": 1} if staged else None, "rollbackQueued": rollback}})


class SwitchTest(unittest.TestCase):
    def run_helper(self, tag=None, repo="ghcr.io/thulasiramk-2310/arka:latest", staged=False, root_free=100 * GIB,
                   boot_free=500 * 1024 ** 2, policy=True, key=True, sb="disabled", signer="Fedora kernel signing key",
                   pin_fail=False, switch_fail=False, bootc_fail=False, skopeo="", firefox_mb=0, rollback=False, ostree_status=None):
        with tempfile.TemporaryDirectory(prefix="arka-switch-test-") as tmp:
            root = Path(tmp)
            bindir = root / "bin"
            bindir.mkdir()
            log = root / "log"
            home = root / "home"
            (home / ".local/share/arka-firefox").mkdir(parents=True)
            if firefox_mb:
                (home / ".local/share/arka-firefox/big").write_bytes(b"x" * firefox_mb * 1024 * 1024)
            scripts = {
                "bootc": '''
echo "bootc $*" >> "$LOG"
if [ "$1" = status ]; then [ "$BOOTC_FAIL" = 1 ] && exit 1; cat "$STATUS"; exit 0; fi
[ "$1" = switch ] && exit "$SWITCH_RC"
exit 0
''',
                "ostree": 'echo "ostree $*" >> "$LOG"; if [ "$2" = status ]; then printf "%s\\n" "$OSTREE_STATUS"; exit 0; fi; exit "$PIN_RC"',
                "df": '''
for last; do :; done
echo "df $last" >> "$LOG"
echo Avail
case "$last" in /boot) echo "$BOOT_FREE" ;; *) echo "$ROOT_FREE" ;; esac
''',
                "mokutil": 'echo "State: SecureBoot $SB"; exit 0',
                "lsmod": 'echo "Module Size Used"; echo "nvidia 1 0"; echo "xfs 1 1"',
                "modinfo": 'if [ "$3" = nvidia ]; then echo "$SIGNER"; else echo "Fedora kernel signing key"; fi',
                "skopeo": '[ -n "$SKOPEO" ] && echo "$SKOPEO" && exit 0; exit 1',
            }
            for name, body in scripts.items():
                p = bindir / name
                p.write_text("#!/bin/sh\n" + body + "\n")
                p.chmod(0o755)
            (root / "status.json").write_text(status_json(repo, staged, rollback))
            keyfile = root / "nizho.pub"
            if key:
                keyfile.write_text("key")
            pol = root / "policy.json"
            if policy:
                pol.write_text(json.dumps({"transports": {"docker": {"ghcr.io/nizho-os/nizho": [
                    {"type": "sigstoreSigned", "keyPath": str(keyfile), "signedIdentity": {"type": "matchRepository"}}]}}}))
            else:
                pol.write_text(json.dumps({"transports": {"docker": {}}}))
            env = {
                "PATH": "%s:/usr/bin:/bin" % bindir, "LOG": str(log), "STATUS": str(root / "status.json"),
                "ARKA_SWITCH_ALLOW_NONROOT": "1", "ARKA_SWITCH_POLICY": str(pol), "ARKA_SWITCH_HOMES": str(home),
                "ARKA_SWITCH_ROOTFS": "/sysroot", "ARKA_SWITCH_BOOTFS": "/boot",
                "ROOT_FREE": str(root_free), "BOOT_FREE": str(boot_free), "SB": sb, "SIGNER": signer,
                "PIN_RC": "1" if pin_fail else "0", "SWITCH_RC": "1" if switch_fail else "0",
                "BOOTC_FAIL": "1" if bootc_fail else "0", "SKOPEO": skopeo,
                "OSTREE_STATUS": ostree_status or "* fedora aaaa1111.0\n    origin: x",
            }
            if tag is not None:
                env["NIZHO_TAG"] = tag
            proc = subprocess.run([sys.executable, "-I", str(SCRIPT)], env=env, capture_output=True, text=True)
            calls = log.read_text().splitlines() if log.exists() else []
            return proc, calls

    def switched(self, calls):
        return [c for c in calls if c.startswith("bootc switch")]

    def test_success_exact_arguments_and_order(self):
        proc, calls = self.run_helper()
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(self.switched(calls), ["bootc switch ghcr.io/nizho-os/nizho:latest"])
        self.assertLess(calls.index("ostree admin pin 0"), calls.index(self.switched(calls)[0]))
        self.assertIn("Restart when you're ready.", proc.stdout)
        self.assertNotIn("reboot", " ".join(calls))

    def test_refuses_not_root(self):
        env = dict(os.environ)
        env.pop("ARKA_SWITCH_ALLOW_NONROOT", None)
        if os.geteuid() == 0:
            self.skipTest("running as root")
        proc = subprocess.run([sys.executable, "-I", str(SCRIPT)], env={"PATH": "/usr/bin:/bin"}, capture_output=True, text=True)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("administrator", proc.stderr)

    def test_refuses_other_repo(self):
        for repo in ("localhost/arkaos:dev", "ghcr.io/nizho-os/nizho:latest"):
            proc, calls = self.run_helper(repo=repo)
            self.assertEqual(proc.returncode, 2)
            self.assertEqual(self.switched(calls), [])
            self.assertNotIn("ostree admin pin 0", calls)

    def test_refuses_arkawm_and_digest_and_other_tags_but_not_latest_or_candidate(self):
        for repo in ("ghcr.io/thulasiramk-2310/arka:arkawm", "ghcr.io/thulasiramk-2310/arka@sha256:" + "a" * 64,
                     "ghcr.io/thulasiramk-2310/arka:v1", "ghcr.io/thulasiramk-2310/arka"):
            proc, calls = self.run_helper(repo=repo)
            self.assertEqual(proc.returncode, 2, repo)
            self.assertEqual(self.switched(calls), [], repo)
            self.assertNotIn("ostree admin pin 0", calls, repo)
        proc, _ = self.run_helper(repo="ghcr.io/thulasiramk-2310/arka:arkawm")
        self.assertIn("This computer runs ArkaWM", proc.stderr)
        for repo in ("ghcr.io/thulasiramk-2310/arka:latest", "ghcr.io/thulasiramk-2310/arka:candidate-abc1234"):
            proc, calls = self.run_helper(repo=repo)
            self.assertEqual(proc.returncode, 0, (repo, proc.stderr))
            self.assertEqual(len(self.switched(calls)), 1)

    def test_pins_the_running_system_not_index_0(self):
        status = "  fedora bbbb2222.0\n    origin: x\n* fedora aaaa1111.1 (pinned)\n    origin: y\n  fedora cccc3333.0"
        proc, calls = self.run_helper(ostree_status=status)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertIn("ostree admin pin 1", calls)
        self.assertNotIn("ostree admin pin 0", calls)

    def test_refuses_when_a_rollback_is_queued(self):
        proc, calls = self.run_helper(rollback=True)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("rollback", proc.stderr)
        self.assertEqual(self.switched(calls), [])
        self.assertFalse([c for c in calls if c.startswith("ostree admin pin")])

    def test_refuses_when_the_running_system_is_not_found(self):
        proc, calls = self.run_helper(ostree_status="nothing useful")
        self.assertEqual(proc.returncode, 2)
        self.assertEqual(self.switched(calls), [])

    def test_messages_do_not_name_the_updates_app(self):
        self.assertNotIn("Updates app", SCRIPT.read_text())
        proc = subprocess.run([sys.executable, "-I", str(SCRIPT)], env={"PATH": "/usr/bin:/bin"}, capture_output=True, text=True)
        if os.geteuid() != 0:
            self.assertIn("sudo arka-switch-to-nizho", proc.stderr)

    def test_refuses_when_staged_update(self):
        proc, calls = self.run_helper(staged=True)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("Restart first", proc.stderr)
        self.assertEqual(self.switched(calls), [])

    def test_refuses_bootc_status_failure(self):
        proc, calls = self.run_helper(bootc_fail=True)
        self.assertEqual(proc.returncode, 2)
        self.assertEqual(self.switched(calls), [])

    def test_refuses_missing_policy_entry_or_key(self):
        for kwargs in ({"policy": False}, {"key": False}):
            proc, calls = self.run_helper(**kwargs)
            self.assertEqual(proc.returncode, 2)
            self.assertIn("policy", proc.stderr)
            self.assertEqual(self.switched(calls), [])

    def test_refuses_low_root_space_with_plain_message(self):
        proc, calls = self.run_helper(root_free=1 * GIB)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("Not enough free space", proc.stderr)
        self.assertIn("Your files were not touched", proc.stderr)
        self.assertEqual(self.switched(calls), [])
        self.assertNotIn("ostree admin pin 0", calls)

    def test_firefox_profile_size_counts(self):
        # default need = 7 + 2 GiB; profile of 300 MB pushes it over a 9.1 GiB disk
        ok, _ = self.run_helper(root_free=int(9.1 * GIB))
        self.assertEqual(ok.returncode, 0, ok.stderr)
        proc, calls = self.run_helper(root_free=int(9.1 * GIB), firefox_mb=300)
        self.assertEqual(proc.returncode, 2)

    def test_skopeo_layer_sizes_used(self):
        manifest = json.dumps({"layers": [{"size": 1 * GIB}, {"size": 1 * GIB}]})
        proc, _ = self.run_helper(root_free=int(4.9 * GIB), skopeo=manifest)  # 2 GiB*1.5 + 2 = 5 GiB
        self.assertEqual(proc.returncode, 2)
        proc, _ = self.run_helper(root_free=int(5.1 * GIB), skopeo=manifest)
        self.assertEqual(proc.returncode, 0, proc.stderr)

    def test_the_measured_image_fits_the_disk_the_vm_test_had(self):
        # 21 Dec VM: layers 4.69 GiB, 10.1 GB free; the old factor asked for 13.8 GB and refused
        manifest = json.dumps({"layers": [{"size": int(4.69 * GIB)}]})
        proc, _ = self.run_helper(root_free=int(10.1 * 10 ** 9), skopeo=manifest)
        self.assertEqual(proc.returncode, 0, proc.stderr)

    def test_refuses_low_boot_space(self):
        proc, calls = self.run_helper(boot_free=100 * 1024 ** 2)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("boot partition", proc.stderr)
        self.assertEqual(self.switched(calls), [])

    def test_secure_boot_guard(self):
        proc, calls = self.run_helper(sb="enabled", signer="Some Vendor Key")
        self.assertEqual(proc.returncode, 2)
        self.assertIn("nvidia", proc.stderr)
        self.assertEqual(self.switched(calls), [])
        proc, _ = self.run_helper(sb="enabled", signer="Fedora kernel signing key")
        self.assertEqual(proc.returncode, 0, proc.stderr)
        proc, _ = self.run_helper(sb="disabled", signer="Some Vendor Key")
        self.assertEqual(proc.returncode, 0, proc.stderr)

    def test_pin_failure_stops_before_switch(self):
        proc, calls = self.run_helper(pin_fail=True)
        self.assertEqual(proc.returncode, 2)
        self.assertEqual(self.switched(calls), [])

    def test_switch_failure_reported(self):
        proc, _ = self.run_helper(switch_fail=True)
        self.assertNotEqual(proc.returncode, 0)
        self.assertNotIn("Restart when", proc.stdout)
        self.assertIn("ArkaOS keeps running", proc.stderr)

    def test_tag_filter(self):
        for tag in ("latest", "candidate", "candidate-0123abc", "candidate-" + "a" * 40):
            proc, calls = self.run_helper(tag=tag)
            self.assertEqual(proc.returncode, 0, (tag, proc.stderr))
            self.assertEqual(self.switched(calls), ["bootc switch ghcr.io/nizho-os/nizho:" + tag])
        for tag in ("", "v1", "candidate-xyz", "candidate-abc", "latest;rm", "../latest", "latest@sha256:1", "candidate-0123abc "):
            proc, calls = self.run_helper(tag=tag)
            self.assertEqual(proc.returncode, 2, tag)
            self.assertEqual(calls, [], tag)


if __name__ == "__main__":
    unittest.main()
