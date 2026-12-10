/**
 * @file acnh_types.h
 * @brief Umbrella header exposing reverse-engineered ACNH 3.0.x engine and UI guest memory layouts (`agl`, `acnh`, `Lp::UI`, `nn::ui2d`, `sead`).
 *
 * All structures carry `static_assert(offsetof(...))` / `sizeof(...)` checks verified against AArch64 NSO disassembly
 * so hooks can dereference guest pointers directly in place via `nx::as<T>(guest_addr)`.
 */
#pragma once

#include "types/agl.h"
#include "types/game.h"
#include "types/lp.h"
#include "types/nn.h"
#include "types/sead.h"
