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
        self.assertIn("Talk to 2 other services on the desktop bus: "
                      "org.freedesktop.Notifications, org.kde.StatusNotifierWatcher", narrow)

    def test_negated_permissions_are_not_listed(self):
        _, narrow = arka.parse_permissions(SAMPLE)
        self.assertFalse(any("Music" in s for s in narrow))

    def test_no_permissions(self):
        self.assertEqual(arka.parse_permissions(""), ([], []))
        self.assertIn("asks for no extra access", arka.describe("X", "", ""))

    NO_ACCESS = "asks for no extra access"

    def said(self, text):
        """The description of an app with this metadata, and its two lists."""
        return arka.describe("X", "", text), *arka.parse_permissions(text)

    def test_only_talking_to_one_service_is_not_no_access(self):
        text, wide, narrow = self.said("[Session Bus Policy]\norg.freedesktop.secrets=talk\n")
        self.assertNotIn(self.NO_ACCESS, text)
        self.assertEqual(narrow, ["Talk to 1 other service on the desktop bus: org.freedesktop.secrets"])

    def test_the_whole_system_bus_is_broad_access(self):
        text, wide, _ = self.said("[Context]\nsockets=system-bus;\n")
        self.assertNotIn(self.NO_ACCESS, text)
        self.assertEqual(wide, ["Talk to every service on the system bus, with no filter"])

    def test_the_whole_session_bus_is_broad_access(self):
        text, wide, _ = self.said("[Context]\nsockets=session-bus;\n")
        self.assertNotIn(self.NO_ACCESS, text)
        self.assertEqual(wide, ["Talk to every program and service on the desktop bus, with no filter"])

    def test_a_system_bus_name_is_listed(self):
        text, _, narrow = self.said("[System Bus Policy]\norg.freedesktop.UPower=talk\n")
        self.assertNotIn(self.NO_ACCESS, text)
        self.assertEqual(narrow, ["Talk to 1 other service on the system bus: org.freedesktop.UPower"])

    def test_talking_to_flatpak_itself_is_broad_access(self):
        text, wide, _ = self.said("[Session Bus Policy]\norg.freedesktop.Flatpak=talk\n")
        self.assertNotIn(self.NO_ACCESS, text)
        self.assertEqual(len(wide), 1)
        self.assertIn("outside its sandbox", wide[0])
        # The portal with a similar name is open to every app and is not the same thing.
        _, wide, narrow = self.said("[Session Bus Policy]\norg.freedesktop.portal.Flatpak=talk\n")
        self.assertEqual(wide, [])
        self.assertEqual(len(narrow), 1)

    def test_wildcard_names_are_broad_access(self):
        for policy, expect in (("*=talk", "Talk to every service on the desktop bus"),
                               ("org.kde.*=talk", "Talk to every service on the desktop bus whose name starts with org.kde."),
                               ("org.kde.*=own", "Take the name of every service on the desktop bus whose name starts with org.kde.")):
            text, wide, _ = self.said("[Session Bus Policy]\n" + policy + "\n")
            self.assertNotIn(self.NO_ACCESS, text, policy)
            self.assertEqual(wide, [expect])

    def test_owning_and_seeing_a_name_are_listed(self):
        text, _, narrow = self.said("[Session Bus Policy]\norg.example.A=own\norg.example.B=see\n")
        self.assertNotIn(self.NO_ACCESS, text)
        self.assertEqual(narrow, ["Take the name of 1 other service on the desktop bus: org.example.A",
                                  "See 1 other service on the desktop bus: org.example.B"])

    def test_a_hidden_name_alone_is_no_access(self):
        text, wide, narrow = self.said("[Session Bus Policy]\norg.example.Hidden=none\n")
        self.assertEqual((wide, narrow), ([], []))
        self.assertIn(self.NO_ACCESS, text)

    def test_the_session_folder_is_broad_access(self):
        text, wide, _ = self.said("[Context]\nfilesystems=xdg-run/pipewire-0:ro;\n")
        self.assertNotIn(self.NO_ACCESS, text)
        self.assertEqual(len(wide), 1)
        self.assertTrue(wide[0].startswith("Read pipewire-0 in your session folder"))

    def test_every_documented_permission_has_plain_words(self):
        # The names flatpak-metadata(5) lists for each key of [Context].
        documented = {
            "shared": "network ipc",
            "sockets": "x11 wayland fallback-x11 pulseaudio session-bus system-bus ssh-auth pcsc cups "
                       "gpg-agent inherit-wayland-socket",
            "devices": "dri input usb kvm all shm",
            "features": "devel multiarch bluetooth canbus per-app-dev-shm",
            "filesystems": "home home/a host host-os host-etc host-root xdg-desktop xdg-documents xdg-download "
                           "xdg-music xdg-pictures xdg-public-share xdg-videos xdg-templates xdg-documents/a "
                           "xdg-cache xdg-config xdg-data xdg-cache/a xdg-config/a xdg-data/a xdg-run/a /a ~/a ~ "
                           "home:ro home:rw ~/a:create",
        }
        for key, names in documented.items():
            for name in names.split():
                text, wide, narrow = self.said(f"[Context]\n{key}={name};\n")
                self.assertNotIn(self.NO_ACCESS, text, name)
                self.assertEqual(len(wide) + len(narrow), 1, name)
                self.assertNotIn("no plain words", text, name)

    def test_a_permission_without_plain_words_is_still_shown(self):
        for body in ("[Context]\nsockets=brand-new;\n", "[Context]\nfilesystems=xdg-run;\n",
                     "[Context]\nnew-key=1\n", "[Policy background]\nautostart=yes\n",
                     "[Session Bus Policy]\norg.example.A=everything\n"):
            text, wide, _ = self.said(body)
            self.assertNotIn(self.NO_ACCESS, text, body)
            self.assertEqual(len(wide), 1, body)
            self.assertIn("no plain words", wide[0], body)

    def test_other_permission_classes_are_listed(self):
        for body in ("[Context]\npersistent=.myapp;\n", "[USB Devices]\nenumerable-devices=all;\n"):
            text, wide, narrow = self.said(body)
            self.assertNotIn(self.NO_ACCESS, text, body)
            self.assertEqual(len(wide) + len(narrow), 1, body)

    def test_a_private_home_is_worded_as_one(self):
        _, _, narrow = self.said("[Context]\npersistent=.;\n")
        self.assertEqual(narrow, ["Keep its own private home folder, apart from yours"])

    def test_conditional_permissions_are_listed_and_a_never_true_one_is_not(self):
        _, wide, narrow = self.said("[Context]\nsockets=wayland;if:x11:!has-wayland;if:pcsc:false;\n")
        self.assertEqual(narrow, ["Show windows on your screen"])
        self.assertEqual(len(wide), 1)
        self.assertTrue(wide[0].endswith("(only in some sessions)"))

    def test_parts_that_grant_nothing_are_no_access(self):
        body = ("[Application]\nname=org.x.Y\nruntime=org.x.Platform/x86_64/1\n\n[Context]\nsockets=!x11;\n"
                "unset-environment=FOO;\n\n[Environment]\nA=b\n\n[Extension org.x.Y.Plugin]\ndirectory=p\n\n[X-DConf]\nmigrate-path=/a/\n")
        text, wide, narrow = self.said(body)
        self.assertEqual((wide, narrow), ([], []))
        self.assertIn(self.NO_ACCESS, text)

    def test_an_unreadable_permission_list_is_not_no_access(self):
        text, wide, _ = self.said("sockets=x11\n")
        self.assertNotIn(self.NO_ACCESS, text)
        self.assertEqual(len(wide), 1)
        self.assertIn("unknown", wide[0])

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
