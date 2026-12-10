/**
 * @file game.h
 * @brief Per-title descriptor and lifecycle hooks implemented by `games/<NX_GAME>/game.cpp`.
 *
 * Keeps the core runtime (`runtime/` and `crates/runtime`) title-agnostic while letting each game specify its
 * Horizon `ProgramId`, `main.npdm` `system_resource_size` (enabling SDK 16 `VammManager` over the alias region),
 * touch screen bias, and startup patch hooks (`after_init`, `renderer_start`, `first_frame`).
 */
#pragma once

#include <cstdint>

namespace nx::game {

/** @brief Static metadata and Horizon NPDM resource parameters describing the target game. */
struct Info {
    const char* id;               // lowercase: CMake target, library, executable, log tag ("hades")
    const char* title;            // for the player: window title, Android data folder ("Hades")
    uint64_t program_id;          // svcGetInfo(ProgramId)
    const char* android_package;  // the APK's package (games/<game>/AndroidManifest.xml)
    const char* pc_data_root;     // PC: where analysis/ and extract/ are ("private/<game>")
    // main.npdm META +0x14. Non-zero enables nn::os virtual address memory (VammManager, SDK 16) over the alias
    // region; svcGetInfo(SystemResourceSizeTotal) reports it.
    uint64_t system_resource_size = 0;
    // Added to the y of touches read with GetTouchScreenStates (the 1280x720 screen): a game that moves touches up
    // to make up for the fingertip would miss where the mouse points by that much. Only for callers
    // that do (input/).
    uint32_t touch_y_bias = 0;
};
extern const Info kInfo;

/** @brief Invoked after NSO static constructors (`init_array`) finish and immediately before `nnMain`. */
void after_init();
/** @brief Invoked when the guest initializes its graphics backend so runtime overrides win over engine defaults. */
void renderer_start();
/** @brief Invoked once the first non-blank guest frame has been presented to the host swapchain. */
void first_frame();

}  // namespace nx::game
