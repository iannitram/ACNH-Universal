/**
 * @file host_guard.h
 * @brief C++ exception-to-`nx::fatal` boundary guard (`nx::guarded<Fn>`, `NX_HOST_GUARD_CATCH`) at the Rust FFI edge (`#682`).
 *
 * Prevents unexpected C++ exceptions (`std::bad_alloc`, `std::filesystem_error`, etc.) from unwinding undefinedly across non-`C-unwind` Rust FFI frames (`tests/host_guard_test.cpp`).
 */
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
