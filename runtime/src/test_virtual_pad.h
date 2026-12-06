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
    bool relative;  // "+<ms>" form: at_ms is a delay from the moment the line was read (follow mode)
};

// One step per line: "<ms> attach", "<ms> detach", "<ms> down <button>", "<ms> up <button>", "<ms> axis <axis> <value>".
// '#' starts a comment; blank lines are ignored. Absolute times are non-decreasing. A time written "+<ms>" is
// relative (PadStep::relative, at_ms is the delay) and is exempt from that ordering check. On error returns false and
// sets error to "line <n>: <what>".
bool parse_pad_script(std::string_view text, std::vector<PadStep>& out, std::string& error);

// Follow mode (NX_TEST_VIRTUAL_PAD_FOLLOW=1): the length of the leading part of text that ends in '\n', i.e. the
// complete lines; a partial last line is left for the next read.
size_t pad_complete_prefix(std::string_view text);

// Turns a freshly parsed batch into absolute times: a relative step becomes now_ms + delay. Steps never go before
// floor_ms (the latest time already scheduled), so the queue stays ordered; an absolute step pushed forward that way
// sets clamped. Returns the new floor.
uint32_t pad_schedule(std::vector<PadStep>& batch, uint32_t now_ms, uint32_t floor_ms, bool& clamped);

// The macOS runtime half. Both do nothing when NX_TEST_VIRTUAL_PAD is unset or empty. With NX_TEST_VIRTUAL_PAD_FOLLOW=1
// the poll also watches the file (size checked at most every 100 ms) and plays complete lines appended after start.
void test_virtual_pad_start();
void test_virtual_pad_poll();
