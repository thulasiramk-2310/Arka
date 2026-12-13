#!/bin/sh
# Make KDE's clipboard history (Meta + V) paste the picked item: patch-popup.sh [MODULE_DIR]
# The popup is QML inside Plasma. One line is changed so that picking an item also starts
# arka-paste. Plasma prefers the copy compiled into its library, so that preference goes too.
# If a Plasma update changes these lines, this fails and the image is not built.
set -eu
dir=${1:-/usr/lib64/qt6/qml/org/kde/plasma/private/clipboard}
popup=$dir/KlipperPopup.qml
old='            onItemSelected: dialogItem.requestHidePopup()'
[ "$(grep -cxF "$old" "$popup")" = 1 ] || { echo "patch-popup: KlipperPopup.qml is not what this patch was made for" >&2; exit 1; }
[ "$(grep -c '^prefer ' "$dir/qmldir")" = 1 ] || { echo "patch-popup: qmldir is not what this patch was made for" >&2; exit 1; }
sed -i -e '/^import org\.kde\.plasma\.extras as PlasmaExtras$/a import org.kde.plasma.plasma5support as P5Support' \
    -e '/^    signal requestHidePopup()$/a \
\
    // ArkaOS: paste the picked item, like Windows does.\
    P5Support.DataSource { id: paste; engine: "executable"; onNewData: (source, data) => disconnectSource(source) }' \
    -e 's|^            onItemSelected: dialogItem\.requestHidePopup()$|            onItemSelected: {\
                dialogItem.requestHidePopup();\
                paste.connectSource("/usr/libexec/arka-paste");\
            }|' "$popup"
sed -i '/^prefer /d' "$dir/qmldir"
[ "$(grep -c 'P5Support' "$popup")" = 2 ] && grep -q 'paste.connectSource' "$popup"
