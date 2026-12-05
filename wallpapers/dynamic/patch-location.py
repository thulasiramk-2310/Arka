#!/usr/bin/env python3
"""Keep the dynamic wallpaper from starting the location service when automatic location is off.

    patch-location.py UI_DIR      (the plugin's contents/ui folder)

plasma-wallpapers-dynamic 5.0.1 always creates a QtPositioning PositionSource and only switches it
on and off with `active`. Creating one at all starts GeoClue, which then resolves its location
server (api.beacondb.net) even though no position is asked for. Measured in an ArkaOS VM: every
login with this wallpaper started GeoClue; with a plain image wallpaper it did not.

This wraps each PositionSource in a Loader that only exists while automatic location is on, and
reads the position through it. Each change must match exactly once, so the image build fails if a
newer plugin changes these lines.
"""
import os
import sys

UI = sys.argv[1]

PATCHES = {
    "main.qml": [
        (
            "    PositionSource {\n"
            "        id: automaticLocationProvider\n"
            "        active: wallpaper.configuration.AutoDetectLocation\n"
            "    }\n",
            "    // ArkaOS: the PositionSource only exists while automatic location is on; creating one\n"
            "    // at all starts the location service.\n"
            "    Loader {\n"
            "        id: automaticLocationProvider\n"
            "        active: wallpaper.configuration.AutoDetectLocation\n"
            "        sourceComponent: PositionSource { active: true }\n"
            "    }\n",
        ),
        (
            "                return automaticLocationProvider.position.coordinate;\n",
            "                return automaticLocationProvider.item ? automaticLocationProvider.item.position.coordinate\n"
            "                                                      : manualLocationProvider.coordinate;\n",
        ),
    ],
    "config.qml": [
        (
            "    PositionSource {\n"
            "        id: automaticLocationProvider\n"
            "        active: autoDetectLocationCheckBox.checked\n"
            "    }\n",
            "    // ArkaOS: only exists while the automatic location box is ticked (see main.qml).\n"
            "    Loader {\n"
            "        id: automaticLocationProvider\n"
            "        active: autoDetectLocationCheckBox.checked\n"
            "        sourceComponent: PositionSource { active: true }\n"
            "    }\n",
        ),
        (
            "            value: automaticLocationProvider.position.coordinate.latitude\n",
            "            value: automaticLocationProvider.item ? automaticLocationProvider.item.position.coordinate.latitude : 0\n",
        ),
        (
            "            value: automaticLocationProvider.position.coordinate.longitude\n",
            "            value: automaticLocationProvider.item ? automaticLocationProvider.item.position.coordinate.longitude : 0\n",
        ),
    ],
}

for name, changes in PATCHES.items():
    path = os.path.join(UI, name)
    text = open(path).read()
    for old, new in changes:
        if text.count(old) != 1:
            sys.exit(f"{path}: expected exactly one match for:\n{old}")
        text = text.replace(old, new)
    if "position.coordinate" in text.replace("automaticLocationProvider.item.position.coordinate", ""):
        sys.exit(f"{path}: an unpatched position read is left")
    open(path, "w").write(text)
    print(f"patched {path}")
