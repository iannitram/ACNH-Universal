// host_guard.h: a C++ exception of any type stops at the guard, which returns the fallback.
//   c++ -std=c++20 -Iruntime/src tests/host_guard_test.cpp
// or through CMake (-DNX_TESTS=ON, ctest). Exit code 0: every case passed.
#include <cstdio>
#include <cstring>
#include <stdexcept>
#include <string>

#include "host_guard.h"

namespace {
int g_failed = 0;
std::string g_last;
int g_reports = 0;
#define EXPECT(x) ((x) ? (void)0 : (void)(std::printf("FAIL line %d: %s\n", __LINE__, #x), g_failed++))

struct LongJmpLike {  // nx::LongJmp is a plain struct thrown by value
    unsigned long long buf, val;
};
}  // namespace

namespace nx::plat {
void host_guard_report(const char* what, const char* detail) noexcept {
    g_last = std::string(what) + ": " + detail;
    g_reports++;
}
}  // namespace nx::plat

int main() {
    using namespace nx::plat;
    EXPECT(host_guard("ok", [] { return 7; }, -1) == 7);
    EXPECT(g_reports == 0);
    EXPECT(host_guard("std", []() -> int { throw std::runtime_error("boom"); }, -1) == -1);
    EXPECT(g_last == "std: boom");
    EXPECT(host_guard("jmp", []() -> bool { throw LongJmpLike{1, 2}; }, true));
    EXPECT(g_last == "jmp: non-std C++ exception");
    EXPECT(host_guard("int", []() -> bool { throw 5; }, false) == false);
    int ran = 0;
    host_guard_void("void", [&] { ran = 1; throw std::logic_error("late"); });
    EXPECT(ran == 1);
    EXPECT(g_reports == 4);
    return g_failed ? 1 : 0;
}
