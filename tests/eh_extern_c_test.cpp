// Issue #682: the static build's guest longjmp is a C++ `throw nx::LongJmp` out of an `extern "C"` function
// (acnh_loader_call, a hook, an HLE function). With /EHsc the compiler may assume such a function never throws and
// drop the caller's `catch (const nx::LongJmp&)`; the Windows build uses /EHs. This test builds like the player:
// the thrower is in another translation unit (eh_extern_c_thrower.cpp) and the caller sees an extern "C" declaration.
// Exit code 0: every case passed.
#include <cstdio>

#include <nx/cpu.h>

extern "C" void eh_test_throw_longjmp(unsigned long long buf, unsigned long long val);
extern "C" void eh_test_call(void (*fn)(unsigned long long, unsigned long long));

namespace {
int g_failed = 0;
void expect(bool ok, const char* what) {
    if (!ok) std::printf("FAIL: %s\n", what), g_failed++;
}
}  // namespace

int main() {
    bool caught = false;
    unsigned long long buf = 0, val = 0;
    try {
        eh_test_throw_longjmp(0x1234, 7);
    } catch (const nx::LongJmp& j) {
        caught = true;
        buf = j.buf;
        val = j.val;
    }
    expect(caught && buf == 0x1234 && val == 7, "a LongJmp thrown by an extern \"C\" function reaches the caller's catch");

    caught = false;
    try {
        eh_test_call(&eh_test_throw_longjmp);
    } catch (const nx::LongJmp& j) {
        caught = j.buf == 0x55 && j.val == 9;
    }
    expect(caught, "a LongJmp thrown through two extern \"C\" frames reaches the catch");
    return g_failed ? 1 : 0;
}
