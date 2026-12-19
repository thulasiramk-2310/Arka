#!/usr/bin/env python3
"""The calendar-reminder starter against a fake kalendarac; never starts the real one.

    python3 -I scripts/test-kalendarac-if-used.py
"""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "arka-kalendarac-if-used"

# The fake records its arguments, one line per start, into $FAKE_LOG.
FAKE = '#!/bin/sh\necho "kalendarac $*" >> "$FAKE_LOG"\n'

MARKERS = ("korganizerrc", "kmail2rc", "kontactrc")


class StarterTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        fake = self.bin / "kalendarac"
        fake.write_text(FAKE)
        fake.chmod(0o755)
        self.home = self.root / "home"
        (self.home / ".config").mkdir(parents=True)
        self.log = self.root / "log"

    def run_script(self, *args, xdg=None):
        env = {"PATH": f"{self.bin}:/usr/bin:/bin", "HOME": str(self.home), "FAKE_LOG": str(self.log)}
        if xdg is not None:
            env["XDG_CONFIG_HOME"] = str(xdg)
        return subprocess.run(["sh", str(SCRIPT), *args], env=env, capture_output=True, text=True)

    def started(self):
        return self.log.read_text().splitlines() if self.log.exists() else []

    def test_no_marker_does_not_start(self):
        # kalendarac and Akonadi create their own files in the same places; none of those count.
        (self.home / ".config" / "kalendaracrc").write_text("[General]\n")
        (self.home / ".local" / "share" / "akonadi").mkdir(parents=True)
        done = self.run_script()
        self.assertEqual(done.returncode, 0)
        self.assertEqual(self.started(), [])

    def test_each_marker_starts_with_arguments(self):
        for name in MARKERS:
            with self.subTest(marker=name):
                self.log.unlink(missing_ok=True)
                marker = self.home / ".config" / name
                marker.write_text("")
                done = self.run_script("--a", "b c")
                marker.unlink()
                self.assertEqual(done.returncode, 0)
                self.assertEqual(self.started(), ["kalendarac --a b c"])

    def test_xdg_config_home_is_used(self):
        other = self.root / "other"
        other.mkdir()
        # A marker in ~/.config must be ignored once XDG_CONFIG_HOME points elsewhere.
        (self.home / ".config" / "korganizerrc").write_text("")
        self.run_script(xdg=other)
        self.assertEqual(self.started(), [])
        (other / "kmail2rc").write_text("")
        self.run_script(xdg=other)
        self.assertEqual(self.started(), ["kalendarac "])


if __name__ == "__main__":
    unittest.main()
