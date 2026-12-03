// A C++ exception must never unwind into the Rust frame that called an `extern "C"` host function: Rust
// cannot unwind through it (a foreign exception there aborts the process, #682). The Windows host's entry calls
// (platform_win_host.cpp) run their body through host_guard: an exception is reported through host_guard_report
// (defined by the host; the test defines its own) and the call returns `fallback`.
// tests/host_guard_test.cpp.
#pragma once
#include <exception>
#include <utility>

namespace nx::plat {

// Reports that `what` ended in a C++ exception (`detail` is its message, or a fixed text for a non-std type).
// Must not throw.
void host_guard_report(const char* what, const char* detail) noexcept;

template <class F, class R>
R host_guard(const char* what, F&& f, R fallback) noexcept {
    try {
        return std::forward<F>(f)();
    } catch (const std::exception& e) {
        host_guard_report(what, e.what());
    } catch (...) {  // nx::LongJmp and any other type
        host_guard_report(what, "non-std C++ exception");
    }
    return fallback;
}

template <class F>
void host_guard_void(const char* what, F&& f) noexcept {
    host_guard(what, [&] { std::forward<F>(f)(); return 0; }, 0);
}

}  // namespace nx::plat
