#!/usr/bin/env python3
"""Check the Flathub first-login setup (flathub/) with a fake flatpak on PATH.

Nothing real is added. Run: python3 scripts/test-flathub-setup.py
"""

import hashlib
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "flathub" / "arka-flathub-setup"
REPO = ROOT / "flathub" / "flathub.flatpakrepo"

# Records its arguments. Like flatpak with --if-not-exists, it adds the remote once
# (a marker file) and does nothing the second time. FAKE_FLATPAK_FAIL=1 mimics a failure.
FAKE_FLATPAK = r'''#!/bin/sh
echo "$@" >> "$ARKA_TEST_DIR/flatpak.log"
[ -n "$FAKE_FLATPAK_FAIL" ] && { echo "error: offline" >&2; exit 1; }
[ -f "$ARKA_TEST_DIR/remote" ] || : > "$ARKA_TEST_DIR/remote"
'''


class FlathubSetupTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        fake = self.dir / "flatpak"
        fake.write_text(FAKE_FLATPAK)
        fake.chmod(0o755)

    def tearDown(self):
        self.tmp.cleanup()

    def run_script(self, repo=REPO, fail=False):
        env = dict(os.environ, ARKA_TEST_DIR=str(self.dir), ARKA_FLATHUB_REPO=str(repo),
                   XDG_STATE_HOME=str(self.dir / "state"),
                   PATH=f"{self.dir}:{os.environ['PATH']}")
        env.pop("FAKE_FLATPAK_FAIL", None)
        if fail:
            env["FAKE_FLATPAK_FAIL"] = "1"
        return subprocess.run(["sh", str(SCRIPT)], env=env, capture_output=True, text=True)

    def stamp(self):
        return self.dir / "state" / "arkaos" / "flathub-added"

    def calls(self):
        f = self.dir / "flatpak.log"
        return f.read_text().splitlines() if f.exists() else []

    def test_shipped_file_matches_pinned_sha256(self):
        pinned = (ROOT / "flathub" / "flathub.sha256").read_text().split()
        self.assertEqual(pinned[1], "flathub.flatpakrepo")
        self.assertEqual(hashlib.sha256(REPO.read_bytes()).hexdigest(), pinned[0])

    def test_shipped_file_is_flathub_with_a_key(self):
        text = REPO.read_text()
        self.assertIn("Url=https://dl.flathub.org/repo/", text)
        self.assertRegex(text, r"(?m)^GPGKey=\S{500,}$")

    def test_adds_user_remote_from_the_file(self):
        r = self.run_script()
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.calls(), [f"remote-add --user --if-not-exists flathub {REPO}"])

    def test_success_writes_the_stamp(self):
        self.run_script()
        self.assertTrue(self.stamp().is_file())

    def test_second_run_changes_nothing(self):
        self.run_script()
        marker = (self.dir / "remote").stat().st_mtime_ns
        r = self.run_script()
        self.assertEqual(r.returncode, 0, r.stderr)
        # Same call both times (flatpak's own --if-not-exists makes it a no-op); no other call.
        self.assertEqual(self.calls(), [f"remote-add --user --if-not-exists flathub {REPO}"] * 2)
        self.assertEqual((self.dir / "remote").stat().st_mtime_ns, marker)

    def test_failure_does_not_fail_the_login(self):
        r = self.run_script(fail=True)
        self.assertEqual(r.returncode, 0)
        self.assertIn("could not add Flathub", r.stderr)
        # No stamp, so the next login tries again.
        self.assertFalse(self.stamp().exists())

    def test_missing_file_runs_nothing_and_does_not_fail(self):
        r = self.run_script(repo=self.dir / "nope.flatpakrepo")
        self.assertEqual(r.returncode, 0)
        self.assertEqual(self.calls(), [])
        self.assertFalse(self.stamp().exists())
        self.assertIn("is missing", r.stderr)


class WiringTest(unittest.TestCase):
    """The image installs the files where the script and the App Library look."""

    def test_containerfile_installs_and_enables_it(self):
        c = (ROOT / "Containerfile").read_text()
        for line in ("COPY flathub/flathub.flatpakrepo /usr/share/arkaos/flathub.flatpakrepo",
                     "COPY flathub/flathub.sha256 /usr/share/arkaos/flathub.sha256",
                     "COPY flathub/arka-flathub-setup /usr/libexec/arka-flathub-setup",
                     "COPY systemd/arka-flathub.service /usr/lib/systemd/user/arka-flathub.service"):
            self.assertIn(line, c)
        self.assertIn("sha256sum -c flathub.sha256", c)
        self.assertIn("systemctl --global enable arka-flathub.service", c)

    def test_unit_runs_the_script_at_login(self):
        u = (ROOT / "systemd" / "arka-flathub.service").read_text()
        self.assertIn("ExecStart=/usr/libexec/arka-flathub-setup", u)
        self.assertIn("WantedBy=default.target", u)
        # Once per account: the script's stamp is what the unit's condition looks for.
        self.assertIn("ConditionPathExists=!%S/arkaos/flathub-added", u)

    def test_app_library_uses_the_shipped_file_first(self):
        src = (ROOT / "arka-shell" / "arka-capsule" / "src" / "main.rs").read_text()
        self.assertIn('"/usr/share/arkaos/flathub.flatpakrepo"', src)
        self.assertIn("is_file() { REMOTE_FILE } else { REMOTE_URL }", src)


if __name__ == "__main__":
    unittest.main()
