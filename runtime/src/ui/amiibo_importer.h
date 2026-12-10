/**
 * @file amiibo_importer.h
 * @brief In-game Amiibo `.bin` tag picker and virtual `nn::nfp` loader tab (`settings.cpp`).
 *
 * Coordinates asynchronous file selection between the presenter thread (`settings_page_amiibo`) and the main event thread (`amiibo_importer_poll`).
 */
#pragma once

namespace nx::ui {

// Settings tab (settings.cpp): load a virtual Amiibo for nn::nfp.
void settings_page_amiibo(float scale);
void amiibo_importer_poll();  // main thread: the file picker's answer (does nothing unless a pick is pending)

}  // namespace nx::ui
