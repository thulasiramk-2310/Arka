#!/usr/bin/env python3
"""The sign-in theme carries its own copy of the shared spring (so it never depends on an installed module).
The copy must stay byte-identical to arka-motion. Run: python3 scripts/test-motion-copies.py"""
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
pairs = [("arka-motion", "sddm-theme-arkaos/motion")]
bad = []
for src, copy in pairs:
    for name in ("Motion.js", "Spring.qml"):
        a, b = ROOT / src / name, ROOT / copy / name
        if not b.is_file():
            bad.append(f"{copy}/{name} is missing")
        elif a.read_bytes() != b.read_bytes():
            bad.append(f"{copy}/{name} differs from {src}/{name}")
main = (ROOT / "sddm-theme-arkaos/Main.qml").read_text()
if "import org.arka" in main:
    bad.append("the sign-in theme imports a system module")
if bad:
    print("FAIL:\n  " + "\n  ".join(bad)); sys.exit(1)
print("ok: the sign-in theme's spring copy is identical to", pairs[0][0])
