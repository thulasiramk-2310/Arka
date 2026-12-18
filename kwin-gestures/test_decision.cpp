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
    CHECK(std::strcmp(shortcutName(Action::Overview), "Overview") == 0);
    CHECK(std::strcmp(shortcutName(Action::ShowDesktop), "ArkaOS Show Desktop") == 0);
    CHECK(shortcutName(Action::None)[0] == '\0');
    if (failures == 0) {
        std::printf("all decision tests passed\n");
    }
    return failures ? 1 : 0;
}
