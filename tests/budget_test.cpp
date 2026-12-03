// The memory budget fix (games/acnh/budget.h). Standalone:
//   c++ -std=c++20 -Igames/acnh tests/budget_test.cpp
// or through CMake (-DNX_TESTS=ON, ctest). Exit code 0: every case passed.
#include <cstdio>
#include <cstring>

#include "budget.h"

namespace {

int g_failed = 0;
void expect(bool ok, const char* what, int line) {
    if (!ok) std::printf("FAIL line %d: %s\n", line, what), g_failed++;
}
#define EXPECT(x) expect((x), #x, __LINE__)

constexpr uint64_t kMiB = 1ull << 20;

const nx::BudgetTable* table_for(const char* version) {
    for (const nx::BudgetTable& b : nx::kBudgetTables)
        if (std::strcmp(b.version, version) == 0) return &b;
    return nullptr;
}

uint64_t sum(const uint64_t (&values)[6]) {
    uint64_t total = 0;
    for (uint64_t v : values) total += v;
    return total;
}

void moved(const char* version, uint64_t scene_extra) {
    const nx::BudgetTable* b = table_for(version);
    EXPECT(b != nullptr);
    if (!b) return;
    const nx::BudgetValues v = nx::budget_values(*b);
    EXPECT(b->scene_extra == scene_extra);
    EXPECT(v.sys == b->values[0] + 64 * kMiB);
    EXPECT(v.scene == b->values[4] + scene_extra);
    EXPECT(v.others == b->values[5] - 64 * kMiB - scene_extra);
    EXPECT(v.sys + b->values[1] + b->values[2] + b->values[3] + v.scene + v.others == sum(b->values));
}

void check() {
    moved("3.0.3", 8 * kMiB);
    moved("3.0.2", 0);
    moved("2.0.7", 0);
    // 1.0.0 has no scene extra either (only its cSys moves).
    moved("1.0.0", 0);
}

}  // namespace

int main() {
    check();
    if (g_failed) {
        std::printf("%d failed\n", g_failed);
        return 1;
    }
    std::printf("ok\n");
    return 0;
}
