/**
 * @file mtl_shaders.h
 * @brief SPIR-V to Metal Shading Language (MSL 3.0) cross-compiler interface (`docs/NATIVE_METAL.md`).
 *
 * Converts offline-translated Maxwell->SPIR-V shaders (post runtime SPIR-V patching) directly into MSL 3.0
 * using SPIRV-Cross with Tier 1 argument buffers (`[[buffer(k)]]` per descriptor set `k`), bypassing Vulkan
 * and MoltenVK on the native macOS Metal path.
 */
#pragma once

#include <cstdint>
#include <string>
#include <vector>

namespace nx::mtl {

/** @brief Pipeline stage selector for SPIR-V -> MSL translation (`Geometry` is rejected cleanly). */
enum class Stage { Vertex, Fragment, Compute, Geometry };

/** @brief Cross-compiled MSL 3.0 source string, cleansed entry-point symbol, or error diagnostic. */
struct MslShader {
    std::string source;      // MSL 3.0
    std::string entry;       // the entry point's name in `source` (SPIRV-Cross renames main)
    std::string error;       // set when the conversion failed (source then empty)
};

// SPIR-V -> MSL with the backend's resource layout: descriptor set k -> argument buffer [[buffer(k)]].
// Geometry and tessellation stages have no Metal equivalent: an error (MoltenVK lacks them as well).
/** @brief Cross-compile a patched SPIR-V binary into MSL 3.0 with argument-buffer descriptor sets `[[buffer(0..3)]]`. */
MslShader msl_from_spirv(const std::vector<uint32_t>& spirv, Stage stage);

}  // namespace nx::mtl
