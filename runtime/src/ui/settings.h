/**
 * @file settings.h
 * @brief Entry points between the Vulkan ImGui frame wrapper (`ui.cpp`) and the settings pages (`settings.cpp`).
 *
 * Exposes overlay drawing (`settings_draw`), startup shortcut hints (`settings_hint`), live HDR tuning (`hdr_panel_draw`), and post-save-import quit locking (`settings_must_quit`).
 */
#pragma once

struct ImFont;

namespace nx::ui {

void settings_show_online();  // the next time the screen opens: its Online page
void settings_must_quit();    // any thread: from now on the screen only offers to quit (see g_must_quit)
bool settings_swapping();      // an import or a restore is changing the save files
bool settings_quit_pending();  // that is so: the screen stays open
void settings_nav_item();      // the widget just drawn joins the controller navigation, with the focus ring
bool settings_draw(float scale, ImFont* title, float opening);  // false once the player closed the screen
void settings_hint(float scale, float t);           // the "F1: settings" hint, t seconds into its showing (< 0: not yet)
void hdr_panel_draw(float scale);                   // F2: the HDR settings in a small window over the game

}  // namespace nx::ui
