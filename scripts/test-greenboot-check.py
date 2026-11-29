"""greenboot's ArkaOS service check, run against a fake systemctl and a fake sleep.
Nothing here touches the host's services; time is counted in recorded sleeps."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "greenboot" / "40-arkaos-services.sh"
UNITS = ("sddm.service", "arkad.service", "firewalld.service")

SYSTEMCTL = r"""#!/bin/bash
# state files: $T/state-<unit> holds one is-active answer per line, the last repeats.
case "$1" in
    get-default) echo "${TEST_DEFAULT:-graphical.target}" ;;
    show)
        unit=${@: -1}
        if [ -e "$TEST_DIR/missing-$unit" ]; then echo not-found; else echo loaded; fi ;;
    is-active)
        f="$TEST_DIR/state-$2"; n="$TEST_DIR/count-$2"
        i=$(cat "$n" 2>/dev/null || echo 0)
        echo $((i + 1)) > "$n"
        total=$(wc -l < "$f")
        [ "$((i + 1))" -gt "$total" ] && i=$((total - 1))
        sed -n "$((i + 1))p" "$f" ;;
esac
"""
SLEEP = '#!/bin/bash\necho "$1" >> "$TEST_DIR/sleeps"\n'


def run_check(states, missing=(), default="graphical.target"):
    with tempfile.TemporaryDirectory(prefix="arka-gb-test-") as tmp:
        d = Path(tmp)
        for name, body in (("systemctl", SYSTEMCTL), ("sleep", SLEEP)):
            (d / name).write_text(body)
            (d / name).chmod(0o755)
        (d / "sleeps").touch()
        for unit in UNITS:
            (d / f"state-{unit}").write_text("\n".join(states.get(unit, ["active"])) + "\n")
        for unit in missing:
            (d / f"missing-{unit}").touch()
        env = dict(os.environ, PATH=f"{d}:/usr/bin:/bin", TEST_DIR=str(d), TEST_DEFAULT=default)
        r = subprocess.run(["bash", str(SCRIPT)], env=env, capture_output=True, text=True, timeout=20)
        slept = sum(int(x) for x in (d / "sleeps").read_text().split())
        return r, slept


class GreenbootCheckTest(unittest.TestCase):
    def test_all_active_passes_without_waiting(self):
        r, slept = run_check({})
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(slept, 0)
        for unit in UNITS:
            self.assertIn(f"{unit} ok", r.stdout)

    def test_activating_then_active_passes(self):
        r, slept = run_check({"arkad.service": ["activating", "activating", "active"]})
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(slept, 4)

    def test_reloading_and_inactive_wait(self):
        r, _ = run_check({"sddm.service": ["inactive", "reloading", "active"]})
        self.assertEqual(r.returncode, 0, r.stdout)

    def test_failed_fails_at_once(self):
        r, slept = run_check({"firewalld.service": ["failed"]})
        self.assertEqual(r.returncode, 1)
        self.assertEqual(slept, 0)
        self.assertIn("firewalld.service FAIL (failed)", r.stdout)

    def test_never_active_fails_at_the_limit_not_earlier(self):
        r, slept = run_check({"arkad.service": ["activating"]})
        self.assertEqual(r.returncode, 1)
        self.assertEqual(slept, 120)
        self.assertIn("arkad.service FAIL (still activating after 120s)", r.stdout)

    def test_comes_up_just_before_the_limit_passes(self):
        r, slept = run_check({"arkad.service": ["activating"] * 60 + ["active"]})
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertEqual(slept, 120)

    def test_limit_is_shared_not_per_unit(self):
        r, slept = run_check({u: ["inactive"] for u in UNITS})
        self.assertEqual(r.returncode, 1)
        self.assertEqual(slept, 120)
        self.assertEqual(r.stdout.count("FAIL"), 3)

    def test_missing_unit_fails_loudly_without_waiting(self):
        r, slept = run_check({}, missing=("arkad.service",))
        self.assertEqual(r.returncode, 1)
        self.assertEqual(slept, 0)
        self.assertIn("arkad.service FAIL (not installed or masked)", r.stdout)

    def test_setup_boot_skips_sddm_only(self):
        r, _ = run_check({"sddm.service": ["inactive"]}, default="multi-user.target")
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertIn("sddm.service skipped", r.stdout)
        self.assertIn("arkad.service ok", r.stdout)

    def test_sddm_is_required_when_the_default_target_is_graphical(self):
        r, slept = run_check({"sddm.service": ["failed"]}, default="graphical.target")
        self.assertEqual(r.returncode, 1)
        self.assertEqual(slept, 0)
        self.assertIn("sddm.service FAIL (failed)", r.stdout)
        self.assertNotIn("skipped", r.stdout)

    def test_setup_boot_still_checks_arkad(self):
        r, _ = run_check({"arkad.service": ["failed"]}, default="multi-user.target")
        self.assertEqual(r.returncode, 1)


if __name__ == "__main__":
    unittest.main()
