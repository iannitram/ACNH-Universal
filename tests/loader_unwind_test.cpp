// Issue #682: the static build's guest longjmp is a C++ `throw LongJmp`; it must be able to unwind
// back through the Rust `extern "C-unwind"` frames of the loader (a hook, a call, an HLE function and the
// host's longjmp callback) instead of aborting ("panic in a function that cannot unwind").
#include <cstdio>

#include <nx/cpu.h>
#include <nx/runtime.h>

#include <acnh_runtime.h>  // after nx/: it #defines the R_AARCH64_* names nx/module.h declares

namespace {
extern "C" void throw_longjmp(AcnhCpu*) { throw nx::LongJmp{0, 1}; }
extern "C" void host_longjmp(uint64_t buf, uint64_t val) { throw nx::LongJmp{buf, val}; }

bool check(const char* what, bool ok) {
    if (!ok) std::fprintf(stderr, "a LongJmp did not cross the Rust C-unwind frames: %s\n", what);
    return ok;
}
}  // namespace

int main() {
    AcnhLoaderLayout layout{};
    layout.module_base = nx::kModuleBase;
    layout.thunk_base = 0x100000000ull;
    layout.thunk_size = 0x1000;
    acnh_loader_set_layout(&layout);

    AcnhLoaderHost host{};
    host.game_longjmp = host_longjmp;
    acnh_loader_set_host(&host);

    bool ok = true;

    // A hook (the recompiled code's nx_hook) that throws.
    acnh_loader_register_hook(0, &throw_longjmp);
    {
        bool caught = false;
        try {
            acnh_loader_hook(nullptr, nx::kModuleBase);
        } catch (const nx::LongJmp&) {
            caught = true;
        }
        ok &= check("acnh_loader_hook", caught);
    }

    // A call (nx::call) into an HLE function (a C++ one, through a thunk) that throws.
    AcnhCpu cpu{};
    {
        const uint64_t thunk = acnh_loader_hle_address_or("loader_unwind_test_throw", &throw_longjmp);
        bool caught = false;
        try {
            acnh_loader_call(&cpu, thunk);
        } catch (const nx::LongJmp&) {
            caught = true;
        }
        ok &= check("acnh_loader_call into a C++ HLE function", caught);
    }

    // The guest's own longjmp: nx::call -> the Rust longjmp HLE function -> the host's game_longjmp callback,
    // which throws. This is the chain of the crash in the issue.
    {
        const uint64_t thunk = acnh_loader_hle_address_or("longjmp", &throw_longjmp);
        cpu.x[0] = 0x1234;
        cpu.x[1] = 7;
        bool caught = false;
        uint64_t buf = 0, val = 0;
        try {
            acnh_loader_call(&cpu, thunk);
        } catch (const nx::LongJmp& j) {
            caught = true;
            buf = j.buf;
            val = j.val;
        }
        ok &= check("acnh_loader_call into the guest longjmp", caught && buf == 0x1234 && val == 7);
    }
    return ok ? 0 : 1;
}
