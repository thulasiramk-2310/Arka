#!/bin/bash
# ArkaOS: print one JSON record of boot time, idle memory and what runs, on a booted ArkaOS.
#
#   scripts/measure-baseline.sh [--idle SECONDS] [--note TEXT] > baseline.json
#   scripts/measure-baseline.sh --window SECONDS [--share]
#
# Run it as the signed-in user, in the Plasma session, right after login. It waits SECONDS
# (default 60) so the desktop settles, then reads. It only reads: it changes no setting, starts
# or stops nothing and needs no root. A value it cannot read is printed as null.
# docs/PERFORMANCE.md says how to run it in a VM and on a laptop and what to record with it.
#
# --window SECONDS prints a plain text report of what the system did over that time instead:
# process starts, CPU time per systemd unit, wakeups per process, memory per process, pressure,
# zram, swap and page faults, RAPL energy and battery energy. It also prints memory per cgroup
# (memory.current, anon, file, shmem, kernel, swap, PSS and USS), rolled up by system unit,
# init.scope, user@UID.service slice and session scope, and wakeups (nr_wakeups where the kernel
# offers it, interrupts, share of idle time in the deepest cpuidle state). PSS of a process the
# user may not read says "not readable"; run as root for all. Values that the machine does not
# offer say "not available". Roots for tests: ARKA_MEASURE_PROC (default /proc) and
# ARKA_MEASURE_SYS (default /sys). It needs python3, reads only, and starts no units.
#
# --share masks the user name and UID, the host name, unit instance names and device battery
# names. Process and app names stay (comm only, never command lines). The image digest stays.
# The image reference comes from "rpm-ostree status", and only when rpm-ostreed is already
# running; otherwise the report says "image: not read (would start a service)".

set -u
export LC_ALL=C

IDLE=60
NOTE=""
WINDOW=""
HAVE_WINDOW=0
SHARE=0
while [ $# -gt 0 ]; do
    case "$1" in
        --idle) IDLE=${2:-}; shift 2 ;;
        --note) NOTE=${2:-}; shift 2 ;;
        --window) WINDOW=${2:-}; HAVE_WINDOW=1; shift 2 ;;
        --share) SHARE=1; shift ;;
        -h|--help) sed -n '2,25p' "$0"; exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
case "$IDLE" in ''|*[!0-9]*) echo "--idle needs a whole number of seconds" >&2; exit 2 ;; esac
if [ "$SHARE" = 1 ] && [ "$HAVE_WINDOW" = 0 ]; then echo "--share goes with --window" >&2; exit 2; fi

if [ "$HAVE_WINDOW" = 1 ]; then
    case "$WINDOW" in *[!0-9.]*|*.*.*|.|'') echo "--window needs a number of seconds" >&2; exit 2 ;; esac
    command -v python3 >/dev/null 2>&1 || { echo "--window needs python3" >&2; exit 1; }
    exec python3 -I - "$WINDOW" "$SHARE" <<'PY'
import glob
import os
import pwd
import re
import socket
import subprocess
import sys
import time

PROC = os.environ.get("ARKA_MEASURE_PROC", "/proc")
SYS = os.environ.get("ARKA_MEASURE_SYS", "/sys")
NA = "not available"
NOREAD = "not readable"
SHARE = sys.argv[2] == "1"
WATCHED = ["DiscoverNotifie", "xembedsniproxy", "gmenudbusmenupr", "arka-wheel",
           "arka-privacy-do", "arka-privacy-tr", "crystal-dock"]


def read(path):
    try:
        with open(path, "r", errors="replace") as f:
            return f.read()
    except OSError:
        return None


def num(path):
    text = read(path)
    try:
        return int(text.strip())
    except (AttributeError, ValueError):
        return None


def keyed(text, sep=None):
    out = {}
    for line in (text or "").splitlines():
        parts = line.split(sep) if sep else line.split()
        if len(parts) >= 2:
            try:
                out[parts[0].rstrip(":")] = int(parts[1])
            except ValueError:
                pass
    return out


def pids():
    try:
        return [n for n in os.listdir(PROC) if n.isdigit()]
    except OSError:
        return []


def process_info(pid):
    base = os.path.join(PROC, pid)
    status = read(os.path.join(base, "status"))
    if status is None:
        return None
    name = pid
    for line in status.splitlines():
        if line.startswith("Name:"):
            name = line.split(None, 1)[1].strip() if len(line.split(None, 1)) > 1 else pid
            break
    wake = 0
    seen = False
    for task in glob.glob(os.path.join(base, "task", "*", "status")):
        v = keyed(read(task) or "").get("voluntary_ctxt_switches")
        if v is not None:
            wake += v
            seen = True
    if not seen:
        v = keyed(status).get("voluntary_ctxt_switches")
        if v is not None:
            wake, seen = v, True
    pss = None
    rollup = read(os.path.join(base, "smaps_rollup"))
    if rollup is not None:
        pss = keyed(rollup).get("Pss")
    return {"name": name, "wake": wake if seen else None, "pss": pss, "nrw": nr_wakeups(base)}


def nr_wakeups(base):
    # /proc/PID/sched has nr_wakeups only when the kernel counts scheduler statistics.
    total = 0
    seen = False
    files = glob.glob(os.path.join(base, "task", "*", "sched")) or [os.path.join(base, "sched")]
    for path in files:
        for line in (read(path) or "").splitlines():
            key, _, val = line.partition(":")
            if key.strip().split(".")[-1] == "nr_wakeups":
                try:
                    total += int(val.split()[0])
                    seen = True
                except (ValueError, IndexError):
                    pass
    return total if seen else None


def read_state(path):
    # (text, state): state is "ok", "gone" (no such file) or "denied" (any other refusal).
    try:
        with open(path, "r", errors="replace") as f:
            return f.read(), "ok"
    except FileNotFoundError:
        return None, "gone"
    except OSError:
        return None, "denied"


def group_of(rel):
    parts = [p for p in rel.split("/") if p and p != "."]
    if not parts:
        return "root cgroup (kernel threads)"
    if parts[0] == "init.scope":
        return "init.scope"
    if parts[0] == "system.slice":
        for p in parts[1:]:
            if p.endswith((".service", ".scope")):
                return "system.slice: " + p
        return "system.slice: (itself)"
    if parts[0] == "user.slice":
        for i, p in enumerate(parts):
            if re.fullmatch(r"session-[^/]+\.scope", p):
                return p
            if re.fullmatch(r"user@[^/]+\.service", p):
                sub = parts[i + 1] if i + 1 < len(parts) else ""
                if sub in ("session.slice", "app.slice", "background.slice"):
                    return "%s: %s" % (p, sub)
                return "%s: other" % p
        return "user.slice: other"
    return "other: " + parts[0]


def cgroup_mem():
    # One row per cgroup that has processes of its own.
    root = os.path.join(SYS, "fs", "cgroup")
    rows = []
    for dirpath, dirs, files in os.walk(root):
        dirs.sort()
        if "cgroup.procs" not in files:
            continue
        pids_in = [p for p in (read(os.path.join(dirpath, "cgroup.procs")) or "").split() if p.isdigit()]
        if not pids_in:
            continue
        stat = keyed(read(os.path.join(dirpath, "memory.stat")))
        pss = uss = 0
        readable = unread = 0
        for pid in pids_in:
            text, state = read_state(os.path.join(PROC, pid, "smaps_rollup"))
            if state == "gone":
                continue
            if state == "denied":
                unread += 1
                continue
            k = keyed(text)
            if "Pss" not in k:
                continue
            readable += 1
            pss += k["Pss"]
            uss += k.get("Private_Clean", 0) + k.get("Private_Dirty", 0)
        rel = os.path.relpath(dirpath, root)
        rows.append({
            "path": rel, "group": group_of(rel), "procs": len(pids_in),
            "cur": num(os.path.join(dirpath, "memory.current")),
            "anon": stat.get("anon"), "file": stat.get("file"),
            "shmem": stat.get("shmem"), "kernel": stat.get("kernel"),
            "swap": num(os.path.join(dirpath, "memory.swap.current")),
            "pss": pss, "uss": uss, "readable": readable, "unread": unread,
        })
    return rows


def interrupts():
    text = read(os.path.join(PROC, "interrupts"))
    if text is None:
        return None
    total = 0
    for line in text.splitlines()[1:]:
        parts = line.split()
        if not parts or not parts[0].endswith(":"):
            continue
        for tok in parts[1:]:
            if not tok.isdigit():
                break
            total += int(tok)
    return total


def cpuidle():
    out = {}
    base = os.path.join(SYS, "devices", "system", "cpu")
    for cpu in sorted(glob.glob(os.path.join(base, "cpu[0-9]*")), key=lambda p: int(re.sub(r"\D", "", os.path.basename(p)) or 0)):
        states = {}
        for sd in glob.glob(os.path.join(cpu, "cpuidle", "state[0-9]*")):
            idx = int(os.path.basename(sd)[5:])
            t = num(os.path.join(sd, "time"))
            if t is not None:
                states[idx] = ((read(os.path.join(sd, "name")) or "").strip() or "state%d" % idx, t)
        if states:
            out[os.path.basename(cpu)] = states
    return out


def image_ref():
    # The digest comes from rpm-ostree, which answers over D-Bus and would start rpm-ostreed if it
    # were stopped. So it is read only when that service is already running; otherwise it is not read.
    forced = os.environ.get("ARKA_MEASURE_IMAGE")
    if forced is not None:
        return forced or NA
    try:
        active = subprocess.run(["systemctl", "is-active", "--quiet", "rpm-ostreed"],
                                capture_output=True, timeout=20).returncode == 0
    except (OSError, subprocess.SubprocessError):
        return NA
    if not active:
        return "not read (would start a service)"
    try:
        import json
        r = subprocess.run(["rpm-ostree", "status", "--json"], capture_output=True, text=True, timeout=20)
        for d in json.loads(r.stdout).get("deployments", []):
            if d.get("booted"):
                return "%s %s" % (d.get("container-image-reference", ""),
                                  d.get("container-image-reference-digest", ""))
    except Exception:
        pass
    return NA


def kib(v):
    return NA if v is None else "%d" % (v // 1024)


def scrub(text):
    # --share: user and UID, host name and unit instance names out; the image digest stays.
    users = {os.environ.get("USER", ""), os.environ.get("LOGNAME", "")}
    for a, b in re.findall(r"user-(\d+)\.slice|user@(\d+)\.service", text):
        try:
            users.add(pwd.getpwuid(int(a or b)).pw_name)
        except (KeyError, ValueError):
            pass
    hosts = set()
    for h in ((read(os.path.join(PROC, "sys", "kernel", "hostname")) or "").strip(), socket.gethostname()):
        if h:
            hosts.add(h)
            hosts.add(h.split(".")[0])
    text = re.sub(r"user-\d+\.slice", "user-UID.slice", text)
    text = re.sub(r"user@\d+\.service", "user@UID.service", text)
    text = re.sub(r"@(?!UID\.)[^\s/]*?(?=\.(?:service|scope))", "@INSTANCE", text)
    for name, tag in [(n, "USER") for n in users] + [(n, "HOST") for n in hosts]:
        if len(name) >= 2 and name != "root":
            text = re.sub(r"(?<![A-Za-z0-9])%s(?![A-Za-z0-9])" % re.escape(name), tag, text)
    return text


def cgroup_cpu():
    root = os.path.join(SYS, "fs", "cgroup")
    out = {}
    for dirpath, _dirs, files in os.walk(root):
        if "cpu.stat" not in files:
            continue
        unit = os.path.basename(dirpath)
        if not unit.endswith((".service", ".scope")):
            continue
        usage = keyed(read(os.path.join(dirpath, "cpu.stat"))).get("usage_usec")
        if usage is not None:
            out[os.path.relpath(dirpath, root)] = usage
    return out


def pressure():
    out = {}
    for kind in ("cpu", "memory", "io"):
        text = read(os.path.join(PROC, "pressure", kind))
        if text is None:
            continue
        for line in text.splitlines():
            parts = line.split()
            if not parts:
                continue
            fields = dict(p.split("=", 1) for p in parts[1:] if "=" in p)
            out[(kind, parts[0])] = fields
    return out


def zram():
    out = {}
    names = ["orig_data_size", "compr_data_size", "mem_used_total", "mem_limit",
             "mem_used_max", "same_pages", "pages_compacted", "huge_pages"]
    for path in sorted(glob.glob(os.path.join(SYS, "block", "zram*", "mm_stat"))):
        vals = (read(path) or "").split()
        dev = os.path.basename(os.path.dirname(path))
        out[dev] = {n: int(v) for n, v in zip(names, vals) if v.isdigit()}
    return out


def rapl():
    out = {}
    base = os.path.join(SYS, "class", "powercap")
    for path in sorted(glob.glob(os.path.join(base, "intel-rapl*"))):
        e = num(os.path.join(path, "energy_uj"))
        if e is None:
            continue
        name = (read(os.path.join(path, "name")) or "").strip() or os.path.basename(path)
        out[os.path.basename(path) + " " + name] = (e, num(os.path.join(path, "max_energy_range_uj")))
    return out


def batteries():
    out = {}
    base = os.path.join(SYS, "class", "power_supply")
    devices = 0
    for path in sorted(glob.glob(os.path.join(base, "*"))):
        if (read(os.path.join(path, "type")) or "").strip() != "Battery":
            continue
        name = os.path.basename(path)
        if SHARE and not name.startswith(("BAT", "CMB")):
            # a Bluetooth keyboard or mouse battery is named after the device's MAC address
            devices += 1
            name = "DEVICE" if devices == 1 else "DEVICE %d" % devices
        out[name] = (num(os.path.join(path, "energy_now")),
                     (read(os.path.join(path, "status")) or "").strip())
    return out


def snapshot():
    procs = {}
    for pid in pids():
        info = process_info(pid)
        if info:
            procs[pid] = info
    return {
        "t": time.monotonic(),
        "forks": keyed(read(os.path.join(PROC, "stat"))).get("processes"),
        "cgroup": cgroup_cpu(),
        "procs": procs,
        "pressure": pressure(),
        "zram": zram(),
        "vmstat": keyed(read(os.path.join(PROC, "vmstat"))),
        "rapl": rapl(),
        "battery": batteries(),
        "mem": cgroup_mem(),
        "irq": interrupts(),
        "idle": cpuidle(),
    }


def delta_or_na(a, b):
    return NA if a is None or b is None else str(b - a)


def main():
    window = float(sys.argv[1])
    first = snapshot()
    time.sleep(window)
    last = snapshot()
    secs = last["t"] - first["t"]
    lines = ["ArkaOS baseline over a window" + (" (shared: user, host and instance names masked)" if SHARE else ""),
             "window asked: %s s, measured: %.2f s" % (sys.argv[1], secs), ""]

    lines.append("Process starts (forks)")
    lines.append("  " + delta_or_na(first["forks"], last["forks"]))

    lines += ["", "CPU time per unit, microseconds in the window (top 25, units that used any)"]
    rows = []
    for unit, usage in last["cgroup"].items():
        if unit in first["cgroup"]:
            d = usage - first["cgroup"][unit]
            if d > 0:
                rows.append((d, unit))
    if not last["cgroup"]:
        lines.append("  " + NA)
    elif not rows:
        lines.append("  none")
    for d, unit in sorted(rows, reverse=True)[:25]:
        lines.append("  %12d  %s" % (d, unit))

    lines += ["", "Wakeups per process (voluntary context switches in the window, top 20)"]
    wrows = []
    nowake = 0
    for pid, info in last["procs"].items():
        old = first["procs"].get(pid)
        if old and old["name"] == info["name"] and info["wake"] is not None and old["wake"] is not None:
            d = info["wake"] - old["wake"]
            if d > 0:
                wrows.append((d, pid, info["name"]))
        elif info["wake"] is None:
            nowake += 1
    if not any(i["wake"] is not None for i in last["procs"].values()):
        lines.append("  " + NA)
    elif not wrows:
        lines.append("  none")
    for d, pid, name in sorted(wrows, reverse=True)[:20]:
        lines.append("  %10d  %s (pid %s)" % (d, name, pid))
    if nowake:
        lines.append("  (%d processes could not be read)" % nowake)

    lines += ["", "Memory per process, PSS in kB at the end (top 30)"]
    prows = [(i["pss"], pid, i["name"]) for pid, i in last["procs"].items() if i["pss"] is not None]
    unread = sum(1 for i in last["procs"].values() if i["pss"] is None)
    if not prows:
        lines.append("  " + NA + " (smaps_rollup is readable for your own processes; run as root for all)")
    for pss, pid, name in sorted(prows, reverse=True)[:30]:
        lines.append("  %10d  %s (pid %s)" % (pss, name, pid))
    if unread:
        lines.append("  (%d processes could not be read)" % unread)

    lines += ["", "Wakeups per process, nr_wakeups from /proc/PID/sched (change in the window, top 20)"]
    nrows = []
    for pid, info in last["procs"].items():
        old = first["procs"].get(pid)
        if old and old["name"] == info["name"] and info["nrw"] is not None and old["nrw"] is not None:
            d = info["nrw"] - old["nrw"]
            if d > 0:
                nrows.append((d, pid, info["name"]))
    if not any(i["nrw"] is not None for i in last["procs"].values()):
        lines.append("  " + NA + " (the kernel counts it only with scheduler statistics on)")
    elif not nrows:
        lines.append("  none")
    for d, pid, name in sorted(nrows, reverse=True)[:20]:
        lines.append("  %10d  %s (pid %s)" % (d, name, pid))

    lines += ["", "Interrupts, all CPUs (change in /proc/interrupts total in the window)"]
    if first["irq"] is None or last["irq"] is None:
        lines.append("  " + NA)
    else:
        d = last["irq"] - first["irq"]
        lines.append("  %d" % d + ("  (%.1f per second)" % (d / secs) if secs >= 1 else ""))

    lines += ["", "Idle time in the deepest cpuidle state (share of idle residency in the window)"]
    if not last["idle"]:
        lines.append("  " + NA)
    shares = []
    for cpu, states in last["idle"].items():
        old = first["idle"].get(cpu, {})
        deep = max(states)
        total = sum(t - old.get(i, ("", 0))[1] for i, (_n, t) in states.items())
        dd = states[deep][1] - old.get(deep, ("", 0))[1]
        if cpu not in first["idle"] or total <= 0:
            lines.append("  %-6s %-10s no idle time in the window" % (cpu, states[deep][0]))
            continue
        shares.append(100.0 * dd / total)
        lines.append("  %-6s %-10s %5.1f %%" % (cpu, states[deep][0], shares[-1]))
    if shares:
        lines.append("  average %.1f %% over %d CPUs" % (sum(shares) / len(shares), len(shares)))

    mem = last["mem"]
    lines += ["", "Memory per cgroup with processes, KiB at the end (top 40 by memory.current)",
              "  cur=memory.current; PSS/USS are summed over the processes in cgroup.procs",
              "  %10s %10s %10s %10s %10s %9s %10s %10s %5s  %s" % (
                  "cur", "anon", "file", "shmem", "kernel", "swap", "PSS", "USS", "procs", "cgroup")]

    def pss_cell(r, key):
        if r["readable"] == 0 and r["unread"] > 0:
            return NOREAD
        return "%d%s" % (r[key], "*" if r["unread"] else "")

    if not mem:
        lines.append("  " + NA)
    for r in sorted(mem, key=lambda r: r["cur"] or 0, reverse=True)[:40]:
        lines.append("  %10s %10s %10s %10s %10s %9s %10s %10s %5d  %s" % (
            kib(r["cur"]), kib(r["anon"]), kib(r["file"]), kib(r["shmem"]), kib(r["kernel"]),
            kib(r["swap"]), pss_cell(r, "pss"), pss_cell(r, "uss"), r["procs"], r["path"]))

    groups = {}
    for r in mem:
        g = groups.setdefault(r["group"], {"procs": 0, "pss": 0, "uss": 0, "readable": 0, "unread": 0})
        g["procs"] += r["procs"]
        g["pss"] += r["pss"]
        g["uss"] += r["uss"]
        g["readable"] += r["readable"]
        g["unread"] += r["unread"]
        for k in ("cur", "anon", "file", "shmem", "kernel", "swap"):
            if r[k] is not None:
                g[k] = g.get(k, 0) + r[k]
    lines += ["", "Memory rolled up by group, KiB at the end",
              "  %10s %10s %10s %10s %10s %9s %10s %10s %5s  %s" % (
                  "cur", "anon", "file", "shmem", "kernel", "swap", "PSS", "USS", "procs", "group")]
    if not groups:
        lines.append("  " + NA)
    for name, g in sorted(groups.items(), key=lambda kv: kv[1].get("cur", 0), reverse=True):
        lines.append("  %10s %10s %10s %10s %10s %9s %10s %10s %5d  %s" % (
            kib(g.get("cur")), kib(g.get("anon")), kib(g.get("file")), kib(g.get("shmem")),
            kib(g.get("kernel")), kib(g.get("swap")), pss_cell(g, "pss"), pss_cell(g, "uss"),
            g["procs"], name))
    if any(g["unread"] for g in groups.values()):
        lines.append("  * the sum leaves out processes whose smaps_rollup is not readable; run as root for all")
    tot_pss = sum(g["pss"] for g in groups.values())
    tot_unread = sum(g["unread"] for g in groups.values())
    meminfo = keyed(read(os.path.join(PROC, "meminfo")))
    lines.append("")
    lines.append("  Summed PSS of readable processes: %d KiB (%d process(es) not readable)" % (tot_pss, tot_unread))
    if "MemTotal" in meminfo and "MemAvailable" in meminfo:
        lines.append("  MemTotal - MemAvailable: %d KiB (includes page cache and kernel memory that PSS does not)" % (
            meminfo["MemTotal"] - meminfo["MemAvailable"]))
    else:
        lines.append("  MemTotal - MemAvailable: " + NA)

    lines += ["", "Watched programs (all processes of that name, summed)"]
    for key in WATCHED:
        names = [pid for pid, i in last["procs"].items() if i["name"][:15] == key]
        if not names:
            lines.append("  %-16s not running" % key)
            continue
        pss = [last["procs"][p]["pss"] for p in names if last["procs"][p]["pss"] is not None]
        wk = 0
        wk_ok = False
        for p in names:
            old = first["procs"].get(p)
            new = last["procs"][p]
            if old and old["wake"] is not None and new["wake"] is not None:
                wk += new["wake"] - old["wake"]
                wk_ok = True
        lines.append("  %-16s %d process(es), PSS %s, wakeups %s" % (
            key, len(names), ("%d kB" % sum(pss)) if pss else NA, wk if wk_ok else NA))

    lines += ["", "Pressure (average at the end, and stall time added in the window)"]
    if not last["pressure"]:
        lines.append("  " + NA)
    for (kind, level), f in sorted(last["pressure"].items()):
        old = first["pressure"].get((kind, level), {})
        added = ""
        if "total" in f and "total" in old:
            added = ", +%d us" % (int(f["total"]) - int(old["total"]))
        lines.append("  %-6s %-5s avg10=%s avg60=%s avg300=%s%s" % (
            kind, level, f.get("avg10", "?"), f.get("avg60", "?"), f.get("avg300", "?"), added))

    lines += ["", "zram mm_stat (value at the end, change in the window)"]
    if not last["zram"]:
        lines.append("  " + NA)
    for dev, vals in last["zram"].items():
        for n, v in vals.items():
            old = first["zram"].get(dev, {}).get(n)
            lines.append("  %-6s %-16s %14d  (%+d)" % (dev, n, v, v - old if old is not None else 0))

    lines += ["", "Swap and page faults (change in the window)"]
    for key in ("pswpin", "pswpout", "pgmajfault"):
        lines.append("  %-12s %s" % (key, delta_or_na(first["vmstat"].get(key), last["vmstat"].get(key))))

    lines += ["", "RAPL energy"]
    if not last["rapl"]:
        lines.append("  " + NA)
    for key, (e1, rng) in last["rapl"].items():
        e0 = first["rapl"].get(key, (None, None))[0]
        if e0 is None:
            lines.append("  %s: %s" % (key, NA))
            continue
        d = e1 - e0
        if d < 0 and rng:
            d += rng
        watts = "%.2f W average" % (d / 1e6 / secs) if secs >= 1 else "average needs a window of 1 s or more"
        lines.append("  %s: %d uJ in the window, %s" % (key, d, watts))

    lines += ["", "Battery energy_now"]
    if not last["battery"]:
        lines.append("  " + NA)
    for name, (e1, status) in last["battery"].items():
        e0 = first["battery"].get(name, (None, ""))[0]
        if e1 is None:
            lines.append("  %s: %s (status %s)" % (name, NA, status or "unknown"))
        else:
            lines.append("  %s: %d uWh now, change %s uWh (status %s)" % (
                name, e1, delta_or_na(e0, e1), status or "unknown"))

    lines.insert(2, "image: " + image_ref())
    text = "\n".join(lines)
    print(scrub(text) if SHARE else text)


main()
PY
fi

# A JSON string, or null when empty.
js() {
    if [ -z "${1-}" ]; then printf 'null'; return; fi
    local s=$1
    s=${s//\\/\\\\}
    s=${s//\"/\\\"}
    s=${s//$'\t'/\\t}
    s=${s//$'\r'/}
    s=${s//$'\n'/\\n}
    s=$(printf '%s' "$s" | tr -d '\000-\010\013\014\016-\037')
    printf '"%s"' "$s"
}

# A JSON number, or null when not a number.
jn() {
    case "${1-}" in ''|*[!0-9.]*|*.*.*) printf 'null' ;; *) printf '%s' "$1" ;; esac
}

# Lines of stdin as a JSON array of strings.
jlines() {
    local first=1 line
    printf '['
    while IFS= read -r line; do
        [ -n "$line" ] || continue
        [ $first = 1 ] || printf ','
        first=0
        js "$line"
    done
    printf ']'
}

has() { command -v "$1" >/dev/null 2>&1; }

os_field() {
    sed -n "s/^$1=//p" /etc/os-release 2>/dev/null | head -1 | tr -d '"'
}

meminfo_kb() {
    awk -v k="$1:" '$1 == k { print $2; exit }' /proc/meminfo 2>/dev/null
}

battery() {
    local dir first=1 v
    printf '['
    for dir in /sys/class/power_supply/*; do
        if [ ! -r "$dir/type" ] || [ "$(cat "$dir/type" 2>/dev/null)" != Battery ]; then continue; fi
        [ $first = 1 ] || printf ','
        first=0
        printf '{"name":%s' "$(js "${dir##*/}")"
        printf ',"status":%s' "$(js "$(cat "$dir/status" 2>/dev/null)")"
        for v in energy_now energy_full energy_full_design power_now charge_now charge_full current_now voltage_now capacity; do
            printf ',"%s":%s' "$v" "$(jn "$(cat "$dir/$v" 2>/dev/null)")"
        done
        printf '}'
    done
    printf ']'
}

STARTED=$(date -u +%Y-%m-%dT%H:%M:%SZ)
sleep "$IDLE"

ANALYZE_TIME=""
BLAME=""
if has systemd-analyze; then
    ANALYZE_TIME=$(timeout 20 systemd-analyze time 2>/dev/null | head -3)
    BLAME=$(timeout 20 systemd-analyze blame --no-pager 2>/dev/null | head -15 | sed 's/^ *//')
fi

TOP_RSS=$(ps -eo rss=,comm= --sort=-rss 2>/dev/null | head -15 | awk '{ printf "%s kB %s\n", $1, $2 }')
PROCS=$(find /proc -maxdepth 1 -name '[0-9]*' -type d 2>/dev/null | wc -l)

SYS_ENABLED=""
USER_ENABLED=""
SYS_RUNNING=""
USER_RUNNING=""
if has systemctl; then
    SYS_ENABLED=$(timeout 20 systemctl list-unit-files --type=service --state=enabled --no-legend --no-pager 2>/dev/null | awk '{print $1}')
    USER_ENABLED=$(timeout 20 systemctl --user list-unit-files --type=service --state=enabled --no-legend --no-pager 2>/dev/null | awk '{print $1}')
    SYS_RUNNING=$(timeout 20 systemctl list-units --type=service --state=running --no-legend --no-pager --plain 2>/dev/null | awk '{print $1}')
    USER_RUNNING=$(timeout 20 systemctl --user list-units --type=service --state=running --no-legend --no-pager --plain 2>/dev/null | awk '{print $1}')
fi

VIRT=""
has systemd-detect-virt && VIRT=$(systemd-detect-virt 2>/dev/null)
# The booted image and its digest from rpm-ostree, which answers without root. When it cannot,
# this is null: then write the image and commit down by hand (docs/PERFORMANCE.md).
IMAGE=""
if has rpm-ostree && has python3; then
    IMAGE=$(timeout 20 rpm-ostree status --json 2>/dev/null | python3 -I -c '
import json, sys
try:
    for d in json.load(sys.stdin).get("deployments", []):
        if d.get("booted"):
            print(d.get("container-image-reference", ""), d.get("container-image-reference-digest", ""))
            break
except Exception:
    pass
' 2>/dev/null)
fi

{
    printf '{'
    printf '"measured_at":%s' "$(js "$STARTED")"
    printf ',"idle_seconds":%s' "$IDLE"
    printf ',"note":%s' "$(js "$NOTE")"
    printf ',"os":{"pretty_name":%s,"version_id":%s,"image_version":%s}' \
        "$(js "$(os_field PRETTY_NAME)")" "$(js "$(os_field VERSION_ID)")" "$(js "$(os_field IMAGE_VERSION)")"
    printf ',"booted_image":%s' "$(js "$IMAGE")"
    printf ',"virtualization":%s' "$(js "$VIRT")"
    printf ',"kernel":%s' "$(js "$(uname -r)")"
    printf ',"cpu_count":%s' "$(jn "$(nproc 2>/dev/null)")"
    printf ',"boot":{"systemd_analyze_time":%s,"blame_top15":%s}' "$(js "$ANALYZE_TIME")" "$(printf '%s\n' "$BLAME" | jlines)"
    printf ',"memory_kb":{"total":%s,"free":%s,"available":%s,"buffers":%s,"cached":%s,"shmem":%s,"swap_total":%s,"swap_free":%s}' \
        "$(jn "$(meminfo_kb MemTotal)")" "$(jn "$(meminfo_kb MemFree)")" "$(jn "$(meminfo_kb MemAvailable)")" \
        "$(jn "$(meminfo_kb Buffers)")" "$(jn "$(meminfo_kb Cached)")" "$(jn "$(meminfo_kb Shmem)")" \
        "$(jn "$(meminfo_kb SwapTotal)")" "$(jn "$(meminfo_kb SwapFree)")"
    printf ',"top15_rss":%s' "$(printf '%s\n' "$TOP_RSS" | jlines)"
    printf ',"process_count":%s' "$(jn "$PROCS")"
    printf ',"services":{"system_enabled":%s,"user_enabled":%s,"system_running":%s,"user_running":%s}' \
        "$(printf '%s\n' "$SYS_ENABLED" | jlines)" "$(printf '%s\n' "$USER_ENABLED" | jlines)" \
        "$(printf '%s\n' "$SYS_RUNNING" | jlines)" "$(printf '%s\n' "$USER_RUNNING" | jlines)"
    printf ',"battery":%s' "$(battery)"
    printf '}\n'
}
