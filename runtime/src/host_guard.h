// Catch-and-convert for C++ exceptions at the edge to Rust (issue #682).
//
// The Rust runtime calls C++ host callbacks and exported host functions through `extern "C"` pointers. A C++
// exception that leaves such a function would unwind through a Rust frame that cannot unwind: Rust aborts there
// ("panic in a function that cannot unwind"), or, through a plain call, it is undefined. So a host callback that
// can throw something from `std` (bad_alloc, system_error, a filesystem_error, ...) is wrapped here: the exception is
// logged and the process ends through `nx::fatal`, as the C++ host's own catch at the game thread does.
//
// Two forms:
//   h.log = nx::guarded<host_log>;                          // a callback table entry
//   extern "C" void acnh_platform_host_x() try { ... } NX_HOST_GUARD_CATCH("acnh_platform_host_x")   // an exported function
//
// What is NOT caught, on purpose:
//   * Anything else than std::exception and nx::LongJmp: a forced unwind (glibc's pthread_exit unwinds with
//     abi::__forced_unwind, which a catch (...) that does not rethrow turns into an abort) must pass through.
//   * A callback that is meant to unwind (the guest longjmp, the guest call): these stay `extern "C-unwind"` in Rust
//     and are never wrapped (`call_guest`, `game_longjmp`, the thread's exit).
#pragma once

#include <cstdint>
#include <cstdlib>
#include <exception>
#include <utility>

#include <nx/cpu.h>

namespace nx {

[[noreturn]] void fatal(const char* fmt, ...);

// Called inside a catch handler: logs the exception being handled and ends the process.
[[noreturn]] inline void host_exception(const char* where) {
    static thread_local bool busy = false;
    if (busy) std::abort();  // nx::fatal itself threw
    busy = true;
    try {
        throw;
    } catch (const LongJmp& j) {
        fatal("%s: a guest longjmp to buffer %llx reached a host function with no setjmp frame", where,
              static_cast<unsigned long long>(j.buf));
    } catch (const std::exception& e) {
        fatal("%s: host exception: %s", where, e.what());
    }
    // Not reached: nx::fatal does not return, and any other exception type left the try above.
    std::abort();
}

template <auto F>
struct Guarded;
template <class R, class... A, R (*F)(A...)>
struct Guarded<F> {
    static R call(A... a) try {
        return F(std::forward<A>(a)...);
    } catch (const std::exception&) {
        host_exception("a host callback");
    } catch (const LongJmp&) {
        host_exception("a host callback");
    }
};

// `F` wrapped: the same signature, an exception from `std` or a stray LongJmp ends in nx::fatal.
template <auto F>
inline constexpr auto guarded = &Guarded<F>::call;

}  // namespace nx

// The handlers of a function-try-block (`extern "C" T f(...) try { ... } NX_HOST_GUARD_CATCH("f")`).
#define NX_HOST_GUARD_CATCH(name)                  \
    catch (const std::exception&) {                \
        ::nx::host_exception(name);                \
    }                                              \
    catch (const ::nx::LongJmp&) {                 \
        ::nx::host_exception(name);                \
    }
