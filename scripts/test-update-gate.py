#!/usr/bin/env python3
"""Exercise arka-update-gate with a fake power_supply tree, route table, nmcli and date.

Nothing real is queried or changed. Run: python3 -I scripts/test-update-gate.py
"""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "arka-update-gate"
NOW = 1_800_000_000
DAY = 86400

# Fake nmcli: prints $T/metered for the device asked about, and logs the arguments.
FAKE_NMCLI = r'''#!/bin/sh
echo "$@" >> "$ARKA_TEST_DIR/nmcli.log"
[ -e "$ARKA_TEST_DIR/nmcli-broken" ] && exit 1
cat "$ARKA_TEST_DIR/metered"
'''
FAKE_DATE = r'''#!/bin/sh
echo "$ARKA_TEST_NOW"
'''
ROUTE_HEAD = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n"


class GateTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        for name, body in (("nmcli", FAKE_NMCLI), ("date", FAKE_DATE)):
            p = self.dir / name
            p.write_text(body)
            p.chmod(0o755)
        self.ps = self.dir / "ps"
        self.ps.mkdir()
        self.stamp = self.dir / "state" / "last-success"
        self.now = NOW
        self.route(("wlan0", 600))
        (self.dir / "metered").write_text("no (guessed)\n")

    def tearDown(self):
        self.tmp.cleanup()

    def supply(self, name, kind, online=None):
        d = self.ps / name
        d.mkdir(exist_ok=True)
        (d / "type").write_text(kind + "\n")
        if online is not None:
            (d / "online").write_text(f"{online}\n")

    def route(self, *rows):
        lines = [ROUTE_HEAD, "lo\t0000007F\t00000000\t0001\t0\t0\t0\t000000FF\t0\t0\t0\n"]
        for dev, metric in rows:
            lines.append(f"{dev}\t00000000\t0100A8C0\t0003\t0\t0\t{metric}\t00000000\t0\t0\t0\n")
        (self.dir / "route").write_text("".join(lines))

    def age(self, seconds):
        self.stamp.parent.mkdir(exist_ok=True)
        self.stamp.write_text(f"{NOW - seconds}\n")

    def run_gate(self, arg="check"):
        env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "ARKA_TEST_DIR": str(self.dir),
            "ARKA_TEST_NOW": str(self.now),
            "ARKA_GATE_PS": str(self.ps),
            "ARKA_GATE_ROUTE": str(self.dir / "route"),
            "ARKA_GATE_NMCLI": str(self.dir / "nmcli"),
            "ARKA_GATE_DATE": str(self.dir / "date"),
            "ARKA_GATE_STAMP": str(self.stamp),
        }
        return subprocess.run(["sh", str(SCRIPT), arg], env=env, capture_output=True, text=True)

    def test_ac_and_unmetered_runs_even_with_a_fresh_stamp(self):
        self.supply("BAT0", "Battery")
        self.supply("AC", "Mains", 1)
        self.age(10)
        self.assertEqual(self.run_gate().returncode, 0)

    def test_battery_with_fresh_stamp_skips_with_exit_1(self):
        self.supply("BAT0", "Battery")
        self.supply("AC", "Mains", 0)
        self.age(2 * DAY)
        r = self.run_gate()
        self.assertEqual(r.returncode, 1)
        self.assertIn("skipping", r.stdout)

    def test_battery_with_old_stamp_runs(self):
        self.supply("BAT0", "Battery")
        self.supply("AC", "Mains", 0)
        self.age(3 * DAY + 1)
        self.assertEqual(self.run_gate().returncode, 0)

    def test_exactly_three_days_still_skips(self):
        self.supply("BAT0", "Battery")
        self.supply("AC", "Mains", 0)
        self.age(3 * DAY)
        self.assertEqual(self.run_gate().returncode, 1)

    def test_battery_with_no_stamp_runs(self):
        self.supply("BAT0", "Battery")
        self.supply("AC", "Mains", 0)
        self.assertEqual(self.run_gate().returncode, 0)

    def test_usb_c_supply_online_counts_as_ac(self):
        self.supply("BAT0", "Battery")
        self.supply("ucsi-source-psy-0", "USB", 1)
        self.age(10)
        self.assertEqual(self.run_gate().returncode, 0)

    def test_no_battery_is_a_desktop_and_runs(self):
        self.supply("AC", "Mains", 0)
        self.age(10)
        self.assertEqual(self.run_gate().returncode, 0)

    def test_empty_power_supply_tree_runs(self):
        self.age(10)
        self.assertEqual(self.run_gate().returncode, 0)

    def test_metered_on_ac_with_fresh_stamp_skips(self):
        self.supply("BAT0", "Battery")
        self.supply("AC", "Mains", 1)
        for value in ("yes\n", "yes (guessed)\n", "guess-yes\n"):
            with self.subTest(value=value):
                (self.dir / "metered").write_text(value)
                self.age(DAY)
                self.assertEqual(self.run_gate().returncode, 1)

    def test_metered_with_old_stamp_runs(self):
        self.supply("AC", "Mains", 1)
        (self.dir / "metered").write_text("yes\n")
        self.age(4 * DAY)
        self.assertEqual(self.run_gate().returncode, 0)

    def test_unknown_and_unmetered_values_run(self):
        self.supply("AC", "Mains", 1)
        self.age(10)
        for value in ("unknown\n", "no\n", "no (guessed)\n", "\n"):
            with self.subTest(value=value):
                (self.dir / "metered").write_text(value)
                self.assertEqual(self.run_gate().returncode, 0)

    def test_asks_nmcli_about_the_lowest_metric_default_route(self):
        self.supply("AC", "Mains", 1)
        self.route(("wlan0", 600), ("enp3s0", 100))
        self.age(10)
        self.run_gate()
        self.assertEqual((self.dir / "nmcli.log").read_text().strip(), "-t -g GENERAL.METERED dev show enp3s0")

    def test_no_default_route_runs_without_asking_nmcli(self):
        self.supply("AC", "Mains", 1)
        self.route()
        self.age(10)
        self.assertEqual(self.run_gate().returncode, 0)
        self.assertFalse((self.dir / "nmcli.log").exists())

    def test_nmcli_failure_runs(self):
        self.supply("AC", "Mains", 1)
        (self.dir / "nmcli-broken").write_text("")
        self.age(10)
        self.assertEqual(self.run_gate().returncode, 0)

    def test_garbage_or_future_stamp_counts_as_stale(self):
        self.supply("BAT0", "Battery")
        self.supply("AC", "Mains", 0)
        self.stamp.parent.mkdir()
        for content in ("hello\n", "", f"{NOW + 1000}\n"):
            with self.subTest(content=content):
                self.stamp.write_text(content)
                self.assertEqual(self.run_gate().returncode, 0)

    def test_stamp_writes_the_current_time_and_creates_the_folder(self):
        r = self.run_gate("stamp")
        self.assertEqual(r.returncode, 0)
        self.assertEqual(self.stamp.read_text().strip(), str(NOW))
        self.assertFalse(self.stamp.with_name("last-success.new").exists())

    def test_check_after_stamp_on_battery_skips(self):
        self.supply("BAT0", "Battery")
        self.supply("AC", "Mains", 0)
        self.run_gate("stamp")
        self.assertEqual(self.run_gate().returncode, 1)
        self.now = NOW + 3 * DAY + 5
        self.assertEqual(self.run_gate().returncode, 0)

    def test_unknown_argument_is_a_usage_error(self):
        self.assertEqual(self.run_gate("bogus").returncode, 2)


if __name__ == "__main__":
    unittest.main()
