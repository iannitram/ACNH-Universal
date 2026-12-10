/**
 * @file env_flag.h
 * @brief Canonical C++ parser for boolean `NX_*` environment switches (parity with `crates/envflag`, #752).
 *
 * Enforces a single case-insensitive, whitespace-trimmed boolean grammar across the entire C++ and Rust runtime:
 * `""`, `"0"`, `"false"`, `"off"`, and `"no"` evaluate to `false`; every other non-empty string evaluates to
 * `true`; and an unset variable returns the caller-supplied `unset` default. Guarded in CI by `tests/env_flag_check.sh`.
 */
#pragma once

#include <cstdlib>
#include <cstring>

namespace nx {

/** @brief Parse a raw C string according to the `NX_*` boolean switch rule (`nullptr`/empty/`0`/`false`/`off`/`no` -> `false`). */
inline bool env_flag_value(const char* value) {
    if (!value) return false;
    auto space = [](char c) { return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\v' || c == '\f'; };
    const char* b = value;
    const char* e = value + std::strlen(value);
    while (b < e && space(*b)) b++;
    while (e > b && space(e[-1])) e--;
    auto is = [&](const char* word) {
        size_t n = std::strlen(word);
        if (size_t(e - b) != n) return false;
        for (size_t i = 0; i < n; i++) {
            char c = b[i];
            if (c >= 'A' && c <= 'Z') c = char(c - 'A' + 'a');
            if (c != word[i]) return false;
        }
        return true;
    };
    return !(b == e || is("0") || is("false") || is("off") || is("no"));
}

/** @brief Read environment variable `name` as a boolean switch, returning `unset` when absent from the environment. */
inline bool env_flag(const char* name, bool unset = false) {
#if defined(__clang__)
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"  // getenv under the MSVC CRT: we only read
#elif defined(_MSC_VER)
#pragma warning(push)
#pragma warning(disable : 4996)
#endif
    const char* v = std::getenv(name);
#if defined(__clang__)
#pragma clang diagnostic pop
#elif defined(_MSC_VER)
#pragma warning(pop)
#endif
    return v ? env_flag_value(v) : unset;
}

}  // namespace nx
