# Keyboard shortcuts

The same list opens inside ArkaOS with **Meta + /** (Meta is the Windows or Super key). KDE's own shortcuts
can be changed in System Settings › Shortcuts.

"Pressed" means the key was pressed for real in a booted VM on 2026-11-01 and the result was seen to be what is written here, unless the row says otherwise.
It has not been tried on real hardware.

| Keys | What it does | Checked |
|---|---|---|
| Meta + / | Open this list | Pressed |
| Meta + Alt + C | Format wheel: convert a file | Pressed (the wheel opens and waits for a file) |
| Meta + Alt + E | Edit wheel: crop, rotate and more | Pressed (the wheel opens and waits for a file) |
| Meta | Open the app launcher | Pressed |
| Alt + F1 | Open the app launcher | Pressed |
| Ctrl + Alt + T | Open a terminal | Pressed |
| Alt + Tab | Switch between windows | Pressed |
| Alt + ` | Switch between windows of the same app | Pressed (with two terminals open, the other one came to the front) |
| Meta + W | Overview of all windows and spaces | Pressed |
| Meta + D | Peek at the desktop | Pressed |
| Meta + PgUp / PgDn | Maximise / minimise the window | Pressed |
| Alt + F4 | Close the window | Pressed |
| Meta + ← / → | Tile the window on the left or right half | Pressed |
| Meta + ↑ / ↓ | Tile the window up or down. From a half it goes to a corner, and the other arrow undoes it | Pressed |
| Meta + T | Edit the tile layout | Pressed |
| Ctrl + F1, F2 | Go to space 1 or 2 | Pressed |
| Ctrl + F3 | Go to space 3 | Pressed (the other windows were not there) |
| Meta + Ctrl + → | Go to the next space | Pressed |
| Meta + Ctrl + ← | Go to the previous space | Pressed |
| Meta + Ctrl + Shift + ← / → | Move the window to the previous or next space; the view follows the window | Pressed (→ only; ← not pressed) |
| Meta + G | Show all spaces as a grid | Pressed |
| Meta + V | Clipboard history, at the pointer; pick an item to paste it | Pressed |
| Meta + L | Lock the screen | Pressed |
| Ctrl + Alt + Del | Log out, restart or shut down | Pressed (the dialog shows Sleep, Restart, Shut Down, Log Out, Cancel) |

New accounts start with three spaces. The wheel keys open a ring that waits for a file: start dragging a file, then
move it over the ring. To use a file without dragging, right-click it and choose Convert with the format wheel or
Edit with the edit wheel.

## Touchpad gestures

| Gesture | What it does | Whose | Checked |
|---|---|---|---|
| Three fingers up | Overview of all windows and spaces | ArkaOS's KWin plugin | Not tried yet (needs a VM run with `scripts/vm/touchpad-swipe.py`, then hardware) |
| Three fingers down | Show the desktop | ArkaOS's KWin plugin | Not tried yet |
| Three fingers left or right | Switch spaces | Plasma's own | Not checked by us |
| Four-finger gestures | Whatever Plasma sets | Plasma's own | Not checked by us |

The two ArkaOS gestures need a touchpad that reports three fingers. They can be turned off in
Settings > Devices > Touchpad gestures, which appears only when a touchpad is found.
