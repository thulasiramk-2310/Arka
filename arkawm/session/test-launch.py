"""Exercise the login scripts without a display, user services or an installed ArkaWM."""
import os
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile
import time
import unittest


SCRIPTS = Path(__file__).resolve().parent


def executable(path, body):
    path.write_text("#!/bin/sh\n" + body + "\n")
    path.chmod(0o755)


class SessionLaunch(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name) / "Arka's checkout"
        self.session = self.root / "session"
        self.session.mkdir(parents=True)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.result = self.root / "result"
        self.env = dict(HOME=str(self.root), PATH=str(self.bin), RESULT=str(self.result),
                        WAYLAND_DISPLAY="parent", DISPLAY=":7")
        for name in ("dirname", "readlink", "mkdir", "sed", "head", "mv", "grep", "sleep"):
            (self.bin / name).symlink_to(shutil.which(name))
        for name in ("arkawm-session", "arkawm-startup"):
            shutil.copy2(SCRIPTS / name, self.session / name)

    def test_backend_and_quoted_startup(self):
        executable(self.bin / "arkawm", 'exec /bin/sh "$@"')
        executable(self.session / "arkawm-startup",
                   'echo "$ARKAWM_BACKEND|${WAYLAND_DISPLAY-unset}|${DISPLAY-unset}" > "$RESULT"')
        for backend, expected in ((None, "udev|unset|unset"), ("udev", "udev|unset|unset"),
                                  ("winit", "winit|parent|:7")):
            with self.subTest(backend=backend):
                env = self.env.copy()
                if backend:
                    env["ARKAWM_BACKEND"] = backend
                subprocess.run([self.session / "arkawm-session"], env=env, check=True, timeout=5)
                self.assertEqual(self.result.read_text().strip(), expected)

    def test_source_checkout_starts_dawn(self):
        executable(self.bin / "systemctl", 'echo WAYLAND_DISPLAY=parent')
        desk = self.root / "shell-dawn/target/debug/arka-desk"
        desk.parent.mkdir(parents=True)
        executable(desk, 'echo dawn > "$RESULT"')
        proc = subprocess.Popen([self.session / "arkawm-startup"], env=self.env,
                                start_new_session=True)
        try:
            deadline = time.monotonic() + 3
            while not self.result.exists() and time.monotonic() < deadline:
                time.sleep(0.02)
            self.assertEqual(self.result.read_text().strip(), "dawn")
        finally:
            os.killpg(proc.pid, signal.SIGTERM)
            proc.wait(timeout=5)


if __name__ == "__main__":
    unittest.main()
