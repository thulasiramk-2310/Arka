#!/bin/sh
# Runs the QML tests in scripts/qml at display scales 1, 1.25, 1.5 and 2. Each run must pass with no failures
# and no skips. Needs Qt 6's qmltestrunner (a bare `qmltestrunner` on PATH can be Qt 5's).
set -eu
cd "$(dirname "$0")/.."
runner=
for d in /usr/lib/qt6/bin /usr/lib64/qt6/bin; do
    [ -x "$d/qmltestrunner" ] && runner="$d/qmltestrunner" && break
done
[ -n "$runner" ] || { echo "no Qt 6 qmltestrunner found" >&2; exit 2; }
# The shared QML modules the components import (org.arka.motion),
# put on an import path the way the image installs them.
imports=$(mktemp -d)
trap 'rm -rf "$imports"' EXIT
mkdir -p "$imports/org/arka"
ln -s "$PWD/arka-motion" "$imports/org/arka/motion"
status=0
for scale in 1 1.25 1.5 2; do
    out=$(QT_SCALE_FACTOR=$scale QT_QPA_PLATFORM=offscreen "$runner" -input scripts/qml -import "$imports" 2>&1) || status=1
    totals=$(printf '%s\n' "$out" | grep '^Totals:' | tail -1)
    printf 'scale %s: %s\n' "$scale" "$totals"
    printf '%s\n' "$totals" | grep -q ' 0 failed, 0 skipped' || status=1
    printf '%s\n' "$out" | grep '^FAIL' || true
done
# The sign-in theme must load with no extra module on any import path.
out=$(env -u QML_IMPORT_PATH -u QML2_IMPORT_PATH QT_QPA_PLATFORM=offscreen "$runner" -input scripts/qml-isolated 2>&1) || status=1
totals=$(printf '%s\n' "$out" | grep '^Totals:' | tail -1)
printf 'isolated (no module path): %s\n' "$totals"
printf '%s\n' "$totals" | grep -q ' 0 failed, 0 skipped' || status=1
printf '%s\n' "$out" | grep '^FAIL' || true
exit $status
