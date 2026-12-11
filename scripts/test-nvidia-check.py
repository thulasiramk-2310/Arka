"""greenboot's NVIDIA driver check, run against a fake sysfs, a fake mokutil and a fake sleep.
Nothing here touches the host's hardware; time is counted in recorded sleeps."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "greenboot" / "45-arka-nvidia.sh"

SLEEP = '#!/bin/bash\necho "$1" >> "$TEST_DIR/sleeps"\n'
MOKUTIL = r"""#!/bin/bash
case "$1" in
    --sb-state) echo "SecureBoot ${TEST_SB:-enabled}" ;;
    --test-key) [ "${TEST_KEY:-no}" = yes ] ;;
esac
"""


def run_check(devices, sb="enabled", key="no", mokutil=True):
    """devices: list of (vendor, class, driver or None)."""
    with tempfile.TemporaryDirectory(prefix="arka-nv-test-") as tmp:
        d = Path(tmp)
        bin_ = d / "bin"
        bin_.mkdir()
        for name, body in (("sleep", SLEEP),) + ((("mokutil", MOKUTIL),) if mokutil else ()):
            (bin_ / name).write_text(body)
            (bin_ / name).chmod(0o755)
        (d / "sleeps").touch()
        pci = d / "sys" / "bus" / "pci" / "devices"
        pci.mkdir(parents=True)
        for i, (vendor, cls, driver) in enumerate(devices):
            dev = pci / f"0000:0{i}:00.0"
            dev.mkdir()
            (dev / "vendor").write_text(vendor + "\n")
            (dev / "class").write_text(cls + "\n")
            if driver:
                (d / "drivers" / driver).mkdir(parents=True, exist_ok=True)
                (dev / "driver").symlink_to(d / "drivers" / driver)
        result = d / "state" / "nvidia-check.txt"
        # a PATH with only the fakes plus the basic tools, so the host's mokutil is never used
        tools = d / "tools"
        tools.mkdir()
        for t in ("bash", "cat", "basename", "dirname", "mkdir", "readlink", "printf"):
            (tools / t).symlink_to(next(p for p in (Path("/usr/bin") / t, Path("/bin") / t) if p.exists()))
        env = {"PATH": f"{bin_}:{tools}", "TEST_DIR": str(d), "TEST_SB": sb, "TEST_KEY": key,
               "ARKA_NVIDIA_SYSFS": str(d / "sys"), "ARKA_NVIDIA_RESULT": str(result),
               "ARKA_NVIDIA_CERT": str(d / "cert.der")}
        r = subprocess.run([str(tools / "bash"), str(SCRIPT)], env=env, capture_output=True, text=True, timeout=20)
        slept = sum(int(x) for x in (d / "sleeps").read_text().split())
        written = result.read_text() if result.exists() else None
        return r, slept, written


NV = ("0x10de", "0x030000")      # NVIDIA, VGA controller
NV3D = ("0x10de", "0x030200")    # NVIDIA, 3D controller (hybrid laptops)
AMD = ("0x1002", "0x030000")
NV_AUDIO = ("0x10de", "0x040300")


class NvidiaCheckTest(unittest.TestCase):
    def test_no_nvidia_passes_without_waiting(self):
        r, slept, written = run_check([AMD + ("amdgpu",), NV_AUDIO + ("snd_hda_intel",)])
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(slept, 0)
        self.assertIn("no NVIDIA graphics card", written)

    def test_bound_to_nvidia_passes(self):
        r, slept, written = run_check([AMD + ("amdgpu",), NV3D + ("nvidia",)])
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(slept, 0)
        self.assertTrue(written.startswith("ok"))

    def test_unbound_secure_boot_on_key_not_enrolled_says_so(self):
        r, slept, written = run_check([NV + (None,)], sb="enabled", key="no")
        self.assertEqual(r.returncode, 1)
        self.assertIn("Secure Boot is on and the ArkaOS key is not enrolled", written)
        self.assertIn("arka gpu enable", written)

    def test_unbound_secure_boot_on_key_enrolled_blames_something_else(self):
        r, _, written = run_check([NV + (None,)], sb="enabled", key="yes")
        self.assertEqual(r.returncode, 1)
        self.assertIn("key is enrolled, so the key is probably not the cause", written)

    def test_unbound_secure_boot_off_fails_and_clears_the_key(self):
        r, _, written = run_check([NV + (None,)], sb="disabled", key="no")
        self.assertEqual(r.returncode, 1)
        self.assertIn("Secure Boot is off, so the key is not the cause", written)
        self.assertNotIn("not enrolled", written)

    def test_unknown_secure_boot_state_is_said(self):
        r, _, written = run_check([NV + (None,)], mokutil=False)
        self.assertEqual(r.returncode, 1)
        self.assertIn("Could not tell whether Secure Boot is on", written)

    def test_nouveau_fails_at_once(self):
        r, slept, written = run_check([NV + ("nouveau",)])
        self.assertEqual(r.returncode, 1)
        self.assertEqual(slept, 0)
        self.assertIn("open nouveau driver", written)

    def test_unbound_waits_the_whole_budget_not_more_not_less(self):
        r, slept, _ = run_check([NV + (None,)])
        self.assertEqual(r.returncode, 1)
        self.assertEqual(slept, 120)
        self.assertEqual(r.stdout.count("FAIL"), 1)

    def test_every_nvidia_card_must_be_bound(self):
        r, _, written = run_check([NV + ("nvidia",), NV3D + (None,)], sb="disabled")
        self.assertEqual(r.returncode, 1)
        self.assertIn("did not take over", written)

    def test_result_dir_is_created(self):
        # run_check points the result at a directory that does not exist yet
        _, _, written = run_check([AMD + ("amdgpu",)])
        self.assertIsNotNone(written)


if __name__ == "__main__":
    unittest.main()
