#include "decision.h"

#include <cstdio>
#include <cstring>

using namespace ArkaGestures;

static int failures = 0;
#define CHECK(cond) do { if (!(cond)) { std::printf("FAIL line %d: %s\n", __LINE__, #cond); ++failures; } } while (0)

int main()
{
    CHECK(decide(3, Direction::Up, 1, true) == Action::Overview);
    CHECK(decide(3, Direction::Down, 1, true) == Action::ShowDesktop);
    CHECK(decide(3, Direction::Left, 1, true) == Action::None);
    CHECK(decide(3, Direction::Right, 1, true) == Action::None);
    CHECK(decide(4, Direction::Up, 1, true) == Action::None);
    CHECK(decide(4, Direction::Down, 1, true) == Action::None);
    CHECK(decide(2, Direction::Up, 1, true) == Action::None);
    CHECK(decide(3, Direction::Up, 2, true) == Action::None);
    CHECK(decide(3, Direction::Down, 3, true) == Action::None);
    CHECK(decide(3, Direction::Up, 1, false) == Action::None);
    CHECK(decide(3, Direction::Down, 1, false) == Action::None);
    CHECK(decide(3, Direction::None, 1, true) == Action::None);
    // Direction from the summed delta: clean up/down, sideways, diagonal, tiny, empty.
    CHECK(directionFromDelta(4, -300) == Direction::Up);
    CHECK(directionFromDelta(-10, 250) == Direction::Down);
    CHECK(directionFromDelta(300, 20) == Direction::Right);
    CHECK(directionFromDelta(-300, -20) == Direction::Left);
    CHECK(directionFromDelta(250, -260) == Direction::None);
    CHECK(directionFromDelta(0, -30) == Direction::None);
    CHECK(directionFromDelta(0, 0) == Direction::None);
    // A swipe that was cancelled is reported as no delta at all, so it acts on nothing.
    CHECK(decide(3, directionFromDelta(0, 0), 1, true) == Action::None);
    CHECK(decide(3, directionFromDelta(0, -300), 1, true) == Action::Overview);
    CHECK(decide(3, directionFromDelta(0, 300), 1, true) == Action::ShowDesktop);
    CHECK(decide(3, directionFromDelta(300, 0), 1, true) == Action::None);
    CHECK(std::strcmp(shortcutName(Action::Overview), "Overview") == 0);
    CHECK(std::strcmp(shortcutName(Action::ShowDesktop), "ArkaOS Show Desktop") == 0);
    CHECK(shortcutName(Action::None)[0] == '\0');
    if (failures == 0) {
        std::printf("all decision tests passed\n");
    }
    return failures ? 1 : 0;
}
