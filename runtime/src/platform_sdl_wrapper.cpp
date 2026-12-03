// The Windows host's settings-screen half: the settings screen's hooks (volume, controller) and the
// input tail that stays in C++ (the settings screen, NFP and amiibo). The window, input (every
// controller SDL knows), its Vulkan surface and the main thread's event loop live in Rust
// (crates/runtime/src/platform/sdl); this file only runs the host's main-thread work.
#include <cstdint>
#include <cstring>
#include <deque>
#include <functional>
#include <mutex>

#include <SDL3/SDL.h>

#include <nx/game.h>
#include <nx/runtime.h>

#include "platform.h"
#include "host_guard.h"

#include <acnh_runtime.h>

#include "nfp_host.h"
#include "ui/amiibo_importer.h"
#include "ui/ui.h"

namespace nx {
void olsc_backup_on_exit();  // hle_olsc.cpp
void game_clock_save();     // time.rs: a faster clock's gained time into config.ini
}

namespace nx::plat {

namespace {

// Work for the main thread, queued from other threads and run between event polls.
std::mutex g_main_lock;
std::deque<std::function<void()>> g_main_work;

SDL_Window* g_window = nullptr;  // the Rust SDL loop sets it (acnh_platform_host_set_sdl_window)

}  // namespace

// ---- the per-host callbacks the Rust SDL loop uses ------------------------------------------------------------

extern "C" void acnh_platform_host_set_sdl_window(void* window) {
    g_window = static_cast<SDL_Window*>(window);
}

extern "C" void acnh_platform_host_drain_main_work() try {
    std::deque<std::function<void()>> work;
    {
        std::lock_guard lk(g_main_lock);
        work.swap(g_main_work);
    }
    for (auto& fn : work) fn();
} NX_HOST_GUARD_CATCH("acnh_platform_host_drain_main_work")

extern "C" void acnh_platform_host_on_quit() try {
    nx::olsc_backup_on_exit();
    nx::game_clock_save();
} NX_HOST_GUARD_CATCH("acnh_platform_host_on_quit")

void screen_size(uint32_t& w, uint32_t& h) { window_size(w, h); }
float default_render_scale() { return 1.0f; }
// No save sync inside the game here: the launcher syncs (platform.h, SaveSync).
SaveSync save_sync_status() { return {}; }
bool save_sync_now() { return false; }
bool save_sync_set_up() { return false; }

// ---- the per-host input callbacks the Rust SDL loop uses ------------------------------------------------------

extern "C" uint64_t acnh_platform_host_ui_key_buttons(int32_t key) try { return nx::ui::ui_key_buttons(key); } NX_HOST_GUARD_CATCH("acnh_platform_host_ui_key_buttons")

extern "C" bool acnh_platform_host_ui_text_field() try { return nx::ui::ui_text_field(); } NX_HOST_GUARD_CATCH("acnh_platform_host_ui_text_field")

// Player 1's settings-screen tail of the sample. The keyboard, its USB report and the modifiers come from Rust; this
// takes the screen's input and says whether it took it.
extern "C" bool acnh_platform_host_input_tail(AcnhPadState* p1, uint64_t ui_keys, uint8_t* usb, uint64_t* mods,
                                              bool* controls) try {
    PadState& p = *reinterpret_cast<PadState*>(p1);
    const bool focused = g_window && (SDL_GetWindowFlags(g_window) & SDL_WINDOW_INPUT_FOCUS);
    if (focused && nx::ui::ui_visible()) nx::ui::amiibo_importer_poll();
    nx::nfp_host::poll();
    // The settings screen takes the input while it is open (and watches for its Minus + Plus combo).
    ui_keys &= ~p.buttons;
    p.buttons |= ui_keys;
    bool ui = nx::ui::ui_pad(p.buttons, p.lx, p.ly, ui_keys);
    p.buttons = nx::ui::ui_filter_game_buttons(p.buttons, ui);
    if (ui) {
        std::memset(usb, 0, 32);
        *mods = 0;
    }
    *controls = false;
    return ui;
} NX_HOST_GUARD_CATCH("acnh_platform_host_input_tail")

}  // namespace nx::plat
