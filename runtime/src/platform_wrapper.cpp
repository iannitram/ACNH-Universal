/**
 * @file platform_wrapper.cpp
 * @brief Thin C++ FFI forwarding layer for `nx::plat::*` -> `crates/runtime/src/platform/` (`acnh_platform_*`).
 *
 * Bridges the cross-platform `nx::plat` interface (`runtime/src/platform.h`) to the Rust platform
 * subsystem (`mod.rs`, `sdl/`, POSIX/macOS, `windows.rs`, `thermal.rs`, `perf_hint.rs`):
 *   - Windowing, native file pickers, Vulkan surface creation, SDL audio, and controller input on
 *     desktop/iOS SDL3 hosts.
 *   - Virtual-memory reservation (`reserve`, `commit`, `decommit`), guest thread lifecycle, high-res
 *     monotonic clocks, and UTF-8 `FILE*` helpers across Unix, macOS/iOS, and Windows.
 *   - Thermal/ADPF/KGSL host delegation on Android (with OS-specific NDK/sysfs glue isolated in
 *     `runtime/src/host/platform_android_thermal.cpp`).
 */
#include "platform.h"

#include <array>
#include <cstdint>
#include <cstdlib>
#include <mutex>
#include <string>

#include <nx/runtime.h>
#include <acnh_runtime.h>

#include "host/ffi_helpers.h"
#include "host/platform_android_thermal.h"
#include "host_guard.h"

#if !defined(__ANDROID__)
#include <SDL3/SDL.h>
#include <nx/game.h>

#include "brand.h"
#include "ui/ui.h"

#ifndef NX_VERSION_STRING
#define NX_VERSION_STRING "dev"
#endif
#endif

namespace nx::plat {

namespace {

uint64_t host_monotonic_ns() { return monotonic_ns(); }

/** @brief Lazily register the C++ `AcnhPlatformHost` callback table with `crates/runtime` once. */
void ensure_host() {
    static std::once_flag once;
    std::call_once(once, [] {
        AcnhPlatformHost h{};
        h.log = nx::guarded<nx::ffi::host_log>;
        h.monotonic_ns = nx::guarded<host_monotonic_ns>;
#if defined(__ANDROID__)
        detail::populate_android_platform_host(h);
#endif
        acnh_platform_set_host(&h);
    });
}

}  // namespace

// ---- Shared nx::plat::* forwards to Rust --------------------------------------------------------

bool headless() { return acnh_platform_headless(); }
bool make_dirs(const std::string& path) { return acnh_platform_make_dirs(path.c_str()); }
void set_master_volume(float v) { acnh_platform_set_master_volume(v); }
int display_refresh_hz() { return acnh_platform_display_refresh_hz(); }

#if !defined(__ANDROID__)

std::string setting(const std::string& key) {
    return nx::ffi::read_two_pass_string([&](char* buf, size_t cap) {
        return acnh_platform_setting(key.c_str(), buf, cap);
    });
}

bool window_minimized() { return acnh_platform_window_minimized(); }
void window_size(uint32_t& w, uint32_t& h) { acnh_platform_window_size(&w, &h); }

// ---- Window, pickers, and SDL3 host forwards (`crates/runtime/src/platform/sdl`) ----------------

void* create_window() { return acnh_platform_create_window(); }
void release_window(void* w) { acnh_platform_release_window(w); }
void picture_shown() { acnh_platform_picture_shown(); }
uint64_t window_generation() { return acnh_platform_window_generation(); }
uint64_t window_shown_count() { return acnh_platform_window_shown_count(); }
uint64_t display_generation() { return acnh_platform_display_generation(); }
void display_changed() { acnh_platform_display_changed(); }
void set_fullscreen(bool on) { acnh_platform_set_fullscreen(on); }
void show_fatal(const char* text) { acnh_platform_show_fatal(text); }
void open_path(const std::string& path) { acnh_platform_open_path(path.c_str()); }

uint32_t pick_path(bool zip, const std::string& title) { return acnh_platform_pick_path(zip, title.c_str()); }
uint32_t pick_file(const std::string& title, const char* extension) {
    return acnh_platform_pick_file(title.c_str(), extension);
}

bool pick_result(uint32_t id, std::string& path) {
    std::array<char, 4096> buf{};
    size_t n = 0;
    if (!acnh_platform_pick_result(id, buf.data(), buf.size(), &n)) return false;
    if (n < buf.size()) {
        path.assign(buf.data(), n);
    } else {
        path.resize(n + 1);
        acnh_platform_pick_result(id, path.data(), path.size(), &n);
        path.resize(n);
    }
    return true;
}

void* vulkan_get_instance_proc_addr() { return acnh_platform_vulkan_get_instance_proc_addr(); }
const char* vulkan_surface_extension() { return acnh_platform_vulkan_surface_extension(); }
int vulkan_create_surface(void* instance, void* native_window, uint64_t* surface, void* gipa) {
    return acnh_platform_vulkan_create_surface(instance, native_window, surface, gipa);
}

bool sdl_start() { return acnh_platform_sdl_start(); }
[[noreturn]] void sdl_main_loop() {
    acnh_platform_sdl_main_loop();  // cbindgen emits extern "C" without [[noreturn]]; never returns
    std::abort();
}
void* sdl_native_window() { return acnh_platform_sdl_native_window(); }

// ---- Audio (`crates/runtime/src/platform/sdl/audio.rs`; Android uses AAudio directly) -----------

bool audio_open(AudioDone done, int channels) { return acnh_platform_audio_open(done, channels); }
bool audio_submit(const void* data, size_t bytes, void* ctx) { return acnh_platform_audio_submit(data, bytes, ctx); }
uint32_t audio_queued() { return acnh_platform_audio_queued(); }
void audio_pause(bool paused) { acnh_platform_audio_pause(paused); }

// ---- Memory, threads, time, and files (`crates/runtime/src/platform/{unix,windows}.rs`) ---------

#if (defined(__linux__) && !defined(__ANDROID__)) || defined(__APPLE__) || defined(_WIN32)
bool reserve(uint64_t addr, uint64_t size) { return acnh_platform_reserve(addr, size); }
bool commit(uint64_t addr, uint64_t size) { return acnh_platform_commit(addr, size); }
void decommit(uint64_t addr, uint64_t size) { acnh_platform_decommit(addr, size); }
void start_thread(ThreadFn fn, void* arg, size_t stack_size) { acnh_platform_start_thread(fn, arg, stack_size); }

[[noreturn]] void exit_thread() {
    acnh_platform_exit_thread();
    std::abort();
}

[[noreturn]] void exit_process(int code) {
    acnh_platform_exit_process(code);
    std::abort();
}

void sleep_ns(int64_t ns) { acnh_platform_sleep_ns(ns); }
void yield() { acnh_platform_yield(); }
void set_thread_name(const char* name) { acnh_platform_set_thread_name(name); }
int64_t current_thread_id() { return acnh_platform_current_thread_id(); }
uint64_t monotonic_ns() { return acnh_platform_monotonic_ns(); }

uint64_t read_at(FILE* f, int64_t off, void* buf, uint64_t size) {
    return acnh_platform_read_at(f, off, buf, size);
}

std::string data_root() {
    return nx::ffi::read_two_pass_string([](char* buf, size_t cap) {
        return acnh_platform_data_root(nx::game::kInfo.pc_data_root, buf, cap);
    });
}
#endif

#if defined(_WIN32)
uint64_t wait_vblank() { return acnh_platform_wait_vblank(); }
void tune_process() { acnh_platform_tune_process(); }
FILE* fopen_utf8(const std::string& path, const char* mode) {
    return static_cast<FILE*>(acnh_platform_fopen_utf8(path.c_str(), mode));
}
int64_t ftell64(FILE* f) { return acnh_platform_ftell64(f); }
int fseek64(FILE* f, int64_t off, int origin) { return acnh_platform_fseek64(f, off, origin); }
#endif

#if defined(__APPLE__) && TARGET_OS_IPHONE
// iOS save-relay status & Sync Now (`crates/runtime/src/relay_ios.rs`), declared directly so iOS builds
// do not require `acnh_runtime.h` when checking relay hooks alone.
extern "C" void acnh_platform_save_sync_status(bool* offered, int* ready, int* outcome, int64_t* last, char* service,
                                                size_t cap, bool* can_set_up);
extern "C" bool acnh_platform_save_sync_now();
extern "C" bool acnh_platform_save_sync_set_up();

SaveSync save_sync_status() {
    SaveSync s;
    char service[64] = {};
    acnh_platform_save_sync_status(&s.offered, &s.ready, &s.outcome, &s.last_unix, service, sizeof service,
                                   &s.can_set_up);
    s.service = service;
    return s;
}
bool save_sync_now() { return acnh_platform_save_sync_now(); }
bool save_sync_set_up() { return acnh_platform_save_sync_set_up(); }
#endif

#if defined(__APPLE__) && !TARGET_OS_IPHONE
void thread_cpu_watch() { acnh_platform_thread_cpu_watch(); }  // NX_THREAD_CPU
#endif

// ---- Reverse C-ABI hooks invoked by the Rust SDL main loop --------------------------------------

extern "C" void acnh_platform_host_ui_event(const void* event) try {
    nx::ui::ui_event(*static_cast<const SDL_Event*>(event));
} NX_HOST_GUARD_CATCH("acnh_platform_host_ui_event")

extern "C" size_t acnh_platform_host_window_title(char* out, size_t cap) try {
    const std::string title = nx_game_window_title(nx::game::kInfo.title);
    return nx::ffi::copy_str_full_size(title, out, cap);
} NX_HOST_GUARD_CATCH("acnh_platform_host_window_title")

extern "C" void acnh_platform_host_set_window_icon(void* window) try {
    set_window_icon(static_cast<SDL_Window*>(window));
} NX_HOST_GUARD_CATCH("acnh_platform_host_set_window_icon")

extern "C" void acnh_platform_host_set_app_metadata() try {
    SDL_SetAppMetadata("ACNH Universal", NX_VERSION_STRING, "io.github.acnhrecomp");
} NX_HOST_GUARD_CATCH("acnh_platform_host_set_app_metadata")

extern "C" [[noreturn]] void acnh_platform_host_exit_process(int code) { exit_process(code); }

// ---- Gamepad input & rumble (`crates/runtime/src/platform/sdl/pads.rs`) -------------------------

void read_pad(PadState& p) { acnh_platform_read_pad(reinterpret_cast<AcnhPadState*>(&p)); }

bool read_player_pad(int index, PadState& p) {
    return acnh_platform_read_player_pad(index, reinterpret_cast<AcnhPadState*>(&p));
}

void rumble(float low_freq, float high_freq, uint32_t duration_ms) {
    acnh_platform_rumble(low_freq, high_freq, duration_ms);
}

std::string controller_name() {
    return nx::ffi::read_two_pass_string(acnh_platform_controller_name);
}

std::string controller_kind() {
    return nx::ffi::read_two_pass_string(acnh_platform_controller_kind);
}
#endif  // !defined(__ANDROID__)

// ---- Thermal, dynamic render scale, and ADPF performance hints ----------------------------------

int thermal_mode() {
#if defined(__ANDROID__)
    ensure_host();
    return acnh_platform_thermal_mode();
#else
    return 0;
#endif
}

double thermal_adpf_share(int mode) {
#if defined(__ANDROID__)
    return acnh_platform_thermal_adpf_share(mode);
#else
    (void)mode;
    return 0.0;
#endif
}

float thermal_headroom() {
#if defined(__ANDROID__)
    ensure_host();
    return acnh_platform_thermal_headroom();
#else
    return -1.0f;
#endif
}

void thermal_start() {
#if defined(__ANDROID__)
    ensure_host();
    detail::android_thermal_start();
#endif
}

void thermal_pause(bool paused) {
#if defined(__ANDROID__)
    detail::android_thermal_pause(paused);
#else
    (void)paused;
#endif
}

float dynamic_render_scale() {
#if defined(__ANDROID__)
    return acnh_platform_dynamic_render_scale();
#else
    return 1.0f;
#endif
}

void frame_period(int64_t ns) {
#if defined(__ANDROID__)
    acnh_platform_frame_period(ns);
#else
    (void)ns;
#endif
}

int64_t frame_period_ns() {
#if defined(__ANDROID__)
    return acnh_platform_frame_period_ns();
#else
    return 0;
#endif
}

void frame_replay_work(int64_t ns) {
#if defined(__ANDROID__)
    acnh_platform_frame_replay_work(ns);
#else
    (void)ns;
#endif
}

int64_t frame_replay_work_ns() {
#if defined(__ANDROID__)
    return acnh_platform_frame_replay_work_ns();
#else
    return 0;
#endif
}

void thermal_main_work(int64_t ns) {
#if defined(__ANDROID__)
    acnh_platform_thermal_main_work(ns);
#else
    (void)ns;
#endif
}

void thermal_frame(uint64_t interval_ns) {
#if defined(__ANDROID__)
    acnh_platform_thermal_frame(interval_ns);
#else
    (void)interval_ns;
#endif
}

void gpu_turbo() {
#if defined(__ANDROID__)
    ensure_host();
    acnh_platform_gpu_turbo();
#endif
}

void perf_hint_thread() {
#if defined(__ANDROID__)
    ensure_host();
    detail::android_perf_hint_thread();
#endif
}

void perf_hint_frame(int64_t ns) {
#if defined(__ANDROID__)
    ensure_host();
    detail::android_perf_hint_frame(ns);
#else
    (void)ns;
#endif
}

}  // namespace nx::plat
