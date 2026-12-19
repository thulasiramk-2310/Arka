# shellcheck shell=sh
# Sourced by Plasma into the session shell before KWin starts (not executed).
#
# plasma-keyboard, KWin's on-screen keyboard, otherwise runs at every login,
# even on a computer with no touchscreen (measured on Nizho, not yet on ArkaOS).
# With no touchscreen and no choice made by the user, this sets KWin's
# InputMethod to empty, so the keyboard does not start. Nothing is removed:
# the keyboard stays installed and the Virtual Keyboard page in System Settings
# turns it on at any time, which the next login keeps. A touchscreen brings
# Fedora's default back. Accessibility is unchanged; Orca is not touched.
#
# Only our own change is ever undone: it is marked with ArkaVirtualKeyboardAutoOff.
# An InputMethod the user chose is never changed.

__arka_virtual_keyboard() {
    command -v kreadconfig6 >/dev/null 2>&1 || return 0
    command -v kwriteconfig6 >/dev/null 2>&1 || return 0

    __nvk_rc="${XDG_CONFIG_HOME:-$HOME/.config}/kwinrc"
    __nvk_im=$(kreadconfig6 --file "$__nvk_rc" --group Wayland --key InputMethod --default __unset__)
    __nvk_mark=$(kreadconfig6 --file "$__nvk_rc" --group Wayland --key ArkaVirtualKeyboardAutoOff)

    __nvk_touch=
    for __nvk_f in "${ARKA_UDEV_DATA:-/run/udev/data}"/c13:*; do
        if [ -f "$__nvk_f" ] && grep -qx 'E:ID_INPUT_TOUCHSCREEN=1' "$__nvk_f" 2>/dev/null; then
            __nvk_touch=1
            break
        fi
    done

    if [ "$__nvk_mark" = true ]; then
        if [ "$__nvk_im" != "" ]; then
            # Anything but our empty value, a missing key included, is the user's choice: forget our marker.
            kwriteconfig6 --file "$__nvk_rc" --group Wayland --key ArkaVirtualKeyboardAutoOff --delete
        elif [ -n "$__nvk_touch" ]; then
            # Still ours and a touchscreen is here: give back the default.
            kwriteconfig6 --file "$__nvk_rc" --group Wayland --key InputMethod --delete
            kwriteconfig6 --file "$__nvk_rc" --group Wayland --key ArkaVirtualKeyboardAutoOff --delete
        fi
    elif [ "$__nvk_im" = __unset__ ] && [ -z "$__nvk_touch" ]; then
        kwriteconfig6 --file "$__nvk_rc" --group Wayland --key InputMethod ""
        kwriteconfig6 --file "$__nvk_rc" --group Wayland --key ArkaVirtualKeyboardAutoOff true
    fi

    unset __nvk_rc __nvk_im __nvk_mark __nvk_touch __nvk_f
    return 0
}
__arka_virtual_keyboard >/dev/null 2>&1
unset -f __arka_virtual_keyboard
