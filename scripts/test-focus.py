#!/usr/bin/env python3
"""Check the arka-focus KWin script, offline.

    python3 -I scripts/test-focus.py

The script tells arka-priority which window is in front. These tests read the package files and run the
script's real logic against a pretend KWin (needs node, skipped without it).
"""
import json
import shutil
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PKG = ROOT / "kwin-scripts" / "arka-focus"
MAIN_JS = PKG / "contents" / "code" / "main.js"
NODE = shutil.which("node") or shutil.which("nodejs")


class Package(unittest.TestCase):
    def test_it_is_an_enabled_by_default_kwin_script_named_after_its_folder(self):
        meta = json.loads((PKG / "metadata.json").read_text())
        self.assertEqual(meta["KPackageStructure"], "KWin/Script")
        self.assertEqual(meta["KPlugin"]["Id"], PKG.name)
        self.assertIs(meta["KPlugin"].get("EnabledByDefault"), True)
        self.assertTrue((PKG / "contents" / meta["X-Plasma-MainScript"]).is_file())

    def test_it_calls_the_priority_service(self):
        js = MAIN_JS.read_text()
        for part in ('"org.arka.Priority"', '"/org/arka/Priority"', '"Focused"', "windowActivated"):
            self.assertIn(part, js)


@unittest.skipUnless(NODE, "node is not installed")
class Logic(unittest.TestCase):
    HARNESS = r"""
const fs = require('fs');
const calls = [];
let handler = null;
global.callDBus = (...a) => calls.push(a);
global.workspace = {
  activeWindow: JSON.parse(process.argv[2]),
  windowActivated: { connect: f => { handler = f; } },
};
eval(fs.readFileSync(process.argv[1], 'utf8'));
for (const w of JSON.parse(process.argv[3])) handler(w);
console.log(JSON.stringify(calls));
"""

    def run_script(self, active, events):
        out = subprocess.run(
            [NODE, "-e", self.HARNESS, str(MAIN_JS), json.dumps(active), json.dumps(events)],
            capture_output=True, text=True, check=True,
        ).stdout
        return json.loads(out)

    def test_each_activated_window_sends_its_pid(self):
        calls = self.run_script(None, [{"pid": 10}, {"pid": 20}])
        self.assertEqual(calls, [
            ["org.arka.Priority", "/org/arka/Priority", "org.arka.Priority", "Focused", 10],
            ["org.arka.Priority", "/org/arka/Priority", "org.arka.Priority", "Focused", 20],
        ])

    def test_no_window_or_no_pid_sends_nothing(self):
        self.assertEqual(self.run_script(None, [None, {"pid": 0}, {"pid": -1}, {}]), [])

    def test_the_window_already_in_front_at_load_is_announced(self):
        self.assertEqual(len(self.run_script({"pid": 5}, [])), 1)


if __name__ == "__main__":
    unittest.main()
