/**
 * @file brand.h
 * @brief Canonical user-facing product name (`"ACNH Universal"`) and window-title helper (`#401`).
 *
 * Centralizes display branding across desktop windows, dialogs, bug reports, and UI headers while leaving internal compatibility identifiers intact.
 */
#pragma once

#include <string>

#define NX_PRODUCT_NAME "ACNH Universal"

// The game's window: "ACNH Universal — Animal Crossing: New Horizons" (the dash as UTF-8 bytes, whatever the compiler's
// source code page).
inline std::string nx_game_window_title(const char* game) { return std::string(NX_PRODUCT_NAME " \xE2\x80\x94 ") + game; }
