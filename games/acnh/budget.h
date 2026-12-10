/**
 * @file budget.h
 * @brief Per-version ACNH `sead` heap budget tables (`1.0.0`, `2.0.7`, `3.0.2`, `3.0.3`) and reallocation arithmetic.
 *
 * ACNH partitions its main heap into fixed sub-budgets (`cSys`, `cGfx`, `cRes`, `cSnd`, `cScene`, and remainder
 * `cOthers`). Because host OS thread scheduling differs from Horizon's cooperative core pinning, transient task
 * heaps in `cSys` overlap before trimming and exhaust `AppSysHeap` during boot; we shift `64 MiB` (`kSysExtra`)
 * from `cOthers` into `cSys` (plus `8 MiB` into `cScene` on 3.0.3 for Kapp'n's open-sea cloud vertex buffers).
 * Matching the exact read-only table bytes also fingerprints which ACNH update is loaded at runtime.
 */
#ifndef NX_GAMES_ACNH_BUDGET_H
#define NX_GAMES_ACNH_BUDGET_H

#include <cstdint>

namespace nx {

// The engine splits its memory into fixed budgets, a table in main's read-only data (3.0.2: main+0x404d658):
// cSys, cGfx, cRes, cSnd, cScene, cOthers (the last one is created with size 0: whatever is left).
// cSys runs out here before the title (AppSysHeap, created last in cSys with "the rest", is ~11 MB and a 3.8 MB
// allocation fails, main+1450630): the engine creates task heaps in cSys with "the rest" too and trims them when
// the task is done, and our threads do not run in the console's order, so a heap is created while another is not
// trimmed yet. 64 MiB move from cOthers (1.6 GB, a remainder) to cSys. The same table, at another address and with
// 1 MB less cSys, makes 2.0.7 fail the same 3.8 MB allocation (main+abbf84). Applied only where a known build's table
// holds its own values, which is also how the runtime tells the builds apart (budget_build, bind_clears).
struct BudgetTable {
    const char* version;
    uint64_t offset;      // in main
    uint64_t values[6];   // cSys, cGfx, cRes, cSnd, cScene, cOthers
    const char* skip_clear_at;   // clear-on-bind sites whose clears are dropped (lr of the clear call), bind_clears
    const char* clear_once_at;   // and those kept once per frame for each target
    uint64_t code_at = 0;        // where the table alone does not tell the build: a word of main's code there
    uint32_t code_word = 0;
    uint64_t scene_extra = 0;    // moved from cOthers into cScene (Kapp'n's boat tour)
};
constexpr BudgetTable kBudgetTables[] = {
    // 3.0.3: 3.0.2's table at 3.0.2's address, its code 0x10 further from main+31c3b50 on (games/acnh/v3_0_3.cpp):
    // told apart by the model animation's fmul s8, s1, s0 (3.0.2: main+38b2b34). Kapp'n's open-sea cloud drawer
    // allocates two sets of 90,000 vertices (12 + 8 + 16 bytes each), plus a 4-byte index per vertex, from cScene.
    {"3.0.3", 0x404d658, {0xa8df000, 0x9900000, 0x4a271f8, 0x900000, 0x23d00000, 0x65e00000},
     "37fb50c", "37fb754", 0x38b2b44, 0x1e200828, 8ull << 20},
    {"3.0.2", 0x404d658, {0xa8df000, 0x9900000, 0x4a271f8, 0x900000, 0x23d00000, 0x65e00000},
     "37fb4fc", "37fb744"},
    {"2.0.7", 0x39906a8, {0xa7df000, 0x9900000, 0x4a271f8, 0x900000, 0x23d00000, 0x65e00000},
     "", "2741e20,2742070"},
    // 1.0.0: the same table with more cSys and less cGfx/cOthers; its clear helpers are 2.0.7's (main+19ca240,
    // main+19ca4a0), found by their code.
    {"1.0.0", 0x29d4de0, {0xc0df000, 0xa000000, 0x42271f8, 0x8100000, 0x22c00000, 0x607b2000},
     "", "19ca3d0,19ca620"},
};
constexpr uint64_t kSysExtra = 64ull << 20;

struct BudgetValues {
    uint64_t sys;
    uint64_t scene;
    uint64_t others;
};

// The three budgets the fixes move memory between, after they are applied.
constexpr BudgetValues budget_values(const BudgetTable& b) {
    return {b.values[0] + kSysExtra, b.values[4] + b.scene_extra,
            b.values[5] - kSysExtra - b.scene_extra};
}

}  // namespace nx

#endif
