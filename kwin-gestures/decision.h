// Which ArkaOS action a touchpad swipe asks for. Pure, so it can be tested without KWin.
#pragma once

namespace ArkaGestures {

enum class Direction { Up, Down, Left, Right };
enum class Action { None, Overview, ShowDesktop };

// fingers/direction: the swipe. gridHeight: rows of the virtual desktop grid.
// With more than one row KWin itself uses three fingers up/down to change desktop,
// so we stay out of its way. Left/right and four fingers are left to KWin.
inline Action decide(int fingers, Direction direction, int gridHeight, bool enabled)
{
    if (!enabled || fingers != 3 || gridHeight > 1) {
        return Action::None;
    }
    switch (direction) {
    case Direction::Up:
        return Action::Overview;
    case Direction::Down:
        return Action::ShowDesktop;
    default:
        return Action::None;
    }
}

// Shortcut name as registered in kglobalaccel (component "kwin").
inline const char *shortcutName(Action action)
{
    switch (action) {
    case Action::Overview:
        return "Overview";
    case Action::ShowDesktop:
        return "ArkaOS Show Desktop";
    default:
        return "";
    }
}

} // namespace ArkaGestures
