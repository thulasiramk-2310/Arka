import QtQuick
import QtTest

// The sign-in theme must load with no QML module installed besides Qt's own: a theme that fails to load locks the user out.
// run-qml-tests.sh runs this folder with no import path at all.
TestCase {
    name: "SddmThemeLoads"
    when: windowShown

    function test_main_qml_compiles_without_any_nizho_module() {
        var c = Qt.createComponent("../../sddm-theme-arkaos/Main.qml")
        tryVerify(function() { return c.status !== Component.Loading }, 5000)
        compare(c.status, Component.Ready, c.errorString())
    }
}
