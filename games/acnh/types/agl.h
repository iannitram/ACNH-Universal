/**
 * @file agl.h
 * @brief Guest AArch64 memory layouts for Nintendo's `agl::lyr` rendering layer manager (`Layer`, `Renderer`).
 *
 * Used by ultrawide (`nvn_ultrawide.cpp`) and temporal AA (`nvn_temporal.cpp`) hooks to distinguish 3D world
 * cameras (`c3D_Main`) from 2D UI layers (`c2D_Main`, `c2D_Post`) and apply aspect/jitter adjustments cleanly.
 */
#pragma once

#include <cstddef>
#include <cstdint>

#include "sead.h"

namespace agl::lyr {

struct Layer {
    uint8_t _unk_0[0x78];
    sead::LookAtCamera* camera;
    sead::PerspectiveProjection* projection;  // a 3D layer's; the 2D ones' is not one
};
static_assert(offsetof(Layer, projection) == 0x80);

// Its layers are c3D_Main, c2D_Back, c3D_UI, c2D_Main, c2D_Post, c2D_Debug.
struct Renderer {
    uint8_t _unk_0[0x20];
    int32_t layer_capacity;
    uint8_t _pad_24[0x4];
    Layer** layers;
};
static_assert(offsetof(Renderer, layer_capacity) == 0x20);
static_assert(offsetof(Renderer, layers) == 0x28);

}  // namespace agl::lyr
