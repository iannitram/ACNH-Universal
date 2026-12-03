// A TEST-ONLY scripted virtual gamepad for the macOS player (issue #124): a script of attach, press, axis and detach
// steps drives SDL's gamepad path without a physical controller. It is off unless NX_TEST_VIRTUAL_PAD names a script
// file, and it never touches Apple's GameController framework (that still needs real hardware).
//
// The parser half is plain C++20 with no SDL, so its unit test builds on Linux and Windows too. The SDL half
// (test_virtual_pad_start, test_virtual_pad_poll) is compiled only into the macOS player.
#pragma once

#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

struct PadStep {
    uint32_t at_ms;
    enum class Kind { Attach, Detach, Down, Up, Axis } kind;
    int button;
    int axis;
    int value;
};

// One step per line: "<ms> attach", "<ms> detach", "<ms> down <button>", "<ms> up <button>", "<ms> axis <axis> <value>".
// '#' starts a comment; blank lines are ignored. Times are non-decreasing. On error returns false and sets
// error to "line <n>: <what>".
bool parse_pad_script(std::string_view text, std::vector<PadStep>& out, std::string& error);

// The macOS runtime half. Both do nothing when NX_TEST_VIRTUAL_PAD is unset or empty.
void test_virtual_pad_start();
void test_virtual_pad_poll();
