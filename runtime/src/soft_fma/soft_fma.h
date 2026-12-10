/**
 * @file soft_fma.h
 * @brief Force-included deterministic software FMA redirector for `x86-64-v2` recompiled game builds.
 *
 * Force-included (`-include` / `/FI`) before every translation unit of recompiled guest code when
 * targeting `x86-64-v2` CPUs that lack hardware FMA3 instructions. Redirects `std::fma(...)` to
 * `nx_fma` / `nx_fmaf` (`runtime/src/soft_fma/soft_fma.c`) rather than the host C library's
 * software `fma`, whose double-rounding (`compiler-rt` on Windows) or round-to-odd defects
 * (older `glibc`) would diverge from AArch64 `fmadd` / `fmla` single-rounding results.
 *
 * Uses dedicated symbol names (`nx_fma`, `nx_fmaf`) absent from `libc` and `compiler-rt` so any
 * `x86-64-v2` binary linked without `soft_fma.c` fails at link time instead of silently binding
 * an inexact fallback. Not included on `x86-64-v3`, where `std::fma` lowers to hardware FMA.
 */
#ifndef NX_SOFT_FMA_H
#define NX_SOFT_FMA_H

// Pull in standard headers declaring fma before redefining fma(...) below.
#include <immintrin.h>
#include <math.h>

#include <atomic>
#include <bit>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <limits>
#include <string>
#include <type_traits>

#if defined(_WIN32)
#define NX_SOFT_FMA_API
#else
#define NX_SOFT_FMA_API __attribute__((visibility("hidden")))
#endif

/** @brief Single-precision IEEE-754 fused multiply-add `(x * y) + z` with single rounding. */
extern "C" NX_SOFT_FMA_API __attribute__((const)) float nx_fmaf(float x, float y, float z) noexcept;

/** @brief Double-precision IEEE-754 fused multiply-add `(x * y) + z` with single rounding. */
extern "C" NX_SOFT_FMA_API __attribute__((const)) double nx_fma(double x, double y, double z) noexcept;

namespace std {
/**
 * @brief Type-dispatching wrapper matching `std::fma`'s C++ overload promotion rules.
 *
 * Calls `nx_fmaf` only when all three operands are `float`; promotes mixed or `double`
 * operands to `nx_fma(double, double, double)`.
 */
template <typename X, typename Y, typename Z>
__attribute__((always_inline)) inline auto nx_soft_fma(X x, Y y, Z z) noexcept {
    if constexpr (is_same_v<X, float> && is_same_v<Y, float> && is_same_v<Z, float>) return ::nx_fmaf(x, y, z);
    else return ::nx_fma(double(x), double(y), double(z));
}
}  // namespace std
#define fma(...) nx_soft_fma(__VA_ARGS__)

#endif
