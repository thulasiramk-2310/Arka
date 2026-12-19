#!/usr/bin/env python3
"""The on-screen-keyboard login step against the real KConfig tools, a temporary home and a made-up udev folder.

    python3 -I scripts/test-virtual-keyboard.py

Needs kreadconfig6 and kwriteconfig6 (Fedora: kf6-kconfig). The script is sourced the way Plasma sources it.
"""
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "plasma-env" / "arka-virtual-keyboard.sh"
KEYBOARD = "/usr/share/applications/org.kde.plasma.keyboard.desktop"
MARK = "ArkaVirtualKeyboardAutoOff"
TOUCH = "N: Name=x\nE:ID_INPUT=1\nE:ID_INPUT_TOUCHSCREEN=1\n"
TABLET = "E:ID_INPUT=1\nE:ID_INPUT_TABLET=1\n"


@unittest.skipUnless(shutil.which("kreadconfig6") and shutil.which("kwriteconfig6"), "needs the KConfig tools")
class VirtualKeyboardStepTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.home = self.root / "home"
        (self.home / ".config").mkdir(parents=True)
        self.udev = self.root / "udev"
        self.udev.mkdir()
        (self.udev / "c13:64").write_text(TABLET)  # a pointer tablet is not a touchscreen
        self.rc = self.home / ".config" / "kwinrc"

    def source(self, path=None):
        env = {"PATH": path or os.environ["PATH"], "HOME": str(self.home), "ARKA_UDEV_DATA": str(self.udev)}
        return subprocess.run(["sh", "-c", f". {SCRIPT}; echo \"left:${{__nvk_rc-}}\""], env=env,
                              capture_output=True, text=True)

    def touchscreen(self):
        (self.udev / "c13:65").write_text(TOUCH)

    def read(self, key):
        out = subprocess.run(["kreadconfig6", "--file", str(self.rc), "--group", "Wayland", "--key", key,
                              "--default", "<unset>"], capture_output=True, text=True, check=True)
        return out.stdout.strip()

    def write(self, key, value):
        subprocess.run(["kwriteconfig6", "--file", str(self.rc), "--group", "Wayland", "--key", key, value],
                       check=True)

    def state(self):
        return self.read("InputMethod"), self.read(MARK)

    def run_ok(self):
        done = self.source()
        self.assertEqual(done.returncode, 0, done.stderr)
        # Sourced into the session shell: no output and no variable left behind.
        self.assertEqual(done.stdout.strip(), "left:", done.stdout)
        self.assertEqual(done.stderr, "")

    def test_first_run_without_touchscreen_turns_it_off_and_marks_it(self):
        self.run_ok()
        self.assertEqual(self.state(), ("", "true"))

    def test_second_run_changes_nothing(self):
        self.run_ok()
        before = self.rc.read_text()
        self.run_ok()
        self.assertEqual(self.rc.read_text(), before)
        self.assertEqual(self.state(), ("", "true"))

    def test_user_turning_it_on_removes_the_marker_and_stays_on(self):
        self.run_ok()
        self.write("InputMethod", KEYBOARD)
        self.run_ok()
        self.assertEqual(self.state(), (KEYBOARD, "<unset>"))
        self.run_ok()
        self.assertEqual(self.state(), (KEYBOARD, "<unset>"))
        self.touchscreen()
        self.run_ok()
        self.assertEqual(self.state(), (KEYBOARD, "<unset>"))

    def test_touchscreen_after_our_change_brings_the_default_back(self):
        self.run_ok()
        self.touchscreen()
        self.run_ok()
        self.assertEqual(self.state(), ("<unset>", "<unset>"))
        # And it stays out of the way afterwards.
        self.run_ok()
        self.assertEqual(self.state(), ("<unset>", "<unset>"))

    def test_touchscreen_without_marker_changes_nothing(self):
        self.touchscreen()
        self.run_ok()
        self.assertFalse(self.rc.exists())

    def test_a_keyboard_choice_of_the_user_is_never_touched(self):
        for touch in (False, True):
            for value in ("", KEYBOARD):
                with self.subTest(touchscreen=touch, value=value):
                    if touch:
                        self.touchscreen()
                    self.write("InputMethod", value)
                    self.run_ok()
                    self.assertEqual(self.state(), (value, "<unset>"))

    def test_marker_with_input_method_removed_counts_as_user_choice(self):
        self.run_ok()
        subprocess.run(["kwriteconfig6", "--file", str(self.rc), "--group", "Wayland", "--key", "InputMethod",
                        "--delete"], check=True)
        self.run_ok()
        self.assertEqual(self.state(), ("<unset>", "<unset>"))
        self.run_ok()  # no marker and no key: the first-run rule applies again
        self.assertEqual(self.state(), ("", "true"))

    def test_other_settings_survive(self):
        self.write("Foo", "bar")
        self.run_ok()
        self.assertEqual(self.read("Foo"), "bar")
        self.touchscreen()
        self.run_ok()
        self.assertEqual(self.read("Foo"), "bar")

    def test_without_the_kconfig_tools_nothing_changes(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        for tool in ("grep", "sh"):
            (bindir / tool).symlink_to(shutil.which(tool))
        done = self.source(path=str(bindir))
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertFalse(self.rc.exists())


if __name__ == "__main__":
    unittest.main()
