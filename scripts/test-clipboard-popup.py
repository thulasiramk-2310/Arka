#!/usr/bin/env python3
"""patch-popup.sh: changes KDE's clipboard popup once, and refuses a popup it was not made for."""
import pathlib
import shutil
import subprocess
import tempfile
import unittest

PATCH = pathlib.Path(__file__).resolve().parent.parent / "clipboard" / "patch-popup.sh"
QML = """import QtQuick
import org.kde.plasma.extras as PlasmaExtras

PlasmaCore.Dialog {
    signal requestHidePopup()

        mainItem: ClipboardMenu {
            onItemSelected: dialogItem.requestHidePopup()
        }
}
"""
QMLDIR = "module org.kde.plasma.private.clipboard\nprefer :/qt/qml/org/kde/plasma/private/clipboard/\nKlipperPopup 1.0 KlipperPopup.qml\n"


class PatchPopup(unittest.TestCase):
    def setUp(self):
        self.dir = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        (self.dir / "KlipperPopup.qml").write_text(QML)
        (self.dir / "qmldir").write_text(QMLDIR)

    def patch(self):
        return subprocess.run(["sh", str(PATCH), str(self.dir)], capture_output=True, text=True)

    def test_picking_pastes(self):
        r = self.patch()
        self.assertEqual(r.returncode, 0, r.stderr)
        qml = (self.dir / "KlipperPopup.qml").read_text()
        self.assertIn('paste.connectSource("/usr/libexec/arka-paste")', qml)
        self.assertLess(qml.index("dialogItem.requestHidePopup();"), qml.index("paste.connectSource"))
        self.assertEqual(qml.count("{"), qml.count("}"))
        self.assertNotIn("prefer", (self.dir / "qmldir").read_text())
        self.assertIn("KlipperPopup 1.0", (self.dir / "qmldir").read_text())

    def test_refuses_a_second_run(self):
        self.patch()
        self.assertNotEqual(self.patch().returncode, 0)

    def test_refuses_a_changed_popup_and_leaves_it(self):
        changed = QML.replace("onItemSelected: dialogItem.requestHidePopup()", "onItemSelected: dialogItem.hide()")
        (self.dir / "KlipperPopup.qml").write_text(changed)
        self.assertNotEqual(self.patch().returncode, 0)
        self.assertEqual((self.dir / "KlipperPopup.qml").read_text(), changed)
        self.assertEqual((self.dir / "qmldir").read_text(), QMLDIR)

    def test_refuses_a_missing_import(self):
        (self.dir / "KlipperPopup.qml").write_text(QML.replace("import org.kde.plasma.extras as PlasmaExtras\n", ""))
        self.assertNotEqual(self.patch().returncode, 0)


unittest.main()
