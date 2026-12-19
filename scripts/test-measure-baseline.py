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

    def run(self, window="1", mutate=None, share=False, env_extra=None, image=True):
        env = dict(os.environ, ARKA_MEASURE_PROC=self.proc, ARKA_MEASURE_SYS=self.sys,
                   USER="fixtureuser", LOGNAME="fixtureuser")
        if image:
            env["ARKA_MEASURE_IMAGE"] = "ghcr.io/example/img sha256:abc123"
        env.update(env_extra or {})
        if mutate:
            threading.Timer(0.4, mutate).start()
        r = subprocess.run(["bash", SCRIPT, "--window", window] + (["--share"] if share else []), env=env,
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
        put(t.proc, "100/sched", "busy (100, #threads: 1)\nse.statistics.nr_wakeups                  :   40\nnr_wakeups_local : 9\n")
        put(t.proc, "101/sched", "arka-wheel (101)\nnr_wakeups : 3\n")
        put(t.proc, "interrupts", "           CPU0       CPU1\n  0:   100   200   IO-APIC  timer\nNMI:   5   5   Non-maskable interrupts\n")
        put(t.proc, "meminfo", "MemTotal: 8000000 kB\nMemAvailable: 6000000 kB\n")
        put(t.sys, "fs/cgroup/system.slice/a.service/cgroup.procs", "100\n")
        put(t.sys, "fs/cgroup/system.slice/a.service/memory.current", "20480000\n")
        put(t.sys, "fs/cgroup/system.slice/a.service/memory.swap.current", "0\n")
        put(t.sys, "fs/cgroup/system.slice/a.service/memory.stat", "anon 10240000\nfile 8192000\nshmem 0\nkernel 2048000\n")
        put(t.sys, "devices/system/cpu/cpu0/cpuidle/state0/name", "POLL\n")
        put(t.sys, "devices/system/cpu/cpu0/cpuidle/state0/time", "0\n")
        put(t.sys, "devices/system/cpu/cpu0/cpuidle/state1/name", "C6\n")
        put(t.sys, "devices/system/cpu/cpu0/cpuidle/state1/time", "0\n")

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
            put(t.proc, "100/sched", "nr_wakeups : 55\n")
            put(t.proc, "interrupts", "           CPU0       CPU1\n  0:   150   250   IO-APIC  timer\nNMI:   6   5   x\n")
            put(t.sys, "devices/system/cpu/cpu0/cpuidle/state1/time", "100\n")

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
        self.assertRegex(out, r"15\s+busy \(pid 100\)")  # nr_wakeups 40 -> 55
        self.assertRegex(out, r"Interrupts.*\n\s+101\b")
        self.assertIn("image: ghcr.io/example/img sha256:abc123", out)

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

    def cgroups(self):
        t = self.t

        def cg(rel, pids, cur, anon=0, swap=0):
            put(t.sys, "fs/cgroup/%s/cgroup.procs" % rel, "".join("%d\n" % p for p in pids))
            put(t.sys, "fs/cgroup/%s/memory.current" % rel, "%d\n" % (cur * 1024))
            put(t.sys, "fs/cgroup/%s/memory.swap.current" % rel, "%d\n" % (swap * 1024))
            put(t.sys, "fs/cgroup/%s/memory.stat" % rel,
                "anon %d\nfile 1024\nshmem 2048\nkernel 4096\n" % (anon * 1024))

        u = "user.slice/user-4242.slice/user@4242.service"
        cg("system.slice/a.service", [10], 1000, 600, 7)
        cg("system.slice/a.service/helper", [11], 500)
        cg("init.scope", [1], 300)
        cg(u + "/session.slice/portal.service", [20], 200)
        cg(u + "/app.slice/app-org.x@abc.service", [21], 400)
        cg(u + "/app.slice/app-b.scope", [22], 100)
        cg(u + "/background.slice/idx.service", [23], 50)
        cg(u + "/dbus.service", [24], 25)
        cg("user.slice/user-4242.slice/session-3.scope", [30], 800)
        cg("system.slice/NetworkManager-dispatcher@HomeWifi.service", [40], 10)
        for pid, pss, pc, pd in [(10, 100, 40, 10), (11, 50, 20, 5), (1, 30, 10, 0), (20, 20, 5, 5),
                                 (21, 300, 100, 50), (22, 10, 1, 1), (23, 5, 1, 1), (24, 4, 2, 0),
                                 (30, 700, 300, 100)]:
            put(t.proc, "%d/status" % pid, status("comm%d" % pid, 1))
            put(t.proc, "%d/smaps_rollup" % pid, "Pss: %d kB\nPrivate_Clean: %d kB\nPrivate_Dirty: %d kB\n" % (pss, pc, pd))
        put(t.proc, "40/status", status("denied40", 1))
        os.makedirs(os.path.join(t.proc, "40", "smaps_rollup"))  # opening it fails like a permission refusal
        put(t.proc, "meminfo", "MemTotal: 8000000 kB\nMemAvailable: 7000000 kB\n")

    def test_rollup_grouping(self):
        self.cgroups()
        r = self.t.run("0")
        self.assertEqual(r.returncode, 0, r.stderr)
        out = r.stdout
        roll = out.split("Memory rolled up by group")[1].split("\n\n")[0]

        def row(label):
            for line in roll.splitlines():
                if line.endswith("  " + label):
                    return line.split()
            self.fail("no group row %r in:\n%s" % (label, roll))

        # a.service and its child are one unit: cur 1500, anon 600, swap 7, PSS 150, USS (40+10)+(20+5)=75
        a = row("system.slice: a.service")
        self.assertEqual(a[:3], ["1500", "600", "2"])
        self.assertEqual((a[5], a[6], a[7], a[8]), ("7", "150", "75", "2"))
        self.assertEqual(row("init.scope")[0], "300")
        self.assertEqual(row("user@4242.service: session.slice")[0], "200")
        self.assertEqual(row("user@4242.service: app.slice")[0], "500")
        self.assertEqual(row("user@4242.service: app.slice")[6], "310")
        self.assertEqual(row("user@4242.service: background.slice")[0], "50")
        self.assertEqual(row("user@4242.service: other")[0], "25")
        self.assertEqual(row("session-3.scope")[0], "800")
        # kernel and shmem come from memory.stat in KiB
        self.assertEqual(row("session-3.scope")[3:5], ["2", "4"])
        self.assertIn("Summed PSS of readable processes: 1219 KiB", out)
        self.assertIn("MemTotal - MemAvailable: 1000000 KiB", out)

    def test_pss_not_readable(self):
        self.cgroups()
        out = self.t.run("0").stdout
        line = [l for l in out.splitlines() if l.endswith("  system.slice/NetworkManager-dispatcher@HomeWifi.service")][0]
        self.assertIn("not readable", line)
        roll = out.split("Memory rolled up by group")[1]
        self.assertRegex(roll, r"not readable\s+not readable\s+1\s+system\.slice: NetworkManager-dispatcher@HomeWifi\.service")
        self.assertIn("(1 process(es) not readable)", out)

    def test_partly_readable_is_starred(self):
        self.cgroups()
        put(self.t.sys, "fs/cgroup/system.slice/a.service/helper/cgroup.procs", "11\n40\n")
        out = self.t.run("0").stdout
        self.assertRegex(out, r"\s150\*\s+75\*\s+3\s+system\.slice: a\.service")
        self.assertIn("* the sum leaves out", out)

    def test_share_masks_names(self):
        self.cgroups()
        t = self.t
        put(t.proc, "sys/kernel/hostname", "fixturehost.lan\n")
        put(t.proc, "100/cmdline", "/usr/bin/secret-tool\0--token=hunter2\0fixtureuser\0")
        put(t.proc, "100/status", status("busy", 1))
        put(t.proc, "100/smaps_rollup", "Pss: 5 kB\n")
        put(t.sys, "fs/cgroup/user.slice/user-4242.slice/user@4242.service/app.slice/app-fixtureuser-x.scope/cgroup.procs", "100\n")
        put(t.proc, "101/status", status("fixturehost", 1))
        put(t.sys, "fs/cgroup/system.slice/fixturehost.service/cgroup.procs", "101\n")
        shared = t.run("0", share=True)
        self.assertEqual(shared.returncode, 0, shared.stderr)
        out = shared.stdout
        for secret in ("fixtureuser", "fixturehost", "hunter2", "secret-tool", "HomeWifi", "4242"):
            self.assertNotIn(secret, out)
        self.assertIn("user@UID.service", out)
        self.assertIn("USER", out)
        self.assertIn("HOST", out)
        self.assertIn("NetworkManager-dispatcher@INSTANCE.service", out)
        self.assertIn("sha256:abc123", out)  # the image digest stays
        plain = t.run("0").stdout
        self.assertIn("user@4242.service", plain)
        self.assertIn("HomeWifi", plain)

    def fake_bin(self, active):
        d = os.path.join(self.t.base, "bin")
        log = os.path.join(self.t.base, "calls")
        put(d, "systemctl", "#!/bin/sh\necho \"systemctl $*\" >> %s\n[ %s = yes ]\n" % (log, active))
        put(d, "rpm-ostree", "#!/bin/sh\necho \"rpm-ostree $*\" >> %s\n"
            "echo '{\"deployments\":[{\"booted\":true,\"container-image-reference\":\"ostree-image-signed:docker://ghcr.io/x/y:1\","
            "\"container-image-reference-digest\":\"sha256:feed\"}]}'\n" % log)
        for n in ("systemctl", "rpm-ostree"):
            os.chmod(os.path.join(d, n), 0o755)
        return d, log

    def test_image_read_only_when_rpm_ostreed_runs(self):
        d, log = self.fake_bin("yes")
        out = self.t.run("0", image=False, env_extra={"PATH": d + ":" + os.environ["PATH"]}).stdout
        self.assertIn("image: ostree-image-signed:docker://ghcr.io/x/y:1 sha256:feed", out)
        self.assertIn("rpm-ostree status --json", open(log).read())

    def test_image_not_read_when_rpm_ostreed_stopped(self):
        d, log = self.fake_bin("no")
        out = self.t.run("0", image=False, env_extra={"PATH": d + ":" + os.environ["PATH"]}).stdout
        self.assertIn("image: not read (would start a service)", out)
        calls = open(log).read()
        self.assertIn("is-active --quiet rpm-ostreed", calls)
        self.assertNotIn("rpm-ostree status", calls)

    def test_share_masks_device_battery_names(self):
        t = self.t
        for n in ("BAT0", "hid-aa:bb:cc:dd:ee:ff-battery"):
            put(t.sys, "class/power_supply/%s/type" % n, "Battery\n")
            put(t.sys, "class/power_supply/%s/status" % n, "Discharging\n")
            put(t.sys, "class/power_supply/%s/energy_now" % n, "1000\n")
        out = t.run("0", share=True).stdout
        self.assertNotIn("aa:bb:cc", out)
        self.assertIn("DEVICE: 1000 uWh now", out)
        self.assertIn("BAT0: 1000 uWh now", out)
        self.assertIn("aa:bb:cc:dd:ee:ff", t.run("0").stdout)

    def test_share_needs_window(self):
        r = subprocess.run(["bash", SCRIPT, "--share"], capture_output=True, text=True)
        self.assertEqual(r.returncode, 2)

    def test_deepest_state_share(self):
        t = self.t
        for cpu, vals in (("cpu0", (10, 50, 940)), ("cpu1", (0, 0, 0))):
            for i, (name, v) in enumerate(zip(("POLL", "C1", "C6"), vals)):
                put(t.sys, "devices/system/cpu/%s/cpuidle/state%d/name" % (cpu, i), name + "\n")
                put(t.sys, "devices/system/cpu/%s/cpuidle/state%d/time" % (cpu, i), "%d\n" % v)

        def mutate():
            # in the window cpu0 idles 100 in POLL, 100 in C1, 800 in C6 -> 80 %; cpu1 does not idle
            put(t.sys, "devices/system/cpu/cpu0/cpuidle/state0/time", "110\n")
            put(t.sys, "devices/system/cpu/cpu0/cpuidle/state1/time", "150\n")
            put(t.sys, "devices/system/cpu/cpu0/cpuidle/state2/time", "1740\n")

        out = t.run("1", mutate).stdout
        self.assertRegex(out, r"cpu0\s+C6\s+80\.0 %")
        self.assertRegex(out, r"cpu1\s+C6\s+no idle time in the window")
        self.assertIn("average 80.0 % over 1 CPUs", out)

    def test_nr_wakeups_missing_is_not_available(self):
        put(self.t.proc, "100/status", status("busy", 1))
        out = self.t.run("0").stdout
        self.assertRegex(out, r"nr_wakeups from /proc/PID/sched[^\n]*\n  not available")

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
