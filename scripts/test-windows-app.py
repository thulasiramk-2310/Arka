#!/usr/bin/env python3
"""Test arka-windows-app with a fake flatpak, offline.

    python3 -I scripts/test-windows-app.py

The command runner is replaced by a function that answers `flatpak info`; real flatpak is never called.
"""
import contextlib
import importlib.machinery
import importlib.util
import builtins
import io
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "arka-windows-app"


def load_module():
    loader = importlib.machinery.SourceFileLoader("arka_windows_app", str(SCRIPT))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


M = load_module()


def fake_run(installed):
    def run(cmd):
        scope = cmd[2][2:]
        return SimpleNamespace(returncode=0 if scope in installed else 1)
    return run


class InstallationTest(unittest.TestCase):
    def test_user(self):
        self.assertEqual(M.installation(fake_run({"user"})), "user")

    def test_system_only(self):
        self.assertEqual(M.installation(fake_run({"system"})), "system")

    def test_both_prefers_user(self):
        self.assertEqual(M.installation(fake_run({"user", "system"})), "user")

    def test_missing(self):
        self.assertIsNone(M.installation(fake_run(set())))

    def test_no_flatpak_binary(self):
        def run(cmd):
            raise FileNotFoundError("flatpak")
        self.assertIsNone(M.installation(run))


class KindTest(unittest.TestCase):
    def test_program(self):
        for name in ("a.exe", "FOO.EXE", "setup.Msi"):
            self.assertEqual(M.kind(name), "program", name)

    def test_part(self):
        for name in ("a.dll", "b.efi", "c.SYS", "d.ocx", "e.cpl", "f.drv", "g.scr"):
            self.assertEqual(M.kind(name), "part", name)

    def test_other(self):
        for name in ("a.txt", "a.lnk", "exe"):
            self.assertEqual(M.kind(name), "other", name)


class PlanTest(unittest.TestCase):
    def test_user_flag(self):
        action, argv = M.plan("/h/a.exe", "user")
        self.assertEqual(action, "bottles")
        self.assertIn("--user", argv)
        self.assertNotIn("--system", argv)

    def test_system_flag(self):
        action, argv = M.plan("/h/a.exe", "system")
        self.assertEqual(action, "bottles")
        self.assertIn("--system", argv)

    def test_missing_asks(self):
        self.assertEqual(M.plan("/h/a.exe", None), ("ask", None))

    def test_upper_case_is_program(self):
        self.assertEqual(M.plan("/h/FOO.EXE", "user")[0], "bottles")

    def test_parts_are_not_programs(self):
        for name in ("/h/a.efi", "/h/a.dll", "/h/a.txt"):
            self.assertEqual(M.plan(name, "user"), ("not-a-program", None))

    def test_awkward_paths_stay_one_item(self):
        for path in ("/h/my games/a b.exe", "-rf.exe", "--evil.exe"):
            _, argv = M.plan(path, "user")
            first, last = argv.index("@@"), len(argv) - 1 - argv[::-1].index("@@")
            self.assertEqual(argv[first + 1:last], [path])
            self.assertEqual(last, first + 2)

    def test_no_shell(self):
        _, argv = M.plan("/h/a.exe", "user")
        for bad in ("sh", "bash", "-c"):
            self.assertNotIn(bad, argv)


class MainTest(unittest.TestCase):
    def test_usage(self):
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            self.assertEqual(M.main([]), 2)
            self.assertEqual(M.main(["a.exe", "b.exe"]), 2)
        self.assertIn("usage", err.getvalue())


class MainFlowTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.old = os.getcwd()
        os.chdir(self.tmp.name)
        self.addCleanup(os.chdir, self.old)
        self.saved = (M.os.execvp, M._run_quiet, M.show_dialog)
        self.addCleanup(self.restore)
        self.exec_calls, self.run_calls, self.dialogs = [], [], []
        M.os.execvp = lambda f, a: self.exec_calls.append((f, a))
        M._run_quiet = lambda cmd: (self.run_calls.append(cmd), SimpleNamespace(returncode=0))[1]
        M.show_dialog = lambda what: (self.dialogs.append(what), 3)[1]

    def restore(self):
        M.os.execvp, M._run_quiet, M.show_dialog = self.saved

    def test_relative_path_made_absolute(self):
        Path("a.exe").write_text("x")
        M.main(["a.exe"])
        argv = self.exec_calls[0][1]
        path = argv[argv.index("@@") + 1]
        self.assertTrue(os.path.isabs(path))
        self.assertTrue(path.endswith("a.exe"))
        self.assertIn("--user", argv)

    def test_dll_never_probes_flatpak(self):
        Path("a.dll").write_text("x")
        self.assertEqual(M.main(["a.dll"]), 3)
        self.assertEqual(self.run_calls, [])
        self.assertEqual(self.dialogs, ["not-a-program"])

    def test_missing_file(self):
        self.assertEqual(M.main(["nope.exe"]), 3)
        self.assertEqual(self.dialogs, ["missing"])
        self.assertEqual(self.exec_calls, [])

    def test_timeout_is_not_installed(self):
        def run(cmd):
            raise subprocess.TimeoutExpired(cmd, 20)
        self.assertIsNone(M.installation(run))


class DialogTest(unittest.TestCase):
    def test_strings(self):
        self.assertEqual(set(M.TEXT), {"ask", "missing", "not-a-program"})
        every = [M.TEXT_NO_LIBRARY]
        for d in M.TEXT.values():
            every += list(d.values())
        for text in every:
            low = text.lower()
            self.assertNotIn("!", text)
            for bad in ("safe", "secure"):
                self.assertNotIn(bad, low)

    def test_app_library_argv(self):
        self.assertEqual(M.APP_LIBRARY_ARGV, ["arka-capsule"])

    def test_missing_capsule_is_false(self):
        real = M.subprocess.Popen
        def boom(*a, **k):
            raise FileNotFoundError("arka-capsule")
        M.subprocess.Popen = boom
        try:
            self.assertFalse(M.open_app_library())
        finally:
            M.subprocess.Popen = real

    def test_capsule_started_without_shell(self):
        calls = []
        real = M.subprocess.Popen
        M.subprocess.Popen = lambda argv, **k: calls.append((argv, k))
        try:
            self.assertTrue(M.open_app_library())
        finally:
            M.subprocess.Popen = real
        self.assertEqual(calls[0][0], M.APP_LIBRARY_ARGV)
        self.assertTrue(calls[0][1].get("start_new_session"))
        self.assertFalse(calls[0][1].get("shell"))

    def test_no_gi_falls_back(self):
        real = builtins.__import__
        def fake(name, *a, **k):
            if name == "gi" or name.startswith("gi."):
                raise ImportError("no gi")
            return real(name, *a, **k)
        for what in ("ask", "missing", "not-a-program"):
            err = io.StringIO()
            builtins.__import__ = fake
            try:
                with contextlib.redirect_stderr(err):
                    code = M.show_dialog(what)
            finally:
                builtins.__import__ = real
            self.assertEqual(code, 3)
            self.assertIn(M.TEXT[what]["heading"], err.getvalue())


if __name__ == "__main__":
    unittest.main()
