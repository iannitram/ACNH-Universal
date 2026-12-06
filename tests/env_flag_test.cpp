// nx/env_flag.h: the one rule for boolean NX_* switches (#752). The same values as crates/envflag's tests.
#include "nx/env_flag.h"

#include <cstdio>
#include <cstdlib>
#include <initializer_list>

static int g_failed = 0;
#define CHECK(c) ((c) ? void() : void((std::printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #c), g_failed++)))

static void put(const char* name, const char* value) {
#if defined(_WIN32)
    _putenv_s(name, value ? value : "");  // an empty value removes it
#else
    if (value) setenv(name, value, 1);
    else unsetenv(name);
#endif
}

int main() {
    for (const char* off : {"", " ", "0", "false", "FALSE", "False", "off", "OFF", "Off", "no", "NO", "No", " 0 ", "off\n"})
        if (nx::env_flag_value(off)) std::printf("FAIL: \"%s\" should be off\n", off), g_failed++;
    for (const char* on : {"1", "true", "TRUE", "on", "On", "yes", "YES", "2", "00", "01", "10", "-1", "anything", "0x0",
                           "nope", "offline", "learn"})
        if (!nx::env_flag_value(on)) std::printf("FAIL: \"%s\" should be on\n", on), g_failed++;
    CHECK(!nx::env_flag_value(nullptr));

    // Unset: the caller's default, so each switch keeps the one it had.
    const char* name = "NX_ENV_FLAG_TEST_752";
    put(name, nullptr);
    CHECK(!nx::env_flag(name));
    CHECK(nx::env_flag(name, true));
    // Set: the value decides, whatever the default (NX_HEADLESS=0 is off, NX_HEADLESS=1 on).
    put(name, "0");
    CHECK(!nx::env_flag(name) && !nx::env_flag(name, true));
    put(name, "1");
    CHECK(nx::env_flag(name) && nx::env_flag(name, true));
    put(name, "Off");
    CHECK(!nx::env_flag(name, true));
    put(name, "yes");
    CHECK(nx::env_flag(name, false));
    put(name, nullptr);

    std::printf(g_failed ? "%d checks failed\n" : "env_flag: ok\n", g_failed);
    return g_failed != 0;
}
