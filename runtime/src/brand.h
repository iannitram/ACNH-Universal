// The name players see: "ACNH Universal" (#401; upstream is now Project Dodo). Shown text only:
// window titles, dialogs, shortcuts, the bug report. The executables, the app id io.github.acnhrecomp, the data and
// config folders, the release assets and the repository keep their acnhrecomp names, so installed copies, saves and
// the 0.11.0 updater keep working.
#pragma once

#include <string>

#define NX_PRODUCT_NAME "ACNH Universal"

// The game's window: "ACNH Universal — Animal Crossing: New Horizons" (the dash as UTF-8 bytes, whatever the compiler's
// source code page).
inline std::string nx_game_window_title(const char* game) { return std::string(NX_PRODUCT_NAME " \xE2\x80\x94 ") + game; }
