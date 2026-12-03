// Issue #682: a C++ exception must not leave a host callback into Rust. host_guard.h turns one into nx::fatal.
#include <cstdarg>
#include <cstdio>
#include <cstring>
#include <stdexcept>
#include <string>
#include <thread>

#include "host_guard.h"

namespace {
struct Fatal {
    std::string text;
};

int g_failures = 0;
void check(const char* what, bool ok) {
    if (!ok) {
        std::fprintf(stderr, "host_guard_test: %s\n", what);
        g_failures++;
    }
}

int throws_runtime_error(int) { throw std::runtime_error("boom"); }
int fine(int x) { return x + 1; }
void throws_longjmp() { throw nx::LongJmp{0xabc, 1}; }

extern "C" int entry_that_throws() try { throw std::bad_alloc(); } NX_HOST_GUARD_CATCH("entry_that_throws")

// The caught exception ends in fatal; the test's fatal records the text and throws Fatal to stop the call.
template <class F>
std::string text_of(F f) {
    std::string text;
    std::thread([&] {  // host_exception's re-entry guard is per thread: one thread per case
        try {
            f();
        } catch (const Fatal& e) {
            text = e.text;
        }
    }).join();
    return text;
}
}  // namespace

namespace nx {
[[noreturn]] void fatal(const char* fmt, ...) {
    char buf[512];
    va_list ap;
    va_start(ap, fmt);
    std::vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    throw Fatal{buf};
}
}  // namespace nx

int main() {
    check("a call that does not throw is untouched", nx::guarded<fine>(41) == 42);
    check("a std exception ends in fatal, with its text",
          text_of([] { nx::guarded<throws_runtime_error>(0); }).find("boom") != std::string::npos);
    check("a stray LongJmp ends in fatal", text_of([] { nx::guarded<throws_longjmp>(); }).find("abc") != std::string::npos);
    check("a function-try-block ends in fatal, with the function's name",
          text_of([] { entry_that_throws(); }).find("entry_that_throws") != std::string::npos);
    return g_failures ? 1 : 0;
}
