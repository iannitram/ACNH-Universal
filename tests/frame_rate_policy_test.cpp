// The window frame rate policy (runtime/src/frame_rate_policy.h, issue #739). Through CMake (ctest, -DNX_TESTS=ON), or
//   c++ -std=c++20 -Iruntime/src tests/frame_rate_policy_test.cpp && ./a.out
// Exit code 0: every case passed.
#include <cstdio>

#include "frame_rate_policy.h"

using nx::plat::is_mali_gpu;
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
    CHECK(is_mali_gpu("Mali-G715"), true);
    CHECK(is_mali_gpu("Mali-G78 MC20"), true);
    CHECK(is_mali_gpu("ARM Mali-G57 MC2"), true);
    CHECK(is_mali_gpu("mali-g710"), true);
    CHECK(is_mali_gpu("Immortalis-G925"), true);
    CHECK(is_mali_gpu("Adreno (TM) 740"), false);
    CHECK(is_mali_gpu("Turnip Adreno (TM) 740"), false);
    CHECK(is_mali_gpu("Xclipse 940"), false);
    CHECK(is_mali_gpu(""), false);

    // auto (and anything unknown): set it, except on Mali
    CHECK(should_set_window_frame_rate("auto", "Adreno (TM) 740"), true);  // an Adreno phone keeps its setFrameRate
    CHECK(should_set_window_frame_rate("auto", "Adreno (TM) 830"), true);
    CHECK(should_set_window_frame_rate("auto", "Mali-G715"), false);
    CHECK(should_set_window_frame_rate("auto", "Immortalis-G720"), false);
    CHECK(should_set_window_frame_rate("auto", ""), true);  // GPU unknown: as before
    CHECK(should_set_window_frame_rate("", "Mali-G715"), false);
    CHECK(should_set_window_frame_rate("garbage", "Mali-G715"), false);
    CHECK(should_set_window_frame_rate("garbage", "Adreno (TM) 740"), true);
    // the switch
    CHECK(should_set_window_frame_rate("off", "Adreno (TM) 740"), false);
    CHECK(should_set_window_frame_rate("0", "Adreno (TM) 740"), false);
    CHECK(should_set_window_frame_rate("on", "Mali-G715"), true);
    CHECK(should_set_window_frame_rate("1", "Mali-G715"), true);

    if (g_failed) return 1;
    std::printf("frame_rate_policy_test: ok\n");
    return 0;
}
