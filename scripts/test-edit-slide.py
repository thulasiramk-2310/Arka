#!/usr/bin/env python3
"""The edit window's details panel slides in and out; the picture area must give up room on the SAME spring, so no
frame shows an empty strip between them.

Runs the real arka-edit offscreen with ARKA_EDIT_SLIDE_DIR: it toggles the panel, saves the window every 16 ms
(60 Hz) as a picture and logs where the picture area ends. This test then finds the panel's left edge in every
picture (the first column of its colour, scanning in from the right on a row above any content) and checks it is
within 2 px (a 1 px hairline plus rounding) of where the picture area ends: a strip wider than that fails.

Needs a built arka-edit: ARKA_EDIT=/path/to/arka-edit python3 scripts/test-edit-slide.py   (skipped without)
Needs Pillow. Uses a throw-away HOME, so it never touches the real settings."""
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from PIL import Image

EDIT = os.environ.get("ARKA_EDIT", "")
PANEL_DARK = (0x23, 0x27, 0x2E)


def run(open_at_start):
    home = Path(tempfile.mkdtemp(prefix="slide-home-"))
    out = Path(tempfile.mkdtemp(prefix="slide-out-"))
    (home / ".config" / "arkaos").mkdir(parents=True)
    (home / ".config" / "arkaos" / "arka-edit.conf").write_text("[General]\ninspector=%s\n" % ("true" if open_at_start else "false"))
    pic = home / "p.png"
    Image.new("RGB", (400, 300), (90, 120, 200)).save(pic)
    env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home / ".config"), QT_QPA_PLATFORM="offscreen",
               ARKA_EDIT_SLIDE_DIR=str(out))
    subprocess.run([EDIT, "crop", str(pic)], env=env, timeout=60, capture_output=True)
    frames = []
    for line in (out / "frames.txt").read_text().splitlines():
        n, edge, width = line.split(); n = int(n); edge = float(edge)
        frames.append((n, edge, Image.open(out / ("f%03d.png" % n)).convert("RGB")))
    shutil.rmtree(home); 
    return frames, out


def panel_left(img, y=3):
    w = img.width
    x = w
    while x > 0 and all(abs(a - b) <= 2 for a, b in zip(img.getpixel((x - 1, y)), PANEL_DARK)):
        x -= 1
    return x


@unittest.skipUnless(EDIT and Path(EDIT).is_file(), "set ARKA_EDIT to a built arka-edit")
class Slide(unittest.TestCase):
    def check(self, open_at_start):
        frames, out = run(open_at_start)
        try:
            self.assertGreaterEqual(len(frames), 50)
            edges = [e for _, e, _ in frames]
            moving = [i for i in range(1, len(edges)) if edges[i] != edges[i - 1]]
            self.assertGreater(len(moving), 8, "the picture area moved over several frames: %s" % edges)
            worst = 0
            for n, edge, img in frames:
                gap = abs(panel_left(img) - edge)
                worst = max(worst, gap)
                self.assertLessEqual(gap, 2, "frame %d: picture area ends at %d, panel starts at %d" % (n, edge, panel_left(img)))
            print("  %s: %d frames, %d moving, worst gap %d px" % ("closing" if open_at_start else "opening", len(frames), len(moving), worst))
        finally:
            shutil.rmtree(out, ignore_errors=True)

    def test_closing_has_no_gap(self):
        self.check(True)

    def test_opening_has_no_gap(self):
        self.check(False)


if __name__ == "__main__":
    unittest.main(verbosity=2)
