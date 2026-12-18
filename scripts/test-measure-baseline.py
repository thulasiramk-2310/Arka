#!/usr/bin/env python3
"""Test scripts/measure-baseline.sh --window against stand-in /proc and /sys trees."""
import os
import shutil
import subprocess
import tempfile
import threading
import time
import unittest

SCRIPT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "measure-baseline.sh")


def put(root, rel, text):
    path = os.path.join(root, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write(text)


def status(name, vol):
    return "Name:\t%s\nvoluntary_ctxt_switches:\t%d\nnonvoluntary_ctxt_switches:\t1\n" % (name, vol)


class Tree:
    def __init__(self):
        self.base = tempfile.mkdtemp()
        self.proc = os.path.join(self.base, "proc")
        self.sys = os.path.join(self.base, "sys")
        os.makedirs(self.proc)
        os.makedirs(self.sys)

    def close(self):
        shutil.rmtree(self.base, ignore_errors=True)

    def run(self, window="1", mutate=None):
        env = dict(os.environ, ARKA_MEASURE_PROC=self.proc, ARKA_MEASURE_SYS=self.sys)
        if mutate:
            threading.Timer(0.4, mutate).start()
        r = subprocess.run(["bash", SCRIPT, "--window", window], env=env,
                           capture_output=True, text=True, timeout=30)
        return r


class Window(unittest.TestCase):
    def setUp(self):
        self.t = Tree()

    def tearDown(self):
        self.t.close()

    def full(self):
        t = self.t
        put(t.proc, "stat", "cpu 1 2 3\nprocesses 1000\n")
        put(t.proc, "vmstat", "pswpin 10\npswpout 20\npgmajfault 30\n")
        put(t.proc, "100/status", status("busy", 100))
        put(t.proc, "100/task/100/status", status("busy", 100))
        put(t.proc, "100/smaps_rollup", "Rss: 9 kB\nPss: 5000 kB\n")
        put(t.proc, "101/status", status("arka-wheel", 5))
        put(t.proc, "101/task/101/status", status("arka-wheel", 5))
        put(t.proc, "101/smaps_rollup", "Pss: 700 kB\n")
        put(t.proc, "pressure/cpu", "some avg10=0.10 avg60=0.20 avg300=0.30 total=100\n")
        put(t.proc, "pressure/memory", "some avg10=0.00 avg60=0.00 avg300=0.00 total=5\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=1\n")
        put(t.proc, "pressure/io", "some avg10=0.00 avg60=0.00 avg300=0.00 total=7\n")
        put(t.sys, "fs/cgroup/system.slice/a.service/cpu.stat", "usage_usec 1000\nuser_usec 1\n")
        put(t.sys, "fs/cgroup/system.slice/idle.service/cpu.stat", "usage_usec 50\n")
        put(t.sys, "block/zram0/mm_stat", "1000 400 500 0 600 0 0 0\n")
        put(t.sys, "class/powercap/intel-rapl:0/name", "package-0\n")
        put(t.sys, "class/powercap/intel-rapl:0/energy_uj", "5000000\n")
        put(t.sys, "class/powercap/intel-rapl:0/max_energy_range_uj", "100000000\n")
        put(t.sys, "class/power_supply/BAT0/type", "Battery\n")
        put(t.sys, "class/power_supply/BAT0/status", "Discharging\n")
        put(t.sys, "class/power_supply/BAT0/energy_now", "40000000\n")

    def test_deltas(self):
        self.full()
        t = self.t

        def mutate():
            put(t.proc, "stat", "processes 1007\n")
            put(t.proc, "vmstat", "pswpin 12\npswpout 25\npgmajfault 39\n")
            put(t.proc, "100/task/100/status", status("busy", 160))
            put(t.proc, "100/status", status("busy", 160))
            put(t.sys, "fs/cgroup/system.slice/a.service/cpu.stat", "usage_usec 4500\n")
            put(t.sys, "block/zram0/mm_stat", "1100 450 560 0 600 0 0 0\n")
            put(t.proc, "pressure/cpu", "some avg10=0.50 avg60=0.20 avg300=0.30 total=350\n")
            put(t.sys, "class/powercap/intel-rapl:0/energy_uj", "7000000\n")
            put(t.sys, "class/power_supply/BAT0/energy_now", "39900000\n")

        r = t.run("1", mutate)
        self.assertEqual(r.returncode, 0, r.stderr)
        out = r.stdout
        self.assertIn("Process starts (forks)\n  7\n", out)
        self.assertRegex(out, r"3500\s+system\.slice/a\.service")
        self.assertNotIn("idle.service", out)
        self.assertRegex(out, r"60\s+busy \(pid 100\)")
        self.assertRegex(out, r"5000\s+busy \(pid 100\)")
        self.assertRegex(out, r"arka-wheel\s+1 process\(es\), PSS 700 kB, wakeups 0")
        self.assertIn("crystal-dock     not running", out)
        self.assertRegex(out, r"cpu\s+some\s+avg10=0\.50.*\+250 us")
        self.assertRegex(out, r"zram0\s+orig_data_size\s+1100\s+\(\+100\)")
        self.assertRegex(out, r"pswpin\s+2\n")
        self.assertRegex(out, r"pswpout\s+5\n")
        self.assertRegex(out, r"pgmajfault\s+9\n")
        self.assertIn("2000000 uJ in the window", out)
        self.assertIn("W average", out)
        self.assertIn("change -100000 uWh", out)
        self.assertNotIn("not available", out)

    def test_nothing_available(self):
        r = self.t.run("0")
        self.assertEqual(r.returncode, 0, r.stderr)
        out = r.stdout
        for section in ("Process starts", "Pressure", "zram", "RAPL energy", "Battery energy_now"):
            self.assertIn(section, out)
        self.assertGreaterEqual(out.count("not available"), 6)
        self.assertNotRegex(out, r"\d+ uJ")

    def test_battery_without_energy_now(self):
        t = self.t
        put(t.sys, "class/power_supply/BAT0/type", "Battery\n")
        put(t.sys, "class/power_supply/BAT0/charge_now", "3000\n")
        put(t.sys, "class/power_supply/AC/type", "Mains\n")
        r = t.run("0")
        self.assertIn("BAT0: not available", r.stdout)
        self.assertNotIn("AC:", r.stdout)

    def test_rapl_wraparound(self):
        t = self.t
        put(t.sys, "class/powercap/intel-rapl:0/energy_uj", "99000000\n")
        put(t.sys, "class/powercap/intel-rapl:0/max_energy_range_uj", "100000000\n")
        r = t.run("1", lambda: put(t.sys, "class/powercap/intel-rapl:0/energy_uj", "1000000\n"))
        self.assertIn("2000000 uJ in the window", r.stdout)

    def test_unreadable_process_is_counted_not_invented(self):
        t = self.t
        put(t.proc, "200/status", status("locked", 3))
        r = t.run("0")
        self.assertIn("1 processes could not be read", r.stdout)

    def test_bad_window(self):
        for bad in ("abc", "-1", "1.2.3", ""):
            r = subprocess.run(["bash", SCRIPT, "--window", bad], capture_output=True, text=True)
            self.assertEqual(r.returncode, 2, bad)

    def test_changes_nothing(self):
        self.full()
        def snap():
            out = {}
            for d, _, fs in os.walk(self.t.base):
                for f in fs:
                    p = os.path.join(d, f)
                    with open(p) as f:
                        out[p] = f.read()
            return out
        before = snap()
        self.t.run("0")
        self.assertEqual(before, snap())


if __name__ == "__main__":
    unittest.main()
