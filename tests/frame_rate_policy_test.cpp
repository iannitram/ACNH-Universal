// The window frame rate policy (runtime/src/frame_rate_policy.h, issue #739). Through CMake (ctest, -DNX_TESTS=ON), or
//   c++ -std=c++20 -Iruntime/src tests/frame_rate_policy_test.cpp && ./a.out
// Exit code 0: every case passed.
#include <cstdio>

#include "frame_rate_policy.h"

using nx::plat::should_set_window_frame_rate;

namespace {

int g_failed = 0;

void check(bool got, bool want, const char* what, int line) {
    if (got != want) {
        std::printf("FAIL line %d: %s -> %d, expected %d\n", line, what, int(got), int(want));
        g_failed++;
    }
}

}  // namespace

#define CHECK(got, want) check(got, want, #got, __LINE__)

int main() {
    // auto (and anything unknown): set it. No GPU name is consulted, so Mali and Immortalis phones keep it too.
    CHECK(should_set_window_frame_rate("auto"), true);
    CHECK(should_set_window_frame_rate(""), true);
    CHECK(should_set_window_frame_rate("garbage"), true);
    // the spellings of on
    CHECK(should_set_window_frame_rate("on"), true);
    CHECK(should_set_window_frame_rate("1"), true);
    CHECK(should_set_window_frame_rate("true"), true);
    // the escape switch
    CHECK(should_set_window_frame_rate("off"), false);
    CHECK(should_set_window_frame_rate("0"), false);
    CHECK(should_set_window_frame_rate("false"), false);

    if (g_failed) return 1;
    std::printf("frame_rate_policy_test: ok\n");
    return 0;
}
