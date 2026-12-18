import contextlib
import importlib.machinery
import importlib.util
import io
import os
import tempfile
import types
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
loader = importlib.machinery.SourceFileLoader("arka_install", os.path.join(HERE, "arka-install"))
spec = importlib.util.spec_from_loader("arka_install", loader)
arka = importlib.util.module_from_spec(spec)
loader.exec_module(arka)

SAMPLE = """[Context]
shared=network;ipc;
sockets=x11;pulseaudio;wayland;fallback-x11;
devices=dri;all;
filesystems=xdg-download:ro;xdg-documents;home;~/Projects:ro;!xdg-music;

[Session Bus Policy]
org.freedesktop.Notifications=talk
org.kde.StatusNotifierWatcher=talk
org.example.Hidden=none
"""


class Permissions(unittest.TestCase):
    def test_wide_and_narrow_are_split(self):
        wide, narrow = arka.parse_permissions(SAMPLE)
        self.assertIn("Read and change your whole home folder", wide)
        self.assertTrue(any("every device" in s for s in wide))
        self.assertTrue(any("X11" in s for s in wide))
        self.assertIn("Connect to the internet", narrow)
        self.assertIn("Read your Downloads folder", narrow)
        self.assertIn("Read and change your Documents folder", narrow)
        self.assertIn("Read the folder ~/Projects", narrow)
        self.assertIn("Talk to 2 other services on the desktop bus", narrow)

    def test_negated_permissions_are_not_listed(self):
        _, narrow = arka.parse_permissions(SAMPLE)
        self.assertFalse(any("Music" in s for s in narrow))

    def test_no_permissions(self):
        self.assertEqual(arka.parse_permissions(""), ([], []))
        self.assertIn("asks for no extra access", arka.describe("X", "", ""))

    def test_description_says_what_the_list_is_not(self):
        text = arka.describe("VLC", "Plays video.", SAMPLE)
        self.assertIn("Broad access:", text)
        self.assertIn("don't make it safe", text)


class ByteProgress(unittest.TestCase):
    def test_bytes_add_up_across_parts_and_never_go_back(self):
        said = []
        p = arka.ByteProgress(lambda *a: said.append(a))
        p.begin([100, 0, 50])
        self.assertEqual(said[-1][:4], (0, 150, 0, 3))
        p.part("a")
        p.moved_to(60)
        p.moved_to(40)
        self.assertEqual(said[-1][0], 60)
        p.part("b")
        self.assertEqual(said[-1][:4], (60, 150, 2, 3))
        p.moved_to(200)
        self.assertEqual(said[-1][:2], (260, 260))


class Catalog(unittest.TestCase):
    def test_catalog_file_is_valid_and_unique(self):
        import json
        with open(os.path.join(HERE, "apps.json")) as f:
            apps = json.load(f)
        ids = [a["id"] for a in apps]
        self.assertEqual(len(ids), len(set(ids)))
        for a in apps:
            self.assertTrue({"id", "name", "about", "category"} <= a.keys())
            self.assertIn(".", a["id"])

    def test_app_library_picks_come_from_this_list(self):
        # App Library shows arka's own list as its picks, so the two can't drift apart.
        src = os.path.join(HERE, "..", "arka-shell", "arka-capsule", "src", "catalog.rs")
        with open(src) as f:
            text = f.read()
        self.assertIn('"/usr/share/arkaos/apps.json"', text)
        self.assertIn('"ARKA_APPS_CATALOG"', text)

    def test_find_by_name_or_id_ignores_case(self):
        cat = [{"id": "org.videolan.VLC", "name": "VLC", "about": "", "category": "Media"}]
        self.assertEqual(arka.find("vlc", cat)["id"], "org.videolan.VLC")
        self.assertEqual(arka.find("ORG.VIDEOLAN.VLC", cat)["name"], "VLC")
        self.assertIsNone(arka.find("nope", cat))


class DownloadLanguages(unittest.TestCase):
    """Flatpak fetches every translation under a C locale; arka picks the system language."""

    def run_with(self, env, conf=None):
        with tempfile.TemporaryDirectory() as d:
            path = os.path.join(d, "locale.conf")
            if conf is not None:
                with open(path, "w") as f:
                    f.write(conf)
            with mock.patch.dict(os.environ, env, clear=True), mock.patch.object(arka, "LOCALE_CONF", path):
                arka.download_languages()
                return os.environ.get("LANGUAGE")

    def test_a_c_locale_takes_the_system_language(self):
        self.assertEqual(self.run_with({"LC_ALL": "C"}, 'LANG="ta_IN.UTF-8"\n'), "ta_IN")

    def test_no_system_language_means_english(self):
        self.assertEqual(self.run_with({"LC_ALL": "C"}, "# fallback\nLANG=C.UTF-8\n"), "en")
        self.assertEqual(self.run_with({}), "en")

    def test_a_real_locale_is_left_alone(self):
        self.assertIsNone(self.run_with({"LANG": "de_DE.UTF-8"}, 'LANG="ta_IN.UTF-8"\n'))
        self.assertEqual(self.run_with({"LC_ALL": "C", "LANGUAGE": "fr"}, 'LANG="ta_IN.UTF-8"\n'), "fr")


class ExpectedSize(unittest.TestCase):
    class Op:
        def __init__(self, ref, size, subpaths=()):
            self.ref, self.size, self.subpaths = ref, size, list(subpaths)
        def get_ref(self): return self.ref
        def get_download_size(self): return self.size
        def get_subpaths(self): return self.subpaths

    def test_translations_for_a_few_languages_are_not_counted_in_full(self):
        self.assertEqual(arka._expected(self.Op("runtime/org.gnome.Platform.Locale/x86_64/50", 386990548, ["/en"])), 0)

    def test_everything_else_counts_what_flathub_states(self):
        self.assertEqual(arka._expected(self.Op("runtime/org.gnome.Platform.Locale/x86_64/50", 386990548)), 386990548)
        self.assertEqual(arka._expected(self.Op("runtime/org.gnome.Platform/x86_64/50", 421295676, ["/x"])), 421295676)
        self.assertEqual(arka._expected(self.Op("app/com.visualstudio.code/x86_64/stable", 271148767)), 271148767)


class Size(unittest.TestCase):
    def test_size_line_counts_runtimes_not_yet_installed(self):
        Op = ExpectedSize.Op
        ops = [Op("app/com.visualstudio.code/x86_64/stable", 271148767),
               Op("runtime/org.gnome.Platform/x86_64/50", 421295676),
               Op("runtime/org.gnome.Platform.Locale/x86_64/50", 386990548, ["/en"])]

        class Err(Exception):
            message = "aborted"
            def matches(self, *_): return False

        class Tx:
            def connect(self, name, cb): self.cb = cb
            def add_install(self, *a): pass
            def run(self, _):
                self.cb(types.SimpleNamespace(get_operations=lambda: ops))
                raise Err()

        glib = types.SimpleNamespace(Error=Err)
        flat = types.SimpleNamespace(error_quark=lambda: 0, Error=types.SimpleNamespace(ALREADY_INSTALLED=1))
        made = (Tx(), flat, glib, "app/com.visualstudio.code/x86_64/stable")
        out = io.StringIO()
        with mock.patch.object(arka, "_transaction", return_value=made), \
             mock.patch.object(arka, "ensure_remote"), \
             mock.patch.object(arka, "resolve", return_value={"id": "com.visualstudio.code"}), \
             contextlib.redirect_stdout(out):
            arka.cmd_size(["com.visualstudio.code", "--any"])
        self.assertEqual(out.getvalue().strip(), "ARKA-SIZE 692444443 271148767")


if __name__ == "__main__":
    unittest.main()
