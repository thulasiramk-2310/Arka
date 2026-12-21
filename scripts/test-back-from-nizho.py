"""arka-back-from-nizho with a fake HOME: files come back byte-identical, nothing is lost, a second run does nothing."""
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parent.parent / "arka-back-from-nizho"


def tree(root):
    out = {}
    for p in sorted(Path(root).rglob("*")):
        if p.is_file():
            out[str(p.relative_to(root))] = (hashlib.sha256(p.read_bytes()).hexdigest(), p.stat().st_mode)
    return out


def digest_only(t):
    return {k: v[0] for k, v in t.items()}


FIRST = "config-20261220T100000Z"
SECOND = "config-20261221T100000Z"
STEPS = ["stop", "reset-failed", "start", "wait", "apply", "reconfigure"]


class BackTest(unittest.TestCase):
    def make_home(self, tmp, folder=FIRST, link=True, done_names=True):
        home = Path(tmp) / "home"
        cfg = home / ".config"
        nizho = home / ".local/share/nizho/from-arkaos"
        saved = nizho / folder
        (cfg / "crystal-dock").mkdir(parents=True)
        (cfg / "autostart").mkdir()
        (saved / "crystal-dock").mkdir(parents=True)
        (saved / "autostart").mkdir()
        # Nizho-era files now in ~/.config
        (cfg / "kdeglobals").write_text("nizho kdeglobals\n")
        (cfg / "plasmashellrc").write_text("nizho plasmashellrc\n")
        (cfg / "crystal-dock/panel_1.conf").write_text("nizho dock\n")
        (cfg / "arka-look").write_text("dark\n")
        (cfg / "unrelated.conf").write_text("keep me\n")
        (home / "Documents").mkdir()
        (home / "Documents/a.txt").write_text("my document\n")
        # Saved ArkaOS versions
        (saved / "kdeglobals").write_text("arka kdeglobals\n")
        (saved / "kwinrc").write_text("arka kwinrc\n")
        (saved / "crystal-dock/panel_1.conf").write_text("arka dock\n")
        (saved / "autostart/arka-dock.desktop").write_text("[Desktop Entry]\n")
        (saved / "plasmashellrc").symlink_to("/etc/passwd")  # a link is never copied
        if link:
            (nizho / "config-latest").symlink_to(folder)
        if done_names:
            (nizho / "session.done").write_text(folder + "\n")
        return home

    def add_round(self, home, folder=SECOND):
        nizho = home / ".local/share/nizho/from-arkaos"
        saved = nizho / folder
        saved.mkdir()
        (saved / "kdeglobals").write_text("arka kdeglobals round two\n")
        (nizho / "config-latest").unlink()
        (nizho / "config-latest").symlink_to(folder)
        (nizho / "session.done").write_text(folder + "\n")

    def run_helper(self, home, log):
        tmp = Path(home).parent
        env = {"PATH": "/usr/bin:/bin", "HOME": str(home)}
        for var, name in (("ARKA_PLASMA_STOP", "stop"), ("ARKA_PLASMA_RESET", "reset-failed"), ("ARKA_PLASMA_START", "start"),
                          ("ARKA_PLASMA_WAIT", "wait"), ("ARKA_KWIN_RECONFIGURE", "reconfigure")):
            hook = tmp / ("hook-" + name)
            hook.write_text('#!/bin/sh\necho "%s" >> "%s"\n' % (name, log))
            hook.chmod(0o755)
            env[var] = str(hook)
        stub = tmp / "apply"
        stub.write_text('#!/bin/sh\necho "apply" >> "%s"\necho "look $*" >> "%s.look"\n' % (log, log))
        stub.chmod(0o755)
        env["ARKA_APPLY_LOOK"] = str(stub)
        return subprocess.run([sys.executable, "-I", str(SCRIPT)], env=env, capture_output=True, text=True)

    def backups(self, home):
        base = home / ".local/share/arkaos/from-nizho"
        return sorted(p.name for p in base.iterdir()) if base.is_dir() else []

    def marker(self, home):
        return (home / ".local/share/arkaos/back-from-nizho.done").read_text().strip()

    def test_restores_from_config_latest_and_writes_the_folder_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = self.make_home(tmp)
            log = Path(tmp) / "calls.log"
            before = tree(home)
            proc = self.run_helper(home, log)
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertEqual((home / ".config/kdeglobals").read_bytes(), b"arka kdeglobals\n")
            self.assertEqual((home / ".config/kwinrc").read_bytes(), b"arka kwinrc\n")
            self.assertEqual((home / ".config/crystal-dock/panel_1.conf").read_bytes(), b"arka dock\n")
            self.assertTrue((home / ".config/autostart/arka-dock.desktop").exists())
            # files that were not saved, and links, stay as they were
            self.assertEqual((home / ".config/plasmashellrc").read_bytes(), b"nizho plasmashellrc\n")
            self.assertFalse((home / ".config/plasmashellrc").is_symlink())
            self.assertEqual((home / ".config/unrelated.conf").read_bytes(), b"keep me\n")
            self.assertEqual((home / "Documents/a.txt").read_bytes(), b"my document\n")
            backups = self.backups(home)
            self.assertEqual(len(backups), 1)
            base = home / ".local/share/arkaos/from-nizho" / backups[0]
            self.assertEqual((base / "kdeglobals").read_bytes(), b"nizho kdeglobals\n")
            self.assertEqual((base / "crystal-dock/panel_1.conf").read_bytes(), b"nizho dock\n")
            self.assertEqual((Path(str(log) + ".look")).read_text().strip(), "look dark")
            self.assertEqual(self.marker(home), FIRST)
            self.assertEqual((home / ".local/share/arkaos/back-from-nizho.backup").read_text().split(), [FIRST, backups[0]])
            after = tree(home)
            for key, value in before.items():
                self.assertIn(key, after)
                if key.startswith(".local/share/nizho/"):
                    self.assertEqual(after[key], value)
            self.assertFalse([k for k in after if k.endswith(".partial")])

    def test_a_symlinked_destination_stays_a_link_and_is_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = self.make_home(tmp)
            target = Path(tmp) / "dotfiles-kwinrc"
            target.write_text("from my dotfiles\n")
            (home / ".config/kwinrc").symlink_to(target)  # the saved ArkaOS kwinrc would have replaced it
            proc = self.run_helper(home, Path(tmp) / "calls.log")
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertTrue((home / ".config/kwinrc").is_symlink())
            self.assertEqual(os.readlink(home / ".config/kwinrc"), str(target))
            self.assertEqual(target.read_bytes(), b"from my dotfiles\n")
            self.assertIn("left alone, it is a link: " + str(home / ".config/kwinrc"), proc.stdout)
            self.assertEqual((home / ".config/kdeglobals").read_bytes(), b"arka kdeglobals\n")  # the rest still comes back

    def test_open_run_that_is_not_latest_does_nothing(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = self.make_home(tmp)
            (home / ".local/share/nizho/from-arkaos/run-open").write_text(SECOND + "\n")
            before = tree(home)
            self.assertEqual(self.run_helper(home, Path(tmp) / "calls.log").returncode, 0)
            self.assertEqual(tree(home), before)
            self.assertFalse((Path(tmp) / "calls.log").exists())

    def test_open_run_equal_to_latest_restores(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = self.make_home(tmp, done_names=False)
            (home / ".local/share/nizho/from-arkaos/run-open").write_text(FIRST + "\n")
            self.assertEqual(self.run_helper(home, Path(tmp) / "calls.log").returncode, 0)
            self.assertEqual(self.marker(home), FIRST)
            self.assertEqual((home / ".config/kdeglobals").read_bytes(), b"arka kdeglobals\n")

    def test_without_open_run_session_done_must_equal_latest(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = self.make_home(tmp)
            (home / ".local/share/nizho/from-arkaos/session.done").write_text(SECOND + "\n")
            before = tree(home)
            self.run_helper(home, Path(tmp) / "calls.log")
            self.assertEqual(tree(home), before)

    def test_a_second_nizho_round_restores_again_with_a_new_backup(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = self.make_home(tmp)
            log = Path(tmp) / "calls.log"
            self.run_helper(home, log)
            first_backups = self.backups(home)
            first_tree = tree(home / ".local/share/arkaos/from-nizho" / first_backups[0])
            (home / ".config/kdeglobals").write_text("nizho again\n")
            self.add_round(home)
            self.assertEqual(self.run_helper(home, log).returncode, 0)
            self.assertEqual((home / ".config/kdeglobals").read_bytes(), b"arka kdeglobals round two\n")
            self.assertEqual(self.marker(home), SECOND)
            backups = self.backups(home)
            self.assertEqual(len(backups), 2)
            self.assertTrue(set(first_backups) <= set(backups))
            self.assertEqual(tree(home / ".local/share/arkaos/from-nizho" / first_backups[0]), first_tree)
            new = [b for b in backups if b not in first_backups][0]
            self.assertEqual((home / ".local/share/arkaos/from-nizho" / new / "kdeglobals").read_bytes(), b"nizho again\n")

    def test_same_name_as_the_marker_changes_nothing(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = self.make_home(tmp)
            log = Path(tmp) / "calls.log"
            self.run_helper(home, log)
            first, first_log = tree(home), log.read_text()
            self.assertEqual(self.run_helper(home, log).returncode, 0)
            self.assertEqual(tree(home), first)
            self.assertEqual(log.read_text(), first_log)

    def test_power_cut_before_the_marker_reuses_the_backup(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = self.make_home(tmp)
            log = Path(tmp) / "calls.log"
            self.run_helper(home, log)
            (home / ".local/share/arkaos/back-from-nizho.done").unlink()
            self.assertEqual(self.run_helper(home, log).returncode, 0)
            backups = self.backups(home)
            self.assertEqual(len(backups), 1)
            self.assertEqual((home / ".local/share/arkaos/from-nizho" / backups[0] / "kdeglobals").read_bytes(), b"nizho kdeglobals\n")
            self.assertEqual((home / ".config/kdeglobals").read_bytes(), b"arka kdeglobals\n")
            self.assertEqual(self.marker(home), FIRST)

    def test_calls_run_in_the_agreed_order(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = self.make_home(tmp)
            log = Path(tmp) / "calls.log"
            self.run_helper(home, log)
            self.assertEqual(log.read_text().split(), STEPS)
        text = SCRIPT.read_text()
        self.assertNotIn("kquitapp6", text)
        self.assertNotIn("kstart", text)
        self.assertIn('"systemctl", "--user", "stop", "plasma-plasmashell.service"', text)
        self.assertIn('"dbus-send", "--session", "--type=method_call", "--dest=org.kde.KWin"', text)
        self.assertIn('"org.kde.KWin.reconfigure"', text)
        self.assertNotIn("qdbus", text)

    def test_a_failing_copy_still_restarts_the_panel_and_writes_no_marker(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = self.make_home(tmp)
            log = Path(tmp) / "calls.log"
            (home / ".config/kdeglobals").chmod(0o444)
            (home / ".config").chmod(0o555)  # replacing files in ~/.config now fails
            try:
                proc = self.run_helper(home, log)
            finally:
                (home / ".config").chmod(0o755)
            if os.geteuid() == 0:
                self.skipTest("root ignores directory permissions")
            self.assertNotEqual(proc.returncode, 0)
            calls = log.read_text().split()
            self.assertEqual(calls[:3], ["stop", "reset-failed", "start"])
            self.assertIn("wait", calls)
            self.assertNotIn("apply", calls)
            self.assertNotIn("reconfigure", calls)
            self.assertFalse((home / ".local/share/arkaos/back-from-nizho.done").exists())

    def test_only_an_old_config_folder_does_nothing(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = self.make_home(tmp, folder="config", link=False)
            before = tree(home)
            self.assertEqual(self.run_helper(home, Path(tmp) / "calls.log").returncode, 0)
            self.assertEqual(tree(home), before)

    def test_latest_must_be_a_plain_config_folder_name(self):
        for target in ("../../../../etc", "config-x/../..", "config"):
            with tempfile.TemporaryDirectory() as tmp:
                home = self.make_home(tmp)
                nizho = home / ".local/share/nizho/from-arkaos"
                (nizho / "config-latest").unlink()
                (nizho / "config-latest").symlink_to(target)
                (nizho / "session.done").write_text(target + "\n")
                before = tree(home)
                self.run_helper(home, Path(tmp) / "calls.log")
                self.assertEqual(tree(home), before, target)

    def test_default_look_program_is_the_libexec_path(self):
        self.assertIn('"/usr/libexec/arka-apply-look"', SCRIPT.read_text())


if __name__ == "__main__":
    unittest.main()
