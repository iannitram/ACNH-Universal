// The throwing half of eh_extern_c_test.cpp: its own translation unit, so the caller sees only the declaration.
#include <nx/cpu.h>

extern "C" void eh_test_throw_longjmp(unsigned long long buf, unsigned long long val) { throw nx::LongJmp{buf, val}; }

// The same through a function pointer, as acnh_loader_call's callers reach the loader.
extern "C" void eh_test_call(void (*fn)(unsigned long long, unsigned long long)) { fn(0x55, 9); }
