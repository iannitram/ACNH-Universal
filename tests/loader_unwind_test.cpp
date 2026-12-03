// Issue #682: the static build's guest longjmp is a C++ `throw LongJmp`; it must be able to unwind
// back through a Rust `extern "C-unwind"` frame (the loader's hooks) instead of aborting.
#include <cstdio>

#include <acnh_runtime.h>
#include <nx/cpu.h>
#include <nx/runtime.h>

namespace {
extern "C" void throw_longjmp(AcnhCpu*) { throw nx::LongJmp{0, 1}; }
}  // namespace

int main() {
    AcnhLoaderLayout layout{};
    layout.module_base = kModuleBase;
    acnh_loader_set_layout(&layout);
    acnh_loader_register_hook(0, &throw_longjmp);

    bool caught = false;
    try {
        acnh_loader_hook(nullptr, kModuleBase);
    } catch (const nx::LongJmp&) {
        caught = true;
    }
    if (!caught) {
        std::fprintf(stderr, "a LongJmp did not cross the Rust C-unwind frame\n");
        return 1;
    }
    return 0;
}
