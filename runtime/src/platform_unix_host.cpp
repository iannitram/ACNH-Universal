// The Linux, macOS and iOS host glue shared by the Unix players: the C++ the Rust SDL loop and the
// Rust entry point call. The window, input sampling, audio and the event loop live in Rust
// (crates/runtime/src/platform/sdl); the OS calls in crates/runtime/src/platform/unix.rs. Here is
// what must stay C++: the settings-screen and touch hooks, the config/loader/boot calls, the iPad's
// `game_root` (choose_game_root) and the crash dump (dladdr, the guest registers, nx::backtrace).
//
// The per-OS entry point and crash handler are in crates/runtime/src/platform/unix_main.rs (Linux,
// macOS and iOS).
#include <dlfcn.h>
#include <signal.h>
#if defined(__APPLE__)
#include <TargetConditionals.h>
#else
#define TARGET_OS_IPHONE 0
#endif
#include <cstdlib>
#include <cstring>
#include <deque>
#include <filesystem>
#include <functional>
#include <mutex>
#include <string>

#include <SDL3/SDL.h>
#if TARGET_OS_IPHONE
#include <SDL3/SDL_main.h>  // the UIKit main, which runs the Rust player as SDL_main
#endif

#include <nx/runtime.h>

#include "kernel.h"
#include "config.h"
#include "nfp_host.h"
#include "ui/amiibo_importer.h"
#include "ui/ui.h"
#include "bug_report.h"
#include "platform.h"
#include "host_guard.h"
#include "device_class.h"
#if defined(__APPLE__) && !TARGET_OS_IPHONE
#include "test_virtual_pad.h"  // TEST ONLY: the scripted gamepad (test_virtual_pad.cpp)
#endif
#if TARGET_OS_IPHONE
#include "touch_input.h"
#endif

#include <acnh_runtime.h>

namespace nx {
void boot();
void cpu_profile_register(const char* name);  // cpu_profile.cpp
void olsc_backup_on_exit();                   // hle_olsc.cpp
void game_clock_save();                       // time.rs: a faster clock's gained time into config.ini
}  // namespace nx

#if TARGET_OS_IPHONE
// The Rust half's final save-sync push (crates/runtime/src/relay_ios.rs).
extern "C" void acnh_relay_after_game(const char* data_root);
// The small .ipa's downloaded game (runtime/src/appgame_ios.mm, issue #231).
extern "C" const char* nx_appgame_game_dir();
// Whether this is an iPad (runtime/src/appgame_ios.mm, issue #693).
extern "C" bool nx_ios_is_ipad();
#endif

namespace nx::plat {

namespace {

// Work for the main thread (rumble), queued from other threads and run between event polls.
std::mutex g_main_lock;
std::deque<std::function<void()>> g_main_work;

SDL_Window* g_window = nullptr;  // the Rust SDL loop sets it (acnh_platform_host_set_sdl_window)

}  // namespace

bool profile(const int64_t*, const uint64_t* const*, size_t, int, const std::string&) { return false; }  // use perf

// ---- files and output -----------------------------------------------------------------------------------------

FILE* fopen_utf8(const std::string& path, const char* mode) { return std::fopen(path.c_str(), mode); }
int64_t ftell64(FILE* f) { return ftello(f); }
int fseek64(FILE* f, int64_t off, int origin) { return fseeko(f, off, origin); }

void log_line(const char* line) { std::fprintf(stderr, "%s\n", line); }

std::string device_locale() { return ""; }

// The game inside the app (Contents/Resources/game on the Mac, ACNH.app/game on the iPad), or NX_GAME_ROOT from the
// launcher; the iPad falls back to the game it downloaded at first start, and the data root otherwise (a development
// build).
#if defined(__APPLE__) && !TARGET_OS_IPHONE
std::string game_root() {
    const char* base = SDL_GetBasePath();
    const auto is_file = [](const std::string& path) {
        std::error_code ec;
        return std::filesystem::is_regular_file(std::filesystem::u8path(path), ec);
    };
    return choose_game_root(std::getenv("NX_GAME_ROOT"), true, base ? base : "", is_file, data_root());
}
#elif TARGET_OS_IPHONE
std::string game_root() {
    const char* base = SDL_GetBasePath();
    const auto is_file = [](const std::string& path) {
        std::error_code ec;
        return std::filesystem::is_regular_file(std::filesystem::u8path(path), ec);
    };
    // The game the app downloaded at first start, when the .ipa has none (appgame_ios.mm, issue #231).
    return choose_game_root(std::getenv("NX_GAME_ROOT"), true, base ? base : "", is_file, data_root(),
                            nx_appgame_game_dir());
}
#endif

#if TARGET_OS_IPHONE
// The iPad's pre-boot check in Rust reads the root (crates/runtime/src/platform/unix_main.rs).
extern "C" size_t acnh_platform_host_game_root(char* out, size_t cap) try {
    const std::string root = game_root();
    if (out && cap) {
        const size_t n = root.size() < cap - 1 ? root.size() : cap - 1;
        if (n) std::memcpy(out, root.data(), n);
        out[n] = '\0';
    }
    return root.size();
} NX_HOST_GUARD_CATCH("acnh_platform_host_game_root")

// The iPad's pre-boot failure, in the same words the player always used (nx::fatal logs and exits).
extern "C" void acnh_platform_host_fatal(const char* text) { nx::fatal("%s", text ? text : ""); }
#endif

// ---- window ---------------------------------------------------------------------------------------------------
// The window, its Vulkan surface and the event loop live in Rust (crates/runtime/src/platform/sdl). The host keeps
// only what its vblank tick needs.

uint64_t wait_vblank() { return 0; }  // no display vblank to wait on here: services/fonts_vi.rs keeps its timed tick

void screen_size(uint32_t& w, uint32_t& h) { window_size(w, h); }
float default_render_scale() { return 1.0f; }
#if TARGET_OS_IPHONE
// video.mode as started before config.ini: NX_HANDHELD from the launch environment, or the device class's (#693).
static bool g_started_handheld = false;
#endif
std::string default_video_mode() {
#if TARGET_OS_IPHONE
    return g_started_handheld ? "handheld" : "docked";
#else
    return "docked";
#endif
}
#if !TARGET_OS_IPHONE
// No save sync inside the game on the Mac: the launcher syncs (platform.h, SaveSync). The iPad's is in
// platform_wrapper.cpp, over the relay's Rust exports.
SaveSync save_sync_status() { return {}; }
bool save_sync_now() { return false; }
bool save_sync_set_up() { return false; }
#endif

#if TARGET_OS_IPHONE
// The on-screen touch controls (touch_input.cpp): the window's size and safe area, how many controllers are connected
// (SDL counts the ones waiting to join and the ones that have), and the settings screen taking the fingers while it is open.
void sample_touch_state() {
    if (!g_window) return;
    int w = 0, h = 0;
    SDL_Rect safe{};
    SDL_GetWindowSize(g_window, &w, &h);
    nx::plat::touch::Insets in;
    if (SDL_GetWindowSafeArea(g_window, &safe) && safe.w > 0 && safe.h > 0)
        in = {float(safe.x), float(safe.y), float(w - safe.x - safe.w), float(h - safe.y - safe.h)};
    nx::plat::touch_input_screen(float(w), float(h), in);
    nx::plat::touch_input_set_controllers(SDL_HasGamepad() ? 1 : 0);
    if (nx::ui::ui_visible()) nx::plat::touch_input_clear();
}

// The drawn touch controls over the picture (touch_input.cpp).
size_t touch_overlay(OverlayShape* out, size_t max) { return touch_input_overlay(out, max); }
#endif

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
#if TARGET_OS_IPHONE
    // The final push, once the game's clock is saved (the Rust half claims it once).
    if (const char* root = std::getenv("NX_DATA_ROOT")) acnh_relay_after_game(root);
#endif
} NX_HOST_GUARD_CATCH("acnh_platform_host_on_quit")

// Before the pads are read each turn: the scripted test gamepad's due steps (TEST ONLY, test_virtual_pad.cpp). SDL
// sends their events at the next pump. The Linux host has no pre-input work.
extern "C" void acnh_platform_host_before_input() try {
#if defined(__APPLE__) && !TARGET_OS_IPHONE
    test_virtual_pad_poll();
#endif
} NX_HOST_GUARD_CATCH("acnh_platform_host_before_input")

extern "C" uint64_t acnh_platform_host_ui_key_buttons(int32_t key) try { return nx::ui::ui_key_buttons(key); } NX_HOST_GUARD_CATCH("acnh_platform_host_ui_key_buttons")

extern "C" bool acnh_platform_host_ui_text_field() try { return nx::ui::ui_text_field(); } NX_HOST_GUARD_CATCH("acnh_platform_host_ui_text_field")

// Player 1's settings-screen tail of the sample (and, on the iPad, the drawn touch controls). The keyboard, its USB
// report and the modifiers come from Rust; this takes the screen's input and says whether it took it.
extern "C" bool acnh_platform_host_input_tail(AcnhPadState* p1, uint64_t ui_keys, uint8_t* usb, uint64_t* mods,
                                              bool* controls) try {
    PadState& p = *reinterpret_cast<PadState*>(p1);
    const bool focused = g_window && (SDL_GetWindowFlags(g_window) & SDL_WINDOW_INPUT_FOCUS);
    if (focused && nx::ui::ui_visible()) nx::ui::amiibo_importer_poll();
    nx::nfp_host::poll();
#if TARGET_OS_IPHONE
    // The drawn touch controls (none while a controller is connected): their buttons and stick join player 1's pad. The
    // gear opens and closes the settings screen; it is not a pad button.
    sample_touch_state();
    nx::plat::touch_input_pad(p, monotonic_ns());
    {
        static bool gear_held = false;
        const bool gear = p.buttons & kSettingsButton;
        if (gear && !gear_held) nx::ui::ui_toggle();
        gear_held = gear;
        p.buttons &= ~kSettingsButton;
    }
#endif
    // The settings screen takes the input while it is open (and watches for its Minus + Plus combo).
    ui_keys &= ~p.buttons;
    p.buttons |= ui_keys;
    bool ui = nx::ui::ui_pad(p.buttons, p.lx, p.ly, ui_keys);
    p.buttons = nx::ui::ui_filter_game_buttons(p.buttons, ui);
    if (ui) {
        std::memset(usb, 0, 32);
        *mods = 0;
    }
#if TARGET_OS_IPHONE
    // With the drawn touch controls up, a finger is theirs: it does not also touch the console's screen.
    *controls = nx::plat::touch_input_active();
#else
    *controls = false;
#endif
    return ui;
} NX_HOST_GUARD_CATCH("acnh_platform_host_input_tail")

#if TARGET_OS_IPHONE
// Fingers: the drawn touch controls take them (a finger goes to the settings screen as the mouse SDL makes of it).
extern "C" void acnh_platform_host_touch_down(int64_t finger, float x, float y) try {
    sample_touch_state();
    if (!nx::ui::ui_visible()) touch_input_down(finger, x, y);
} NX_HOST_GUARD_CATCH("acnh_platform_host_touch_down")
extern "C" void acnh_platform_host_touch_move(int64_t finger, float x, float y) try { touch_input_move(finger, x, y); } NX_HOST_GUARD_CATCH("acnh_platform_host_touch_move")
extern "C" void acnh_platform_host_touch_up(int64_t finger) try { touch_input_up(finger); } NX_HOST_GUARD_CATCH("acnh_platform_host_touch_up")
// No end of a finger comes for the app that left the screen.
extern "C" void acnh_platform_host_touch_clear() try { touch_input_clear(); } NX_HOST_GUARD_CATCH("acnh_platform_host_touch_clear")
#endif

// ---- entry calls the Rust main makes ----------------------------------------------------------------------------

extern "C" bool acnh_platform_host_config_apply() try {
#if TARGET_OS_IPHONE
    // NX_HANDHELD=0 from the launch environment (a development run): docked, 1080p; services/am_set.rs tests only
    // whether the variable exists, so "0" must remove it. Otherwise the device class's target (#693): an iPad is
    // docked (1080p), an iPhone handheld (720p). config.ini's video.mode, applied next, still wins either way.
    const bool ipad = nx_ios_is_ipad();
    const auto c = classify_ios(ipad);
    const auto t = class_target(c);
    nx::log("ios: device class %s (%s): %s, %d fps", device_class_name(c), ipad ? "iPad" : "iPhone",
            t.docked ? "docked 1080p" : "handheld 720p", t.fps);
    if (const char* h = getenv("NX_HANDHELD"); h && h[0] == '0')
        unsetenv("NX_HANDHELD");
    else if (!t.docked)
        setenv("NX_HANDHELD", "1", 0);
    // Handheld as config_is_handheld reads the variable: "", "false" or "off" is docked, though the variable exists.
    const char* hv = getenv("NX_HANDHELD");
    g_started_handheld = hv && hv[0] && hv[0] != '0' && std::strcmp(hv, "false") != 0 && std::strcmp(hv, "off") != 0;
#endif
    nx::config_apply();  // config.ini -> NX_* defaults, before anything reads them (config.h)
    return true;
} NX_HOST_GUARD_CATCH("acnh_platform_host_config_apply")

extern "C" bool acnh_platform_host_report_mode() try { return nx::report_mode(); } NX_HOST_GUARD_CATCH("acnh_platform_host_report_mode")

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

extern "C" void acnh_platform_host_after_sdl_start() try {
#if defined(__APPLE__) && !TARGET_OS_IPHONE
    test_virtual_pad_start();  // TEST ONLY: NX_TEST_VIRTUAL_PAD, a scripted gamepad (test_virtual_pad.cpp)
#endif
} NX_HOST_GUARD_CATCH("acnh_platform_host_after_sdl_start")

extern "C" void acnh_platform_host_main_thread_named() try {
#if defined(__APPLE__)
    nx::cpu_profile_register("events");  // NX_CPU_PROFILE (cpu_profile.cpp)
#endif
} NX_HOST_GUARD_CATCH("acnh_platform_host_main_thread_named")

extern "C" void acnh_platform_host_start_memory_guard() try { start_memory_guard(); } NX_HOST_GUARD_CATCH("acnh_platform_host_start_memory_guard")

// A write-watch fault handled; otherwise the crash logged, exactly as the old host handlers did.
extern "C" bool acnh_platform_host_crash_dump(int sig, uint64_t pc, uint64_t data_addr) try {
    if ((sig == SIGSEGV || sig == SIGBUS) && write_watch_fault(reinterpret_cast<void*>(data_addr))) return true;
    Dl_info d{};
    dladdr(reinterpret_cast<void*>(pc), &d);
    nx::log("CRASH: signal %d at %s+%llx (%s), data address %llx", sig, d.dli_fname ? d.dli_fname : "?",
            (unsigned long long)(pc - uint64_t(d.dli_fbase)), d.dli_sname ? d.dli_sname : "?",
            (unsigned long long)data_addr);
    nx::CPU& c = nx::current_cpu();
    nx::log("  guest lr %s  sp %llx", nx::describe(c.x[30]).c_str(), (unsigned long long)c.x[31]);
    for (int k = 0; k < 32; k += 4)
        nx::log("  x%-2d %016llx %016llx %016llx %016llx", k, (unsigned long long)c.x[k], (unsigned long long)c.x[k + 1],
                (unsigned long long)c.x[k + 2], (unsigned long long)c.x[k + 3]);
    nx::backtrace(c);
    nx::log_recent_files();
    std::fflush(nullptr);
    return false;
} catch (const std::exception&) {
    // Inside the signal handler: not nx::fatal (it would exit, losing the signal and its core dump). Rust re-raises it.
    return false;
} catch (const nx::LongJmp&) {
    return false;
}

}  // namespace nx::plat
