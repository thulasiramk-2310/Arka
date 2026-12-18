// Which ArkaOS action a touchpad swipe asks for. Pure, so it can be tested without KWin.
#pragma once

namespace ArkaGestures {

enum class Direction { None, Up, Down, Left, Right };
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

// Direction of a finished swipe from the summed touchpad delta (y grows downwards, as in KWin).
// Nothing if it was too short or not clearly more vertical than horizontal, so a diagonal or
// accidental brush does not fire. A cancelled swipe never reaches here.
inline Direction directionFromDelta(double dx, double dy, double minDistance = 100.0, double dominance = 2.0)
{
    const double ax = dx < 0 ? -dx : dx;
    const double ay = dy < 0 ? -dy : dy;
    if (ax < minDistance && ay < minDistance) {
        return Direction::None;
    }
    if (ay >= ax * dominance && ay >= minDistance) {
        return dy < 0 ? Direction::Up : Direction::Down;
    }
    if (ax >= ay * dominance && ax >= minDistance) {
        return dx < 0 ? Direction::Left : Direction::Right;
    }
    return Direction::None;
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
