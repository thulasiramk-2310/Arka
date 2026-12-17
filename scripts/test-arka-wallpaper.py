#!/usr/bin/env python3
"""Tests for arka-wallpaper: coordinates from the time zone, and the Plasma
scripts it would send (dry-run only, nothing touches D-Bus)."""
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(os.path.dirname(HERE), "arka-wallpaper")
ZONEINFO = "/usr/share/zoneinfo"
FAILS = []


# A stand-in for KDE's kreadconfig6, so the test does not depend on KDE being installed (CI runners lack it).
# It reads one key from an INI file: kreadconfig6 --file F --group G --key K.
FAKEBIN = tempfile.mkdtemp()
with open(os.path.join(FAKEBIN, "kreadconfig6"), "w") as _f:
    _f.write("""#!/bin/sh
while [ $# -gt 0 ]; do case "$1" in --file) f=$2; shift 2;; --group) g=$2; shift 2;; --key) k=$2; shift 2;; *) shift;; esac; done
[ -f "$f" ] || exit 0
awk -v g="[$g]" -v k="$k" '$0==g{s=1;next} /^\\[/{s=0} s && index($0,k"=")==1{print substr($0,length(k)+2); exit}' "$f"
""")
os.chmod(os.path.join(FAKEBIN, "kreadconfig6"), 0o755)


def run(args, env_extra=None, home=None):
    env = dict(os.environ)
    env["PATH"] = FAKEBIN + os.pathsep + env.get("PATH", "")
    env.pop("ARKA_TZ", None)
    env["ARKA_ZONEINFO"] = ZONEINFO
    env["HOME"] = home or tempfile.mkdtemp()
    env.update(env_extra or {})
    p = subprocess.run(["bash", SCRIPT] + args, env=env, capture_output=True, text=True, timeout=60)
    return p.returncode, p.stdout, p.stderr


def check(name, cond, detail=""):
    print(("ok   " if cond else "FAIL ") + name + ("" if cond else "  " + detail))
    if not cond:
        FAILS.append(name)


def coords(zone, **env):
    rc, out, _ = run(["coords"], dict(ARKA_TZ=zone, **env))
    return rc, out.strip()


for f in ("zone1970.tab", "zone.tab", "tzdata.zi"):
    if not os.path.exists(os.path.join(ZONEINFO, f)):
        print("missing", f, "in", ZONEINFO)
        sys.exit(1)

expect = {
    "Asia/Kolkata": "22.53 88.37",
    "Europe/Berlin": "52.50 13.37",
    "America/Argentina/Buenos_Aires": "-34.60 -58.45",
    "America/New_York": "40.71 -74.01",
    "Asia/Calcutta": "22.53 88.37",
}
for zone, want in expect.items():
    rc, out = coords(zone)
    check("coords " + zone, rc == 0 and out == want, f"rc={rc} out={out!r} want={want!r}")

for zone in ("UTC", "Etc/UTC", "Etc/GMT+5", "Nowhere/Land", "../etc/passwd"):
    rc, out = coords(zone)
    check("coords " + zone + " fails", rc == 1 and out == "", f"rc={rc} out={out!r}")

for loc in ("de_DE.UTF-8", "fr_FR.UTF-8"):
    rc, out = coords("Europe/Berlin", LC_ALL=loc, LANG=loc)
    check("dot decimals under " + loc, rc == 0 and out == "52.50 13.37", out)

# Fake zoneinfo: seconds form and an alias, independent of the host tzdata.
with tempfile.TemporaryDirectory() as zi:
    with open(os.path.join(zi, "zone1970.tab"), "w") as f:
        f.write("# test\nXX,YY\t+404251-0740023\tTest/Real\tx\n")
    with open(os.path.join(zi, "tzdata.zi"), "w") as f:
        f.write("L Test/Real Test/Alias\n")
    for z in ("Test/Real", "Test/Alias"):
        rc, out = coords(z, ARKA_ZONEINFO=zi)
        check("fake zoneinfo " + z, rc == 0 and out == "40.71 -74.01", out)

# Dry-run scripts.
with tempfile.TemporaryDirectory() as home:
    rc, js, _ = run(["--print-js", "apply", "green", "dark"], dict(ARKA_TZ="Asia/Kolkata"), home)
    # Plugin present (a temp dir stands in for it): the dynamic script.
    with tempfile.TemporaryDirectory() as plug:
        pe = dict(ARKA_TZ="Asia/Kolkata", ARKA_WALLPAPER_PLUGIN_DIR=plug)
        rc, js, _ = run(["--print-js", "apply", "green", "dark"], pe, home)
        check("plugin present: sets the dynamic plugin", rc == 0 and "d.wallpaperPlugin='com.github.zzag.dynamic'" in js, js)
        check("plugin present: coordinates and AutoDetect off", "'ManualLatitude',22.53" in js and "'ManualLongitude',88.37" in js and "'AutoDetectLocation',false" in js, js)
        check("plugin present: no plain image set", "d.wallpaperPlugin='org.kde.image'" not in js, js)
        check("apply js has ownership guard", "/usr/share/arka/wallpapers/default" in js and "ArkaOS-Dark" in js and "var force=0" in js, js)
        check("apply js single quotes only", '"' not in js.strip(), js)
        # Non-force: an already dynamic desktop is left alone (fix: hand-set location kept).
        check("non-force: already-dynamic branch leaves desktop", "else if(p==='com.github.zzag.dynamic'){d.currentConfigGroup=['Wallpaper','com.github.zzag.dynamic','General'];" in js and "mine=false;}}" in js, js)
        guard, _, rest = js.partition("if(mine){")
        check("non-force: Manual*/AutoDetect written only under if(mine)", "writeConfig" not in guard and "ManualLatitude" in rest, js)
        rc, jsf, _ = run(["--print-js", "apply", "--force", "green", "dark"], pe, home)
        check("force: replaces every desktop", "var force=1" in jsf and "d.wallpaperPlugin='com.github.zzag.dynamic'" in jsf, jsf)
    # With a stamp, a non-force apply writes the stamp's coordinates; --force the fresh ones.
    with tempfile.TemporaryDirectory() as plug, tempfile.TemporaryDirectory() as h2:
        os.makedirs(os.path.join(h2, ".config"))
        with open(os.path.join(h2, ".config/arkaoswallpaperrc"), "w") as f:
            f.write("[Location]\nLatitude=10.00\nLongitude=20.00\n")
        pe = dict(ARKA_TZ="Asia/Kolkata", ARKA_WALLPAPER_PLUGIN_DIR=plug)
        rc, js, _ = run(["--print-js", "apply", "green", "dark"], pe, h2)
        check("stamp: non-force apply writes stamp coordinates", "'ManualLatitude',10.00" in js and "'ManualLongitude',20.00" in js and "22.53" not in js, js)
        rc, js, _ = run(["--print-js", "apply", "--force", "green", "dark"], pe, h2)
        check("stamp: force writes fresh coordinates", "'ManualLatitude',22.53" in js, js)
    # Plugin absent: plain image fallback.
    rc, js, _ = run(["--print-js", "apply", "green", "dark"], dict(ARKA_TZ="Asia/Kolkata", ARKA_WALLPAPER_PLUGIN_DIR="/nonexistent/plugin"), home)
    check("plugin absent: plain image default-dark.png", rc == 0 and "d.wallpaperPlugin='org.kde.image'" in js and "file:///usr/share/arka/wallpapers/default-dark.png" in js and "d.wallpaperPlugin='com.github.zzag.dynamic'" not in js, js)
    check("dry-run wrote no stamp", not os.path.exists(os.path.join(home, ".config/arkaoswallpaperrc")))

    rc, js, _ = run(["--print-js", "apply", "blue", "light"], home=home)
    check("blue js uses blue png", "default-light-blue.png" in js and "org.kde.image" in js, js)

    rc, js, _ = run(["--print-js", "apply", "--force", "blue", "dark"], home=home)
    check("force js sets force=1", "var force=1" in js, js)

    # A wallpaper the user picked: non-force apply does nothing, force bypasses.
    os.makedirs(os.path.join(home, ".config/arkaos"))
    with open(os.path.join(home, ".config/arkaos/wallpaper"), "w") as f:
        f.write("/home/u/Pictures/mine.png\n")
    rc, js, _ = run(["--print-js", "apply", "blue", "dark"], home=home)
    check("custom wallpaper: apply prints nothing", rc == 0 and js == "", repr(js))
    rc, js, _ = run(["--print-js", "apply", "--force", "blue", "dark"], home=home)
    check("custom wallpaper: --force still applies", rc == 0 and "default-dark-blue.png" in js, js)
    with open(os.path.join(home, ".config/arkaos/wallpaper"), "w") as f:
        f.write("/usr/share/arka/wallpapers/default-dark.png\n")
    rc, js, _ = run(["--print-js", "apply", "blue", "dark"], home=home)
    check("default wallpaper in file: apply proceeds", rc == 0 and "default-dark-blue.png" in js, js)

    # Peaks picked by hand in Settings: recorded as "peaks", kept when the look or accent changes.
    with open(os.path.join(home, ".config/arkaos/wallpaper"), "w") as f:
        f.write("peaks")
    rc, js, _ = run(["--print-js", "apply", "blue", "dark"], home=home)
    check("peaks picked by hand: apply prints nothing", rc == 0 and js == "", repr(js))

    # The place for the login screen: a QML object with two numbers, and no file without a place.
    place = os.path.join(home, "Place.qml")
    rc, _, _ = run(["login-place", place], dict(ARKA_TZ="Asia/Kolkata"), home)
    with open(place) as f:
        text = f.read()
    check("login-place writes the zone's coordinates", rc == 0 and "real lat: 22.53" in text and "real lon: 88.37" in text, text)
    check("login-place is readable by the login screen", os.stat(place).st_mode & 0o777 == 0o644, oct(os.stat(place).st_mode))
    # The system service that runs it has no HOME.
    os.remove(place)
    r = subprocess.run(["env", "-i", "PATH=/usr/bin:/bin", "ARKA_TZ=Asia/Kolkata", "ARKA_ZONEINFO=" + ZONEINFO, SCRIPT, "login-place", place], capture_output=True, text=True)
    check("login-place works without a home folder", r.returncode == 0 and os.path.exists(place), r.stderr)
    run(["login-place", place], dict(ARKA_TZ="UTC"), home)
    check("login-place removes the file when there is no place", not os.path.exists(place))

    rc, js, _ = run(["--print-js", "location"], dict(ARKA_TZ="Asia/Kolkata"), home)
    check("location js has AutoDetect skip", "String(d.readConfig('AutoDetectLocation'))==='true'" in js, js)
    check("location js has 0.005 comparison", "<0.005" in js and "ManualLatitude',22.53" in js, js)
    check("location js: no stamp uses unmatchable values", "-(1000)" in js, js)
    rc, js, _ = run(["location"], dict(ARKA_TZ="Asia/Kolkata", ARKA_WALLPAPER_DRY_RUN="1"), home)
    check("env dry-run works for location", rc == 0 and "writeConfig" in js, js)
    rc, js, _ = run(["--print-js", "location"], dict(ARKA_TZ="UTC"), home)
    check("location with UTC does nothing", rc == 0 and js == "", repr(js))

for args in (["apply"], ["apply", "red", "dark"], ["apply", "green", "dim"], ["bogus"], []):
    rc, _, err = run(args)
    check("usage error " + " ".join(args), rc == 2 and "usage" in err, f"rc={rc}")

print("FAILED: " + ", ".join(FAILS) if FAILS else "all passed")
sys.exit(1 if FAILS else 0)
