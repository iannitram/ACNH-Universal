/**
 * @file game.cpp
 * @brief Animal Crossing: New Horizons (`01006F8002326000`) title descriptor, version detection, memory budget patching, and NookKit virtual file injection.
 *
 * Implements `nx::game::kInfo` and lifecycle hooks (`after_init`, `renderer_start`, `first_frame`): fingerprints the
 * loaded NSO version (`1.0.0`, `2.0.7`, `3.0.2`, `3.0.3`, or unknown fallback), shifts `cOthers` memory into `cSys` /
 * `cScene`, activates version-specific redundant-clear elision (`bind_clears`), and applies NookKit mod patches.
 */
#include <atomic>
#include <cstdlib>
#include <cstring>

#include <nx/game.h>
#include <nx/guest.h>
#include <nx/runtime.h>

#include "acnh_types.h"
#include "budget.h"

namespace nx {

const game::Info game::kInfo = {"acnh", "Animal Crossing: New Horizons", 0x01006F8002326000ull,
                                "io.github.acnhrecomp", "private/acnh",
                                0 /* main.npdm: no system resource */,
                                // guiTouchManager::update (main+31c3b50) moves every touch 15 up: the UI then hits
                                // what the mouse points at.
                                15};

namespace {

uint64_t main_base() {
    const LoadedModule* m = module_at(find_symbol("nnMain"));
    return m ? m->base : 0;
}

// The known build whose budget table is in place (read before widen_budgets changes it), or null.
const BudgetTable* budget_build() {
    static const BudgetTable* found = [] {
        const LoadedModule* m = module_at(find_symbol("nnMain"));
        if (!m) return static_cast<const BudgetTable*>(nullptr);
        uint64_t base = m->base;
        for (const BudgetTable& b : kBudgetTables) {
            if (b.offset + sizeof b.values > m->size) continue;  // a smaller main (1.0.0 ends before 3.0.2's table)
            bool same = std::memcmp(as<void>(base + b.offset), b.values, sizeof b.values) == 0;
            if (same && b.code_at) same = ld<uint32_t>(base + b.code_at) == b.code_word;
            if (same) return &b;
        }
        return static_cast<const BudgetTable*>(nullptr);
    }();
    return found;
}

void widen_budgets(const BudgetTable& b) {
    auto* table = as<uint64_t>(main_base() + b.offset);
    const BudgetValues v = budget_values(b);
    table[0] = v.sys;
    if (b.scene_extra) {
        table[4] = v.scene;
        log("acnh %s: cScene budget %#llx -> %#llx (from cOthers)", b.version,
            (unsigned long long)b.values[4], (unsigned long long)v.scene);
    }
    table[5] = v.others;
    log("acnh %s: cSys budget %#llx -> %#llx (from cOthers)", b.version, (unsigned long long)b.values[0],
        (unsigned long long)v.sys);
}

}  // namespace

// The engine's "clear on bind" (3.0.2: main+37fb390; 2.0.7: colour main+2741c90, depth main+2741ef0) clears a render
// target every time a pass binds it: colour from main+37fb4fc, depth/stencil from main+37fb744 (2.0.7: main+2741e20,
// main+2742070). It keeps a "cleared" bit per target; on the console the bit is reset by state the GPU keeps, here
// every re-bind clears again. Kept every time:
//  - a re-bind of the HDR target wiped the UI captures drawn into it before (a black screen): those colour clears
//    are dropped (NX_SKIP_CLEAR_AT);
//  - a re-bind of the scene's depth wiped the depth pre-pass, and the colour pass (depth EQUAL) drew the back wall
//    over the characters: only the first depth clear of each target in a frame is kept (NX_CLEAR_ONCE_AT,
//    runtime/src/nvn/nvn_cmd.cpp).
// 2.0.7 keeps its colour clears once per frame too: dropped altogether, the character creator's preview target was
// never cleared and the character left a trail as it moved.
// Either variable set by hand (empty: off) overrides these.
void bind_clears(const BudgetTable& b) {
#if defined(_WIN32)
    if (!std::getenv("NX_SKIP_CLEAR_AT")) _putenv_s("NX_SKIP_CLEAR_AT", b.skip_clear_at);
    if (!std::getenv("NX_CLEAR_ONCE_AT")) _putenv_s("NX_CLEAR_ONCE_AT", b.clear_once_at);
#else
    setenv("NX_SKIP_CLEAR_AT", b.skip_clear_at, 0);
    setenv("NX_CLEAR_ONCE_AT", b.clear_once_at, 0);
#endif
}

// The job workers (sead threads made by the factory at main+6c5b20, vtable main+4816770) register with Havok on a
// message (calc_, main+6d6514): if the Phive singleton exists (main+5a05378), they call its system's thread setup
// ([[[g]+8]+8]->vtable[0x20]) and keep the answer at this+0x18c (-1 until then, so the next message retries). The
// main thread publishes the singleton (main+3dfc120, in main+3dfc044) and only then builds the system (g->init,
// main+3dfc2a8: the 32 MB PhiveSystemHeap and Havok's memory router, ~3 ms here) and stores it at g+8. A worker
// that wakes in between loaded g+8 = null and faulted on address 8 (1 run in ~12, while the Nook Inc. scene loads).
// The wakeups come from the job queue (TrySendMessageQueue at main+3e42c08: the main thread and the workers wake
// idle workers); on the console the workers own cores 1 and 2 and a stale wakeup is handled within microseconds, here
// a host thread under load is woken milliseconds late and lands in that window. Hooked on the null check
// (cbz x8 at main+6d659c, x8 = g): a half-built singleton counts as no singleton, as the game's own physics step
// already does (main+3e01a98 tests g+8).
static void phive_half_built(CPU& c) {
    if (c.x[8] && !as<acnh::Phive>(c.x[8])->system) {
        c.x[8] = 0;
        static std::atomic<int> seen{0};
        if (seen++ < 4) log("acnh: a job worker woke while the Phive singleton is half built: its Havok setup waits");
    }
}
NX_HOOK(0x6d659c, phive_half_built);

void game::after_init() {
    const BudgetTable* b = budget_build();
    if (b) widen_budgets(*b);
    else log("acnh: memory budget table of this build not known: left alone (docs/VERSIONS.md)");
    if (b) bind_clears(*b);
    else log("acnh: main is not a known build: the clear-on-bind fix is left out (docs/VERSIONS.md)");
}
void game::renderer_start() {}
void game::first_frame() {}

}  // namespace nx
