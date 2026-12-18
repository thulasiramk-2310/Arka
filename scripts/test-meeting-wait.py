#!/usr/bin/env python3
"""Exercise arka-meeting-wait with a fake loginctl, a fake systemctl and a fake sleep.

Nothing real is queried or changed. Run: python3 -I scripts/test-meeting-wait.py
"""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "arka-meeting-wait"

# Sessions come from $T/sessions, one per line: "id user active remote seat class".
FAKE_LOGINCTL = r'''#!/bin/sh
[ -e "$ARKA_TEST_DIR/loginctl-broken" ] && exit 1
case "$1" in
list-sessions) while read -r id user _; do echo "$id 1000 $user seat0 -"; done < "$ARKA_TEST_DIR/sessions" ;;
show-session)
  while read -r id user active remote seat class; do
    [ "$id" = "$2" ] && printf 'Name=%s\nActive=%s\nRemote=%s\nSeat=%s\nClass=%s\n' "$user" "$active" "$remote" "$seat" "$class"
  done < "$ARKA_TEST_DIR/sessions" ;;
esac
'''
# `is-active` answers "on" for the first $T/on-for calls, then "off". Logs every call.
FAKE_SYSTEMCTL = r'''#!/bin/sh
echo "$@" >> "$ARKA_TEST_DIR/systemctl.log"
c="$ARKA_TEST_DIR/calls"; i=$(cat "$c" 2>/dev/null || echo 0); i=$((i + 1)); echo $i > "$c"
[ "$i" -le "$(cat "$ARKA_TEST_DIR/on-for" 2>/dev/null || echo 0)" ]
'''
FAKE_SLEEP = r'''#!/bin/sh
echo "$@" >> "$ARKA_TEST_DIR/sleep.log"
'''

LOCAL = "c1 ram yes no seat0 user"


class MeetingWaitTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        for name, body in (("loginctl", FAKE_LOGINCTL), ("systemctl", FAKE_SYSTEMCTL), ("sleep", FAKE_SLEEP)):
            p = self.dir / name
            p.write_text(body)
            p.chmod(0o755)

    def tearDown(self):
        self.tmp.cleanup()

    def run_script(self, sessions=(), on_for=0, args=(), limit=0):
        (self.dir / "sessions").write_text("".join(s + "\n" for s in sessions))
        (self.dir / "on-for").write_text(str(on_for))
        env = dict(os.environ, ARKA_TEST_DIR=str(self.dir), ARKA_LOGINCTL=str(self.dir / "loginctl"),
                   ARKA_SYSTEMCTL=str(self.dir / "systemctl"), ARKA_SLEEP=str(self.dir / "sleep"),
                   ARKA_LIMIT=str(limit))
        return subprocess.run(["sh", str(SCRIPT), *args], env=env, capture_output=True, text=True, timeout=30)

    def sleeps(self):
        f = self.dir / "sleep.log"
        return f.read_text().splitlines() if f.exists() else []

    def calls(self):
        f = self.dir / "systemctl.log"
        return f.read_text().splitlines() if f.exists() else []

    def test_no_session_passes_at_once(self):
        r = self.run_script([])
        self.assertEqual((r.returncode, self.sleeps(), self.calls()), (0, [], []))

    def test_waits_while_on_then_passes(self):
        r = self.run_script([LOCAL], on_for=3)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.sleeps(), ["30"] * 3)
        self.assertEqual(self.calls()[0], "--user --machine=ram@.host is-active --quiet arka-meeting.service")
        self.assertEqual(r.stdout.count("waiting"), 1)

    def test_off_passes_at_once(self):
        r = self.run_script([LOCAL], on_for=0)
        self.assertEqual((r.returncode, self.sleeps()), (0, []))

    def test_only_the_local_active_seat0_user_counts(self):
        for s in ("c2 ram no no seat0 user", "c2 ram yes yes seat0 user", "c2 ram yes no seat1 user",
                  "c2 ram yes no seat0 greeter"):
            with self.subTest(s=s):
                (self.dir / "calls").unlink(missing_ok=True)
                r = self.run_script([s], on_for=99)
                self.assertEqual((r.returncode, self.sleeps(), self.calls()), (0, [], []))

    def test_second_session_is_found(self):
        r = self.run_script(["c9 sam no no seat0 user", LOCAL], on_for=1)
        self.assertEqual(r.returncode, 0)
        self.assertEqual(self.sleeps(), ["30"])
        self.assertIn("--machine=ram@.host", self.calls()[0])

    def test_broken_loginctl_passes(self):
        (self.dir / "loginctl-broken").write_text("")
        r = self.run_script([LOCAL], on_for=99)
        self.assertEqual((r.returncode, self.sleeps()), (0, []))

    def test_user_mode_checks_own_manager(self):
        r = self.run_script([], on_for=2, args=["--user"])
        self.assertEqual(r.returncode, 0)
        self.assertEqual(self.sleeps(), ["30"] * 2)
        self.assertEqual(self.calls()[0], "--user is-active --quiet arka-meeting.service")

    def test_test_limit_gives_up(self):
        r = self.run_script([LOCAL], on_for=999, limit=4)
        self.assertEqual(r.returncode, 0)
        self.assertIn("gave up", r.stdout)
        self.assertEqual(len(self.sleeps()), 3)

    def test_bad_argument_does_not_block(self):
        r = self.run_script([LOCAL], on_for=99, args=["--now"])
        self.assertEqual((r.returncode, self.sleeps()), (0, []))


if __name__ == "__main__":
    unittest.main()
