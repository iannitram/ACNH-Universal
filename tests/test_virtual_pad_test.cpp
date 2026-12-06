// The script parser of the test-only virtual gamepad (runtime/src/test_virtual_pad.cpp): every kind of step, comments,
// and each error case. No SDL: it builds on Linux and Windows too. CMake -DNX_TESTS=ON (ctest -R test_virtual_pad).
#include "test_virtual_pad.h"

#include <cstdio>
#include <string>
#include <vector>

namespace {

int g_failures = 0;

void check_true(bool cond, const char* msg, int line) {
    if (!cond) {
        std::fprintf(stderr, "FAIL line %d: %s\n", line, msg);
        g_failures++;
    }
}

#define CHECK(cond) check_true((cond), #cond, __LINE__)

bool begins_with(const std::string& s, const std::string& prefix) {
    return s.rfind(prefix, 0) == 0;
}

void test_valid_script() {
    const std::string text =
        "# a whole script: every kind of step\n"
        "\n"
        "0 attach\n"
        "100 down a\n"
        "150 axis leftx 1234   # move the stick\n"
        "200 up a\n"
        "300 down dpright\n"
        "400 up dpright\n"
        "500 axis righttrigger 32767\n"
        "600 detach\n"
        "700 attach\n";

    std::vector<PadStep> steps;
    std::string error;
    CHECK(parse_pad_script(text, steps, error));
    CHECK(error.empty());
    CHECK(steps.size() == 9);

    if (steps.size() == 9) {
        CHECK(steps[0].at_ms == 0);
        CHECK(steps[0].kind == PadStep::Kind::Attach);

        CHECK(steps[1].at_ms == 100);
        CHECK(steps[1].kind == PadStep::Kind::Down);
        CHECK(steps[1].button == 0);  // a = SDL_GAMEPAD_BUTTON_SOUTH

        CHECK(steps[2].at_ms == 150);
        CHECK(steps[2].kind == PadStep::Kind::Axis);
        CHECK(steps[2].axis == 0);  // leftx = SDL_GAMEPAD_AXIS_LEFTX
        CHECK(steps[2].value == 1234);

        CHECK(steps[3].at_ms == 200);
        CHECK(steps[3].kind == PadStep::Kind::Up);
        CHECK(steps[3].button == 0);

        CHECK(steps[4].kind == PadStep::Kind::Down);
        CHECK(steps[4].button == 14);  // dpright = SDL_GAMEPAD_BUTTON_DPAD_RIGHT

        CHECK(steps[5].kind == PadStep::Kind::Up);
        CHECK(steps[5].button == 14);

        CHECK(steps[6].kind == PadStep::Kind::Axis);
        CHECK(steps[6].axis == 5);  // righttrigger = SDL_GAMEPAD_AXIS_RIGHT_TRIGGER
        CHECK(steps[6].value == 32767);

        CHECK(steps[7].at_ms == 600);
        CHECK(steps[7].kind == PadStep::Kind::Detach);

        CHECK(steps[8].at_ms == 700);
        CHECK(steps[8].kind == PadStep::Kind::Attach);
    }
}

void test_button_names() {
    struct Case {
        const char* name;
        int value;
    };
    const Case cases[] = {
        {"a", 0},         {"b", 1},          {"x", 2},           {"y", 3},
        {"back", 4},      {"guide", 5},      {"start", 6},       {"leftstick", 7},
        {"rightstick", 8}, {"leftshoulder", 9}, {"rightshoulder", 10},
        {"dpup", 11},     {"dpdown", 12},    {"dpleft", 13},     {"dpright", 14},
    };
    for (const Case& c : cases) {
        std::vector<PadStep> steps;
        std::string error;
        const std::string text = std::string("0 down ") + c.name + "\n";
        CHECK(parse_pad_script(text, steps, error));
        CHECK(steps.size() == 1);
        if (steps.size() == 1) CHECK(steps[0].button == c.value);
    }
}

void test_axis_names() {
    struct Case {
        const char* name;
        int value;
    };
    const Case cases[] = {
        {"leftx", 0}, {"lefty", 1}, {"rightx", 2}, {"righty", 3}, {"lefttrigger", 4}, {"righttrigger", 5},
    };
    for (const Case& c : cases) {
        std::vector<PadStep> steps;
        std::string error;
        const std::string text = std::string("0 axis ") + c.name + " 0\n";
        CHECK(parse_pad_script(text, steps, error));
        CHECK(steps.size() == 1);
        if (steps.size() == 1) CHECK(steps[0].axis == c.value);
    }
}

void test_axis_value_bounds() {
    std::vector<PadStep> steps;
    std::string error;

    CHECK(parse_pad_script("0 axis leftx -32768\n0 axis leftx 32767\n", steps, error));
    CHECK(steps.size() == 2);
    if (steps.size() == 2) {
        CHECK(steps[0].value == -32768);
        CHECK(steps[1].value == 32767);
    }
}

void expect_error(const std::string& text, const std::string& line_prefix, const char* what) {
    std::vector<PadStep> steps;
    std::string error;
    const bool ok = parse_pad_script(text, steps, error);
    if (ok) {
        std::fprintf(stderr, "FAIL %s: parsed without error\n", what);
        g_failures++;
        return;
    }
    if (!begins_with(error, line_prefix)) {
        std::fprintf(stderr, "FAIL %s: error '%s' does not start with '%s'\n", what, error.c_str(),
                     line_prefix.c_str());
        g_failures++;
    }
}

void test_errors() {
    expect_error("0 attach\n100 down a\n50 up a\n", "line 3:", "decreasing time names its line");
    expect_error("0 down nope\n", "line 1:", "unknown button");
    expect_error("0 axis nope 0\n", "line 1:", "unknown axis");
    expect_error("0 axis leftx 32768\n", "line 1:", "axis value too high");
    expect_error("0 axis leftx -32769\n", "line 1:", "axis value too low");
    expect_error("0 down\n", "line 1:", "missing button");
    expect_error("0 axis leftx\n", "line 1:", "missing axis value");
    expect_error("0 axis\n", "line 1:", "missing axis");
    expect_error("abc attach\n", "line 1:", "non-number time");

    // The line number is the physical line, comments and blanks included.
    expect_error("# comment\n\n0 attach\n10 down a\n5 up a\n", "line 5:", "decreasing time after comments");
}

void test_empty_script() {
    std::vector<PadStep> steps;
    std::string error;
    CHECK(parse_pad_script("", steps, error));
    CHECK(steps.empty());

    steps.clear();
    error.clear();
    CHECK(parse_pad_script("# only a comment\n\n   \n", steps, error));
    CHECK(steps.empty());
}

void test_relative_time() {
    std::vector<PadStep> steps;
    std::string error;
    CHECK(parse_pad_script("+0 down a\n+150 up a\n+20 axis lefty -5\n", steps, error));
    CHECK(error.empty());
    CHECK(steps.size() == 3);
    if (steps.size() == 3) {
        CHECK(steps[0].relative && steps[0].at_ms == 0 && steps[0].kind == PadStep::Kind::Down);
        CHECK(steps[1].relative && steps[1].at_ms == 150 && steps[1].kind == PadStep::Kind::Up);
        CHECK(steps[2].relative && steps[2].at_ms == 20 && steps[2].axis == 1 && steps[2].value == -5);
    }

    // Absolute lines are not relative, and relative lines do not disturb their ordering check.
    CHECK(parse_pad_script("100 down a\n+0 up a\n200 up b\n", steps, error));
    CHECK(steps.size() == 3);
    if (steps.size() == 3) {
        CHECK(!steps[0].relative && steps[0].at_ms == 100);
        CHECK(steps[1].relative);
        CHECK(!steps[2].relative && steps[2].at_ms == 200);
    }
    CHECK(!parse_pad_script("200 down a\n+0 up a\n100 up b\n", steps, error));
    CHECK(begins_with(error, "line 3:"));

    CHECK(!parse_pad_script("+ attach\n", steps, error));
    CHECK(begins_with(error, "line 1:"));
    CHECK(!parse_pad_script("+-5 attach\n", steps, error));
    CHECK(!parse_pad_script("++5 attach\n", steps, error));
}

void test_partial_lines() {
    CHECK(pad_complete_prefix("") == 0);
    CHECK(pad_complete_prefix("+0 down") == 0);
    CHECK(pad_complete_prefix("+0 down a\n") == 10);
    CHECK(pad_complete_prefix("+0 down a\n+150 u") == 10);
    CHECK(pad_complete_prefix("+0 down a\n+150 up a\n") == 20);

    // A read that ends mid-line: only the complete part parses; the rest joins the next read.
    std::string pending = "+0 down a\n+150 u";
    const size_t n = pad_complete_prefix(pending);
    std::vector<PadStep> steps;
    std::string error;
    CHECK(parse_pad_script(pending.substr(0, n), steps, error));
    CHECK(steps.size() == 1);
    pending.erase(0, n);
    pending += "p a\n";
    CHECK(pad_complete_prefix(pending) == pending.size());
    CHECK(parse_pad_script(pending, steps, error));
    CHECK(steps.size() == 1 && steps[0].kind == PadStep::Kind::Up && steps[0].relative && steps[0].at_ms == 150);
}

void test_schedule() {
    std::vector<PadStep> steps;
    std::string error;
    CHECK(parse_pad_script("+0 down a\n+150 up a\n", steps, error));
    bool clamped = false;
    uint32_t floor_ms = pad_schedule(steps, 5000, 0, clamped);
    CHECK(!clamped);
    CHECK(floor_ms == 5150);
    CHECK(steps.size() == 2 && steps[0].at_ms == 5000 && steps[1].at_ms == 5150 && !steps[0].relative);

    // An absolute time before what is already scheduled runs right after it, and is reported.
    CHECK(parse_pad_script("100 down b\n9000 up b\n", steps, error));
    floor_ms = pad_schedule(steps, 6000, floor_ms, clamped);
    CHECK(clamped);
    CHECK(steps.size() == 2 && steps[0].at_ms == 5150 && steps[1].at_ms == 9000);
    CHECK(floor_ms == 9000);

    // A later batch starts from the moment it was read, but never before the queue's end.
    CHECK(parse_pad_script("+0 down x\n", steps, error));
    clamped = false;
    floor_ms = pad_schedule(steps, 9500, floor_ms, clamped);
    CHECK(!clamped && steps[0].at_ms == 9500 && floor_ms == 9500);
}

#ifdef NX_PAD_FIXTURE
// The hot-plug script the Mac run uses (tests/mac/hotplug.pad, #124) parses: attach, a joining press, detach, attach
// again, in that order.
void test_hotplug_fixture() {
    std::FILE* f = std::fopen(NX_PAD_FIXTURE, "rb");
    CHECK(f != nullptr);
    if (!f) return;
    std::string text;
    char buf[4096];
    for (size_t n; (n = std::fread(buf, 1, sizeof buf, f)) > 0;) text.append(buf, n);
    std::fclose(f);

    std::vector<PadStep> steps;
    std::string error;
    CHECK(parse_pad_script(text, steps, error));
    if (!error.empty()) std::fprintf(stderr, "hotplug.pad: %s\n", error.c_str());
    std::vector<PadStep::Kind> plugs;
    for (const PadStep& s : steps) {
        if (s.kind == PadStep::Kind::Attach || s.kind == PadStep::Kind::Detach) plugs.push_back(s.kind);
    }
    CHECK((plugs == std::vector<PadStep::Kind>{PadStep::Kind::Attach, PadStep::Kind::Detach, PadStep::Kind::Attach}));
    // Steps follow the last attach (the press that joins it again).
    CHECK(!steps.empty() && steps.back().kind != PadStep::Kind::Attach);
}
#endif

}  // namespace

int main() {
#ifdef NX_PAD_FIXTURE
    test_hotplug_fixture();
#endif
    test_valid_script();
    test_button_names();
    test_axis_names();
    test_axis_value_bounds();
    test_errors();
    test_empty_script();
    test_relative_time();
    test_partial_lines();
    test_schedule();
    if (g_failures) {
        std::fprintf(stderr, "%d test_virtual_pad test(s) failed\n", g_failures);
        return 1;
    }
    std::printf("test_virtual_pad_test: all cases passed\n");
    return 0;
}
