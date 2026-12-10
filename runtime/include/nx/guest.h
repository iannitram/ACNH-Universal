/**
 * @file guest.h
 * @brief Zero-copy typed overlays over identity-mapped 64-bit guest memory (`nx::as<T>`).
 *
 * Because guest virtual addresses are valid 64-bit little-endian host pointers within the reserved guest window,
 * SDK and engine structures (`sead::*`, `agl::*`, `nn::ui2d::*`, `Lp::UI::*`) can be inspected in place via
 * `reinterpret_cast`. Intentionally separated from `nx/cpu.h` so adding new game struct definitions never alters
 * `NX_GAME_ABI`.
 */
#pragma once

#include <cstddef>
#include <cstdint>

static_assert(sizeof(void*) == 8, "guest structures hold 64-bit pointers");

namespace nx {

/** @brief Reinterpret a 64-bit guest virtual address directly as a typed pointer `T*` in host memory. */
template <typename T>
T* as(uint64_t address) {
    return reinterpret_cast<T*>(address);
}

/** @brief AArch64 ABI frame-pointer (`x29`) chain node (`{previous_fp, return_lr}`). */
struct FrameRecord {
    const FrameRecord* previous;
    uint64_t lr;
};

}  // namespace nx
