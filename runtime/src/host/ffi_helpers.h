/**
 * @file ffi_helpers.h
 * @brief Shared C-ABI string, buffer, and callback marshalling utilities for `*_wrapper.cpp` (`runtime/src/`).
 *
 * The C++ runtime communicates with `crates/runtime` (`libacnh_runtime.a`) exclusively across the
 * `cbindgen`-generated C interface (`<acnh_runtime.h>`). To avoid passing non-FFI-safe `std::string`
 * or `std::vector` objects across the language boundary, the C ABI uses three zero-ownership idioms:
 *   1. Fixed-capacity output buffers returning **bytes written** (`copy_str_len`).
 *   2. Two-pass sizing probes returning **untruncated source length** (`copy_str_full_size` and
 *      `read_two_pass_string`), allowing callers to stack-allocate the common case and heap-retry
 *      only when a path exceeds the stack buffer.
 *   3. Function-pointer + opaque `void* ctx` visitors (`assign_string_cb`, `assign_bytes_cb`,
 *      `push_string_cb`) so Rust never allocates on the C++ heap or vice versa.
 */
#pragma once

#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <string>
#include <string_view>
#include <vector>

#include <nx/runtime.h>

namespace nx::ffi {

/**
 * @brief Copy a UTF-8 view into a NUL-terminated C buffer and return the number of bytes written.
 *
 * Used by `AcnhKernelHost` and `AcnhServicesHost` callbacks whose Rust callers treat the return
 * value directly as the slice length inside `buf[..ret]`.
 */
inline size_t copy_str_len(std::string_view s, char* buf, size_t cap) {
    if (!buf || cap == 0) return 0;
    const size_t n = std::min(s.size(), cap - 1);
    if (n > 0) std::memcpy(buf, s.data(), n);
    buf[n] = '\0';
    return n;
}

/**
 * @brief Copy a UTF-8 view into a NUL-terminated C buffer and return the full untruncated length.
 *
 * Used by `AcnhFilesHost`, `AcnhSavesHost`, and `acnh_platform_host_window_title`, where Rust
 * compares the returned length against `cap` to detect truncation and retry with an exact buffer.
 */
inline size_t copy_str_full_size(std::string_view s, char* buf, size_t cap) {
    if (buf && cap > 0) {
        const size_t n = std::min(s.size(), cap - 1);
        if (n > 0) std::memcpy(buf, s.data(), n);
        buf[n] = '\0';
    }
    return s.size();
}

/**
 * @brief Read a variable-length UTF-8 string from a two-pass Rust FFI getter `(char* buf, size_t cap) -> size_t`.
 *
 * Probes first into a stack buffer of `StackCap` bytes (zero heap allocations for normal paths and
 * setting values) and performs a second exact-size call only if `n >= StackCap`.
 */
template <size_t StackCap = 512, typename Fn>
inline std::string read_two_pass_string(Fn&& getter) {
    std::array<char, StackCap> buf{};
    const size_t n = getter(buf.data(), buf.size());
    if (n < buf.size()) return std::string(buf.data(), n);
    std::string out(n + 1, '\0');
    getter(out.data(), out.size());
    out.resize(n);
    return out;
}

/** @brief FFI visitor callback assigning a borrowed UTF-8 `(ptr, len)` slice into a `std::string*`. */
inline void assign_string_cb(const char* data, size_t len, void* ctx) {
    if (!ctx) return;
    auto* out = static_cast<std::string*>(ctx);
    if (data && len > 0)
        out->assign(data, len);
    else
        out->clear();
}

/** @brief FFI visitor callback assigning a borrowed raw-byte `(ptr, len)` slice into a `std::string*`. */
inline void assign_bytes_cb(const uint8_t* data, size_t len, void* ctx) {
    if (!ctx) return;
    auto* out = static_cast<std::string*>(ctx);
    if (data && len > 0)
        out->assign(reinterpret_cast<const char*>(data), len);
    else
        out->clear();
}

/** @brief FFI visitor callback appending each borrowed UTF-8 `(ptr, len)` slice onto a `std::vector<std::string>*`. */
inline void push_string_cb(const char* data, size_t len, void* ctx) {
    if (!ctx) return;
    auto* out = static_cast<std::vector<std::string>*>(ctx);
    out->emplace_back(data ? data : "", data ? len : 0);
}

/**
 * @brief Read a NUL-terminated guest C string from a flat 64-bit guest pointer (`0` -> empty string).
 *
 * Safe because guest addresses are identity-mapped host addresses within the reserved guest window.
 */
inline std::string guest_cstr(uint64_t guest_ptr) {
    return guest_ptr ? std::string(reinterpret_cast<const char*>(guest_ptr)) : std::string();
}

/** @brief Format-safe forwarding callback from Rust log strings to `nx::log("%s", msg)`. */
inline void host_log(const char* msg) {
    if (msg) nx::log("%s", msg);
}

}  // namespace nx::ffi
