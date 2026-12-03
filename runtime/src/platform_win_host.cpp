// The Windows host glue: the C++ the Rust entry point, crash handler and SDL loop call. The window,
// input, audio and event loop live in Rust (crates/runtime/src/platform/sdl); the OS calls in
// crates/runtime/src/platform/windows.rs. Here is what must stay C++: the settings-screen hooks, the
// config/loader/boot calls, the guest dump (nx::current_cpu, describe, backtrace), and SDL's
// window-class registration.
//
// The entry point, crash handler and hardware watchpoints are in
// crates/runtime/src/platform/windows_main.rs (issue #657).
//
// Every extern "C" function here is called from Rust, which cannot unwind a C++ exception (issue #682): each is
// a function-try-block with NX_HOST_GUARD_CATCH (host_guard.h), which ends a std::exception or a stray nx::LongJmp in
// nx::fatal (a message, then the process ends). Nothing else is caught. The crash report's own calls
// (dump_guest, log_recent_files, watch_value, log) instead drop the exception and carry on with the report.
#include <cstdio>
#include <cstring>
#include <deque>
#include <functional>
#include <mutex>
#include <string>

#include <SDL3/SDL.h>
#define SDL_MAIN_HANDLED  // SDL_RegisterApp only: main() is the Rust runtime's
#include <SDL3/SDL_main.h>

#include <nx/game.h>
#include <nx/runtime.h>

#include "kernel.h"
#include "config.h"
#include "bug_report.h"
#include "platform.h"
#include "host_guard.h"

#include <acnh_runtime.h>

#include "nfp_host.h"
#include "ui/amiibo_importer.h"
#include "ui/ui.h"

namespace nx {
void boot();
void olsc_backup_on_exit();  // hle_olsc.cpp
void game_clock_save();      // time.rs: a faster clock's gained time into config.ini
}  // namespace nx

namespace nx::plat {

namespace {

// Work for the main thread, queued from other threads and run between event polls.
std::mutex g_main_lock;
std::deque<std::function<void()>> g_main_work;

SDL_Window* g_window = nullptr;  // the Rust SDL loop sets it (acnh_platform_host_set_sdl_window)

// The crash handler and the WATCH handler run on a faulting thread: an exception from the report's own C++ is
// dropped (the report goes on) rather than ending in nx::fatal, which would log into a handler already in a fault.
template <class F>
void report_step(F&& f) noexcept {
    try {
        f();
    } catch (const std::exception&) {
    } catch (const nx::LongJmp&) {
    }
}

}  // namespace

bool profile(const int64_t*, const uint64_t* const*, size_t, int, const std::string&) { return false; }

void log_line(const char* line) { std::fprintf(stderr, "%s\n", line); }

std::string device_locale() { return ""; }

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
std::string default_video_mode() { return "docked"; }
// No save sync inside the game here: the launcher syncs (platform.h, SaveSync).
SaveSync save_sync_status() { return {}; }
bool save_sync_now() { return false; }
bool save_sync_set_up() { return false; }

// ---- the per-host input callbacks the Rust SDL loop uses ------------------------------------------------------

extern "C" uint64_t acnh_platform_host_ui_key_buttons(int32_t key) try {
    return nx::ui::ui_key_buttons(key);
} NX_HOST_GUARD_CATCH("acnh_platform_host_ui_key_buttons")

extern "C" bool acnh_platform_host_ui_text_field() try {
    return nx::ui::ui_text_field();
} NX_HOST_GUARD_CATCH("acnh_platform_host_ui_text_field")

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

// ---- entry calls the Rust main and crash handler make ----------------------------------------------------------

extern "C" bool acnh_platform_host_config_apply() try {
    nx::config_apply();  // config.ini -> NX_* defaults, before anything reads them (config.h)
    return true;
} NX_HOST_GUARD_CATCH("acnh_platform_host_config_apply")

// A throw while writing the report (NX_REPORT) ends the process through nx::fatal, as the old C++ main's uncaught
// throw did: the game never boots on from it.
extern "C" bool acnh_platform_host_report_mode() try {
    return nx::report_mode();
} NX_HOST_GUARD_CATCH("acnh_platform_host_report_mode")

// A throw while loading ends in nx::fatal with its text, in place of the loader's own explanation.
extern "C" bool acnh_platform_host_load_game() try {
#ifdef NX_GAME_DYNAMIC
    return load_game_or_explain();  // files_wrapper.cpp
#else
    return true;
#endif
} NX_HOST_GUARD_CATCH("acnh_platform_host_load_game")

extern "C" void acnh_platform_host_game_thread() {
    try {
        nx::boot();
    } catch (const nx::LongJmp& j) {
        nx::fatal("longjmp to buffer %llx with no setjmp frame", (unsigned long long)j.buf);
    } catch (const std::exception& e) {
        nx::fatal("host exception: %s", e.what());
    }
}

extern "C" void acnh_platform_host_start_memory_guard() try {
    start_memory_guard();
} NX_HOST_GUARD_CATCH("acnh_platform_host_start_memory_guard")

namespace {
void dump_guest() {
    nx::CPU& c = nx::current_cpu();
    nx::log("  guest lr %s  sp %llx  tpidr %llx  tpidrro %llx", nx::describe(c.x[30]).c_str(),
            (unsigned long long)c.x[31], (unsigned long long)c.tpidr, (unsigned long long)c.tpidrro);
    for (int k = 0; k < 32; k += 4)
        nx::log("  x%-2d %016llx %016llx %016llx %016llx", k, (unsigned long long)c.x[k],
                (unsigned long long)c.x[k + 1], (unsigned long long)c.x[k + 2], (unsigned long long)c.x[k + 3]);
    nx::backtrace(c);
}
}  // namespace

// The guest registers and its backtrace, as the C++ crash handler logged them.
extern "C" void acnh_platform_host_dump_guest() {
    report_step([] { dump_guest(); });
}

extern "C" void acnh_platform_host_log_recent_files() {
    report_step([] { nx::log_recent_files(); });
}

// The watched guest word (NX_WATCH): the write-watch handler logs what it now holds.
extern "C" uint64_t acnh_platform_host_watch_value(uint64_t addr) {
    uint64_t v = 0;
    report_step([&] { v = nx::ld<uint64_t>(addr); });
    return v;
}

// The game's id (nx::game::kInfo.id): the exe's name in the crash and WATCH lines.
extern "C" size_t acnh_platform_host_game_id(char* out, size_t cap) {
    const char* id = nx::game::kInfo.id;
    const size_t n = std::strlen(id);
    if (out && cap) {
        const size_t k = n < cap - 1 ? n : cap - 1;
        std::memcpy(out, id, k);
        out[k] = '\0';
    }
    return n;
}

// The window class stays "<game title>Recomp": tools/capture.ps1 finds the window by it.
extern "C" void acnh_platform_host_register_app() try {
    std::string cls = std::string(nx::game::kInfo.title) + "Recomp";
    SDL_RegisterApp(cls.c_str(), 0, nullptr);
} NX_HOST_GUARD_CATCH("acnh_platform_host_register_app")

// One log line through nx::log, for the Rust crash handler and watchpoint (which must not take a lock
// before a fault).
extern "C" void acnh_platform_host_log(const char* line) {
    if (line) report_step([&] { nx::log("%s", line); });
}

}  // namespace nx::plat

namespace nx {
void cpu_profile_register(const char*) {}  // the sampling profiler is macOS and Linux only (cpu_profile.cpp)
}  // namespace nx
