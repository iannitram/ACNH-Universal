// Boolean NX_* environment switches (issue #752).
//
// One rule for every on/off switch: 0, false, off, no or an empty value mean off, any other value means on,
// ignoring case and surrounding spaces. An unset switch takes the default its caller passes, so each switch
// keeps the default it had when it only checked "is it set". The Rust crates read their switches through
// crates/envflag (acnh-envflag), which follows the same rule; tests/env_flag_test.cpp and that crate's tests
// check the same values.
#pragma once

#include <cstdlib>
#include <cstring>

namespace nx {

// true unless value is one of the off words (0, false, off, no) or empty. nullptr counts as empty.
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

// The switch name: `unset` when it is not in the environment, else its value through env_flag_value.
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
