// macOS host (Apple silicon): memory (mmap at fixed addresses), pthreads, an SDL3 window with a Metal layer for
// MoltenVK (VK_EXT_metal_surface), SDL3 gamepad + keyboard, SDL3 audio, a signal crash handler and main.
//
// Cocoa owns the main thread: main() starts the game (nx::boot) on its own thread and then runs the SDL event loop.
// Anything that touches the window (creating it, its Metal view) is done there; the game's threads ask for it and
// wait. Input is sampled on the main thread into a snapshot read_pad() copies.
//
// Data: NX_DATA_ROOT or games/<game>'s pc_data_root ("private/<game>"): analysis/{main,sdk}.bin, extract/romfs, user/.
// Settings: NX_<KEY> environment variables, as on Windows.
#include <TargetConditionals.h>
#include <dlfcn.h>
#include <pthread.h>
#include <cstdlib>
#include <mach/mach.h>
#if TARGET_OS_IPHONE
#include <mach/vm_map.h>
#else
#include <mach/mach_vm.h>
#endif
#include <mach/thread_switch.h>
#include <pthread/qos.h>
#include <sched.h>
#include <signal.h>
#include <sys/mman.h>
#include <time.h>
#include <sys/stat.h>
#include <unistd.h>

#include <algorithm>
#include <array>
#include <atomic>
#include <cctype>
#include <cerrno>
#include <chrono>
#include <climits>
#include <condition_variable>
#include <cstring>
#include <deque>
#include <filesystem>
#include <functional>
#include <map>
#include <mutex>
#include <string>
#include <thread>
#include <utility>
#include <vector>

#include <SDL3/SDL.h>
#if TARGET_OS_IPHONE
#include <SDL3/SDL_main.h>  // the UIKit main, which runs ours as SDL_main
#endif
#include <SDL3/SDL_metal.h>
#include <SDL3/SDL_vulkan.h>

#define VK_NO_PROTOTYPES
#define VK_USE_PLATFORM_METAL_EXT
#include <vulkan/vulkan.h>

#include <nx/game.h>
#include <nx/runtime.h>

#include "test_virtual_pad.h"
#include "touch_input.h"
#include "touch_layout.h"
#if TARGET_OS_IPHONE
// The small .ipa's first-start download (runtime/src/appgame_ios.mm; issue #231).
extern "C" bool nx_appgame_first_start();      // blocks until the game is installed (true) or given up (false)
extern "C" bool nx_appgame_game_matches();      // the downloaded game is of this app's build and runtime
extern "C" const char* nx_appgame_game_dir();  // Library/Application Support/game
#endif

#include "kernel.h"
#include "config.h"
#include "brand.h"
#include "nfp_host.h"
#include "ui/amiibo_importer.h"
#include "ui/ui.h"
#include "bug_report.h"
#include "glyph_layout.h"
#include "pad_keys.h"
#include "platform.h"

#include <acnh_runtime.h>

#include "sdl_audio_frame.h"
#include "sdl_audio_queue.h"

namespace nx {
void boot();
void cpu_profile_register(const char* name);  // cpu_profile.cpp
}

namespace nx {
void olsc_backup_on_exit();  // hle_olsc.cpp
void game_clock_save();     // game_clock.cpp: a faster clock's gained time into config.ini
}

namespace nx::plat {

namespace {

// Work for the main thread (window creation), run between event polls.
std::mutex g_main_lock;
std::deque<std::function<void()>> g_main_work;

void run_on_main(std::function<void()> fn) {
    if (pthread_main_np()) {
        fn();
        return;
    }
    std::mutex m;
    std::condition_variable cv;
    bool done = false;
    {
        std::lock_guard lk(g_main_lock);
        g_main_work.push_back([&] {
            fn();
            std::lock_guard l2(m);
            done = true;
            cv.notify_one();
        });
    }
    std::unique_lock lk(m);
    cv.wait(lk, [&] { return done; });
}

SDL_Window* g_window = nullptr;
SDL_MetalView g_view = nullptr;
void* g_layer = nullptr;  // CAMetalLayer*
std::atomic<uint64_t> g_shown_count{0};  // window_shown_count
bool g_occluded = false;

std::mutex g_pad_lock;
PadState g_pad;

}  // namespace
void update_refresh_hz();  // below, with display_refresh_hz

// ---- memory ---------------------------------------------------------------------------------------------------

// No MAP_FIXED_NOREPLACE on Darwin: ask for the address as a hint and give it back if the kernel chose another.
// macOS 27 ignores mmap's address hint below 0x70_0000_0000 (the mapping lands up there), and MAP_FIXED would
// silently replace whatever is already mapped. mach_vm_allocate (vm_allocate on iOS, where mach_vm.h is refused)
// with VM_FLAGS_FIXED takes the exact range or fails when any of it is in use.
bool reserve(uint64_t addr, uint64_t size) {
#if TARGET_OS_IPHONE
    vm_address_t a = addr;
    if (vm_allocate(mach_task_self(), &a, size, VM_FLAGS_FIXED) != KERN_SUCCESS) {
        vm_address_t r = addr;  // name what is in the way (svcs and the guest layout are in runtime.h)
        vm_size_t rs = 0;
        vm_region_basic_info_data_64_t info;
        mach_msg_type_number_t n = VM_REGION_BASIC_INFO_COUNT_64;
        mach_port_t obj;
        if (vm_region_64(mach_task_self(), &r, &rs, VM_REGION_BASIC_INFO_64, (vm_region_info_t)&info, &n, &obj) ==
            KERN_SUCCESS)
            nx::log("memory: %llx (+%llx) overlaps a mapping at %llx (+%llx)", (unsigned long long)addr,
                    (unsigned long long)size, (unsigned long long)r, (unsigned long long)rs);
        return false;
    }
    if (mprotect(reinterpret_cast<void*>(addr), size, PROT_NONE) != 0) {
        vm_deallocate(mach_task_self(), addr, size);
        return false;
    }
    return true;
#else
    mach_vm_address_t a = addr;
    if (mach_vm_allocate(mach_task_self(), &a, size, VM_FLAGS_FIXED) != KERN_SUCCESS) {
        mach_vm_address_t r = addr;  // name what is in the way (svcs and the guest layout are in runtime.h)
        mach_vm_size_t rs = 0;
        vm_region_basic_info_data_64_t info;
        mach_msg_type_number_t n = VM_REGION_BASIC_INFO_COUNT_64;
        mach_port_t obj;
        if (mach_vm_region(mach_task_self(), &r, &rs, VM_REGION_BASIC_INFO_64, (vm_region_info_t)&info, &n, &obj) ==
            KERN_SUCCESS)
            nx::log("memory: %llx (+%llx) overlaps a mapping at %llx (+%llx)", (unsigned long long)addr,
                    (unsigned long long)size, (unsigned long long)r, (unsigned long long)rs);
        return false;
    }
    if (mprotect(reinterpret_cast<void*>(addr), size, PROT_NONE) != 0) {
        mach_vm_deallocate(mach_task_self(), addr, size);
        return false;
    }
    return true;
#endif
}

bool commit(uint64_t addr, uint64_t size) {
    uint64_t page = uint64_t(getpagesize()) - 1;  // 16 KiB on Apple silicon
    uint64_t a = addr & ~page, e = (addr + size + page) & ~page;
    return mprotect(reinterpret_cast<void*>(a), e - a, PROT_READ | PROT_WRITE) == 0;
}

// The guest frees 4 KiB pages; Apple silicon pages are 16 KiB, and mprotect would take the neighbours of a partly
// freed page with it (SIGBUS in Wonder when nn::os's VAMM unmapped single pages). Only whole host pages are
// released; the freed part of a shared one is zeroed, which is what the guest would see if it maps it again.
void decommit(uint64_t addr, uint64_t size) {
    uint64_t page = uint64_t(getpagesize());
    uint64_t lo = (addr + page - 1) & ~(page - 1), hi = (addr + size) & ~(page - 1);
    if (lo >= hi) {
        std::memset(reinterpret_cast<void*>(addr), 0, size);
        return;
    }
    if (addr < lo) std::memset(reinterpret_cast<void*>(addr), 0, lo - addr);
    if (hi < addr + size) std::memset(reinterpret_cast<void*>(hi), 0, addr + size - hi);
    madvise(reinterpret_cast<void*>(lo), hi - lo, MADV_FREE);
    mprotect(reinterpret_cast<void*>(lo), hi - lo, PROT_NONE);
}

// ---- threads and time -----------------------------------------------------------------------------------------

struct ThreadStart {
    ThreadFn fn;
    void* arg;
};

static void* thread_entry(void* p) {
    ThreadStart s = *static_cast<ThreadStart*>(p);
    delete static_cast<ThreadStart*>(p);
    // The game's threads (render, jobs, audio) are latency critical: default QoS lets macOS run them on the M1's
    // efficiency cores and stretch their sleeps and wakeups.
    pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
    s.fn(s.arg);
    return nullptr;
}

void start_thread(ThreadFn fn, void* arg, size_t stack_size) {
    pthread_attr_t a;
    pthread_attr_init(&a);
    pthread_attr_setstacksize(&a, (stack_size + 0x3FFF) & ~size_t(0x3FFF));
    pthread_attr_setdetachstate(&a, PTHREAD_CREATE_DETACHED);
    pthread_t t;
    pthread_create(&t, &a, thread_entry, new ThreadStart{fn, arg});
    pthread_attr_destroy(&a);
}

void exit_thread() { pthread_exit(nullptr); }
void exit_process(int code) { _exit(code); }

void sleep_ns(int64_t ns) {
    timespec ts{time_t(ns / 1000000000), long(ns % 1000000000)};
    nanosleep(&ts, nullptr);
}

// macOS sched_yield drops the caller to priority 0 for a while: measured 20-180 us per call on the M1, and Wonder's
// job system yields after every job item and in its barriers, so the main thread spent ~60% of its frame there and
// the game's governor fell to 30 fps (docs/nvn/DEBUG.md #44). thread_switch with no hint (2-4 us) gives the core to
// another ready thread without that penalty. NX_YIELD=sched: the old call.
void yield() {
    static const bool sched = [] {
        const char* e = std::getenv("NX_YIELD");
        return e && std::strcmp(e, "sched") == 0;
    }();
    if (sched)
        sched_yield();
    else
        thread_switch(MACH_PORT_NULL, SWITCH_OPTION_NONE, 0);
}
void set_thread_name(const char* name) { pthread_setname_np(name); }  // Darwin: the calling thread only

int64_t current_thread_id() {
    uint64_t tid = 0;
    pthread_threadid_np(nullptr, &tid);
    return int64_t(tid);
}

bool profile(const int64_t*, const uint64_t* const*, size_t, int, const std::string&) { return false; }  // use Instruments

uint64_t monotonic_ns() { return clock_gettime_nsec_np(CLOCK_UPTIME_RAW); }

// ---- files and output -----------------------------------------------------------------------------------------

FILE* fopen_utf8(const std::string& path, const char* mode) { return std::fopen(path.c_str(), mode); }
int64_t ftell64(FILE* f) { return ftello(f); }
int fseek64(FILE* f, int64_t off, int origin) { return fseeko(f, off, origin); }

uint64_t read_at(FILE* f, int64_t off, void* buf, uint64_t size) {
    if (size > uint64_t(SSIZE_MAX)) return 0;  // the game passes -1 as "everything": fread read nothing
    int fd = fileno(f);
    uint64_t done = 0;
    while (done < size) {
        ssize_t n = pread(fd, static_cast<uint8_t*>(buf) + done, size_t(size - done), off + int64_t(done));
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) break;
        done += uint64_t(n);
    }
    return done;
}

void log_line(const char* line) { std::fprintf(stderr, "%s\n", line); }

std::string data_root() {
    const char* r = std::getenv("NX_DATA_ROOT");
    return r ? r : nx::game::kInfo.pc_data_root;
}

// The game inside the app (Contents/Resources/game on the Mac, ACNH.app/game on the iPad), or NX_GAME_ROOT from the
// launcher; the data root otherwise (a development build).
std::string game_root() {
    const char* base = SDL_GetBasePath();
    const auto is_file = [](const std::string& path) {
        std::error_code ec;
        return std::filesystem::is_regular_file(std::filesystem::u8path(path), ec);
    };
#if TARGET_OS_IPHONE
    // The game the app downloaded at first start, when the .ipa has none (appgame_ios.mm, issue #231).
    return choose_game_root(std::getenv("NX_GAME_ROOT"), true, base ? base : "", is_file, data_root(), nx_appgame_game_dir());
#else
    return choose_game_root(std::getenv("NX_GAME_ROOT"), true, base ? base : "", is_file, data_root());
#endif
}

std::string device_locale() { return ""; }

// ---- window ---------------------------------------------------------------------------------------------------

void* create_window() {
    run_on_main([] {
        if (g_window) return;
        int w = 1280, h = 720;
        std::string r = setting("resolution");
        if (!r.empty()) std::sscanf(r.c_str(), "%dx%d", &w, &h);
        g_window = SDL_CreateWindow(nx_game_window_title(nx::game::kInfo.title).c_str(), w, h,
                                    SDL_WINDOW_RESIZABLE | SDL_WINDOW_HIGH_PIXEL_DENSITY | SDL_WINDOW_METAL |
                                        (headless() ? SDL_WINDOW_HIDDEN : 0));
        if (!g_window) {
            log_line(SDL_GetError());
            return;
        }
        nx::plat::set_window_icon(g_window);
        if (!headless()) {
            SDL_RaiseWindow(g_window);  // without an app bundle it does not come to the front
            // The saved choice (video.fullscreen): the window opened in a window though the settings said full screen.
            if (setting("fullscreen") == "1") SDL_SetWindowFullscreen(g_window, true);
        }
        g_view = SDL_Metal_CreateView(g_window);
        g_layer = SDL_Metal_GetLayer(g_view);
        int pw = 0, ph = 0;
        SDL_GetWindowSizeInPixels(g_window, &pw, &ph);
        acnh_platform_window_set_size(uint32_t(pw), uint32_t(ph));
        update_refresh_hz();
    });
    return g_layer;  // the Vulkan surface is made from the CAMetalLayer, from any thread
}

void release_window(void*) {}
// The window is shown from the start here (the launcher's hand-over, NX_WINDOW_RECT, is Windows only).
void picture_shown() {}
uint64_t wait_vblank() { return 0; }  // no display vblank to wait on here: hle_vi.cpp keeps its timed tick
uint64_t display_generation() { return 0; }
uint64_t window_generation() { return 1; }
uint64_t window_shown_count() { return g_shown_count; }

void screen_size(uint32_t& w, uint32_t& h) { window_size(w, h); }
float default_render_scale() { return 1.0f; }
#if !TARGET_OS_IPHONE
// No save sync inside the game on the Mac: the launcher syncs (platform.h, SaveSync). The iPad's is below.
SaveSync save_sync_status() { return {}; }
bool save_sync_now() { return false; }
bool save_sync_set_up() { return false; }
#endif

// ---- input: first SDL gamepad + keyboard (sampled on the main thread) -----------------------------------------

// Input options from config.ini (the settings screen writes them), re-read when the config changes.
struct InputOptions {
    bool xbox_layout = false;  // confirm on the bottom face button (Xbox/PlayStation habit)
    bool layout_auto = true;   // input.layout auto: from the pad in hand (Nintendo's own: right; others: bottom)
    int deadzone = 7849;       // of 32767
    bool rumble = true;
    SDL_Scancode keys[22] = {};  // the order of kKeyNames
    SDL_Scancode keys2[22] = {};  // the second key of each (input.key2.<name>; none by default)
};
const char* const kKeyNames[22][2] = {
    {"move_up", "W"},     {"move_down", "S"},  {"move_left", "A"},  {"move_right", "D"},  {"cam_up", "I"},
    {"cam_down", "K"},    {"cam_left", "J"},   {"cam_right", "L"},  {"a", "Space"},       {"b", "Left Shift"},
    {"x", "X"},           {"y", "F"},          {"l", "Q"},          {"r", "E"},           {"zl", "Z"},
    {"zr", "C"},          {"plus", "Return"},  {"minus", "Escape"}, {"dpad_up", "Up"},    {"dpad_down", "Down"},
    {"dpad_left", "Left"}, {"dpad_right", "Right"},
};
// Nintendo's own pads (a Switch Pro Controller, Joy-Cons) keep A on the right face button; every other keeps confirm
// on the bottom one (input.layout auto).
// One test for "Nintendo's own pad", used for both the button mapping and the icon layout so they never differ: SDL's
// type name (switchpro, joyconleft, ...) or Nintendo's USB vendor id (adapters and licensed pads typed "standard").
static bool nintendo_type(SDL_GamepadType type, Uint16 vendor) {
    const char* t = SDL_GetGamepadStringForType(type);
    return nx::nintendo_pad_by(t ? t : "", vendor);
}
static bool nintendo_pad(SDL_Gamepad* pad) {
    return pad && nintendo_type(SDL_GetGamepadType(pad), SDL_GetGamepadVendor(pad));
}

const InputOptions& input_options() {
    static InputOptions o;
    static uint64_t gen = 0;
    if (uint64_t g = nx::config_generation(); g != gen) {
        gen = g;
        // "auto" (the default): confirm on the bottom face button unless the pad is Nintendo's own (controller_kind).
        // With "console" as the default an Xbox-labelled pad's A was the game's B: dialogue went on, menus chose
        // nothing (a Razer Kishi, 2026-11-23).
        const std::string layout = nx::config_get("input.layout", "auto");
        o.layout_auto = layout != "xbox" && layout != "console";
        o.xbox_layout = layout == "xbox";
        o.deadzone = std::clamp(nx::config_get_int("input.deadzone", 24), 5, 50) * 32767 / 100;
        o.rumble = nx::config_get_bool("input.rumble", true);
        for (int k = 0; k < 22; k++) {
            std::string name = nx::config_get(std::string("input.key.") + kKeyNames[k][0], kKeyNames[k][1]);
            SDL_Scancode sc = SDL_GetScancodeFromName(name.c_str());
            o.keys[k] = sc != SDL_SCANCODE_UNKNOWN ? sc : SDL_GetScancodeFromName(kKeyNames[k][1]);
            o.keys2[k] = SDL_GetScancodeFromName(nx::config_get(std::string("input.key2.") + kKeyNames[k][0], "").c_str());
        }
    }
    return o;
}

SDL_Gamepad* g_gamepad = nullptr;  // player 1's controller: the settings screen's name and icons, and rumble

// The kind of a pad from SDL's type for it: "xbox", "playstation", "switch" (the console's own pads, by SDL's name
// for their type: "switchpro", "joyconleft", ...) or "generic".
static std::string kind_of_type(SDL_GamepadType type, Uint16 vendor) {
    if (nintendo_type(type, vendor)) return "switch";
    switch (type) {
        case SDL_GAMEPAD_TYPE_XBOX360:
        case SDL_GAMEPAD_TYPE_XBOXONE: return "xbox";
        case SDL_GAMEPAD_TYPE_PS3:
        case SDL_GAMEPAD_TYPE_PS4:
        case SDL_GAMEPAD_TYPE_PS5: return "playstation";
        default: return "generic";
    }
}

// Player 1's controller, or before one has joined the first one connected: kind and name, kept for the other
// threads. The pad itself is the main thread's (sample_gamepads closes it on disconnect), so they read this copy.
namespace {
std::mutex g_pad_info_lock;
std::string g_pad_kind, g_pad_name;
bool g_pad_info_set = false;  // the main thread has looked (an empty kind then means no pad)
}  // namespace

static void cache_pad_info(SDL_Gamepad* pad) {
    std::string kind, name;
    if (pad) {
        kind = kind_of_type(SDL_GetGamepadType(pad), SDL_GetGamepadVendor(pad));
        const char* n = SDL_GetGamepadName(pad);
        name = n ? n : "";
    }
    std::lock_guard lk(g_pad_info_lock);
    g_pad_kind = std::move(kind);
    g_pad_name = std::move(name);
    g_pad_info_set = true;
}

// ---- several controllers, one per player (hle_hid.cpp reads players 2.. through read_player_pad) ---------------

namespace {
SDL_Gamepad* g_pads[kMaxPlayers] = {};  // the controller that holds each player
PadState g_players[kMaxPlayers];        // players 2..: their last sample, under g_pad_lock
bool g_player_on[kMaxPlayers] = {};
}  // namespace

// One controller's buttons and sticks, in the layout chosen in the settings.
static void read_gamepad(SDL_Gamepad* pad, const InputOptions& opt, PadState& p, bool guide_opens_settings = false) {
    // SDL names buttons by position (south/east/...). Console layout: the game's A is the east button, as on a
    // Switch controller. Xbox layout: A is the bottom one (confirm where Xbox and PlayStation players expect it).
    struct Map {
        SDL_GamepadButton b;
        uint64_t bit;
    };
    static const Map map[] = {
        {SDL_GAMEPAD_BUTTON_NORTH, kX},          {SDL_GAMEPAD_BUTTON_WEST, kY},
        {SDL_GAMEPAD_BUTTON_LEFT_SHOULDER, kL},  {SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER, kR},
        {SDL_GAMEPAD_BUTTON_START, kPlus},       {SDL_GAMEPAD_BUTTON_BACK, kMinus},
        {SDL_GAMEPAD_BUTTON_LEFT_STICK, kStickL}, {SDL_GAMEPAD_BUTTON_RIGHT_STICK, kStickR},
        {SDL_GAMEPAD_BUTTON_DPAD_LEFT, kLeft},   {SDL_GAMEPAD_BUTTON_DPAD_UP, kUp},
        {SDL_GAMEPAD_BUTTON_DPAD_RIGHT, kRight}, {SDL_GAMEPAD_BUTTON_DPAD_DOWN, kDown},
    };
    for (const Map& m : map)
        if (SDL_GetGamepadButton(pad, m.b)) p.buttons |= m.bit;
    // The Guide/Home button opens the settings screen, as Minus+Plus does (ui_pad). Player 1's pad only: ui_pad and
    // ui_filter_game_buttons act on that one, so on another player's pad the chord would reach the game.
    if (guide_opens_settings && SDL_GetGamepadButton(pad, SDL_GAMEPAD_BUTTON_GUIDE)) p.buttons |= kPlus | kMinus;
    bool east = SDL_GetGamepadButton(pad, SDL_GAMEPAD_BUTTON_EAST), south = SDL_GetGamepadButton(pad, SDL_GAMEPAD_BUTTON_SOUTH);
    const bool bottom_confirm = opt.layout_auto ? !nintendo_pad(pad) : opt.xbox_layout;
    if (bottom_confirm ? south : east) p.buttons |= kA;
    if (bottom_confirm ? east : south) p.buttons |= kB;
    if (SDL_GetGamepadAxis(pad, SDL_GAMEPAD_AXIS_LEFT_TRIGGER) > 12000) p.buttons |= kZL;
    if (SDL_GetGamepadAxis(pad, SDL_GAMEPAD_AXIS_RIGHT_TRIGGER) > 12000) p.buttons |= kZR;
    auto axis = [&](SDL_GamepadAxis a, bool invert) {
        int v = SDL_GetGamepadAxis(pad, a);
        if (v > -opt.deadzone && v < opt.deadzone) return 0;
        v = std::clamp(v, -kStickMax, kStickMax);
        return invert ? -v : v;
    };
    p.lx = axis(SDL_GAMEPAD_AXIS_LEFTX, false);
    p.ly = axis(SDL_GAMEPAD_AXIS_LEFTY, true);  // SDL: down is positive; Horizon: up is positive
    p.rx = axis(SDL_GAMEPAD_AXIS_RIGHTX, false);
    p.ry = axis(SDL_GAMEPAD_AXIS_RIGHTY, true);
}

// Controllers join as on the console: one that connects waits, the first to press a button becomes player 1, the
// next player 2, and so on, and each keeps its player while it stays connected. The press that joins is kept from
// the game until it is released.
static void sample_gamepads(const InputOptions& opt, PadState (&players)[kMaxPlayers]) {
    static std::vector<SDL_Gamepad*> waiting;
    static bool joining[kMaxPlayers] = {};
    for (int k = 0; k < kMaxPlayers; k++)
        if (g_pads[k] && !SDL_GamepadConnected(g_pads[k])) {
            nx::log("input: player %d's controller disconnected", k + 1);
            SDL_CloseGamepad(g_pads[k]);
            g_pads[k] = nullptr;
        }
    std::erase_if(waiting, [](SDL_Gamepad* pad) {
        if (SDL_GamepadConnected(pad)) return false;
        SDL_CloseGamepad(pad);
        return true;
    });
    static uint64_t next_scan = 0;  // new controllers: looked for 4 times a second, not on every loop
    if (monotonic_ns() >= next_scan) {
        next_scan = monotonic_ns() + 250'000'000;
        int n = 0;
        SDL_JoystickID* ids = SDL_GetGamepads(&n);
        for (int i = 0; ids && i < n; i++) {
            bool known = false;
            for (SDL_Gamepad* pad : g_pads) known |= pad && SDL_GetGamepadID(pad) == ids[i];
            for (SDL_Gamepad* pad : waiting) known |= SDL_GetGamepadID(pad) == ids[i];
            if (known) continue;
            if (SDL_Gamepad* pad = SDL_OpenGamepad(ids[i])) {
                nx::log("input: controller %s, joins on its first button", SDL_GetGamepadName(pad) ? SDL_GetGamepadName(pad) : "?");
                // Which SDL driver reads it (GUID byte 0: 'h' HIDAPI, 'm' MFi/GameController framework).
                char guid[40] = {};
                SDL_GUIDToString(SDL_GetGamepadGUIDForID(ids[i]), guid, sizeof guid);
                const char* type = SDL_GetGamepadStringForType(SDL_GetGamepadType(pad));
                nx::log("input: backend SDL3 type=%s vendor:product=%04x:%04x guid=%s", type ? type : "?",
                        SDL_GetGamepadVendor(pad), SDL_GetGamepadProduct(pad), guid);
                waiting.push_back(pad);
            }
        }
        SDL_free(ids);
    }
    for (auto it = waiting.begin(); it != waiting.end();) {
        PadState press;
        read_gamepad(*it, opt, press);
        int k = 0;
        while (k < kMaxPlayers && g_pads[k]) k++;
        if (!press.buttons || k == kMaxPlayers) {
            ++it;
            continue;
        }
        g_pads[k] = *it;
        joining[k] = true;
        SDL_SetGamepadPlayerIndex(g_pads[k], k);  // the player lights, on controllers that have them
        nx::log("input: player %d: %s", k + 1, SDL_GetGamepadName(g_pads[k]) ? SDL_GetGamepadName(g_pads[k]) : "?");
        it = waiting.erase(it);
    }
    for (int k = 0; k < kMaxPlayers; k++) {
        if (!g_pads[k]) continue;
        read_gamepad(g_pads[k], opt, players[k], k == 0);
        if (joining[k] && players[k].buttons) players[k] = PadState{};
        else joining[k] = false;
    }
    g_gamepad = g_pads[0];
    cache_pad_info(g_pads[0] ? g_pads[0] : (waiting.empty() ? nullptr : waiting.front()));
}

#if TARGET_OS_IPHONE
// The on-screen touch controls (touch_input.cpp): the window's size and safe area, how many controllers are connected
// (SDL counts the ones waiting to join and the ones that have), and the settings screen taking the fingers while it is open.
static void sample_touch_state() {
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
#endif

PadKeys g_keys;
static_assert(PadKeys::kKeys == SDL_SCANCODE_COUNT);

static void sample_input() {
    const InputOptions& opt = input_options();
    PadState players[kMaxPlayers];
    sample_gamepads(opt, players);
    PadState& p = players[0];  // player 1: its controller, the keyboard and the settings screen
    // Keyboard: the bindings from config.ini (defaults laid out for ACNH: WASD left stick, IJKL camera, arrows
    // D-pad, Space A, Shift B, X X, F Y, Q/E L/R, Z/C ZL/ZR, Enter +, Esc -).
    // The keys also go to the game as a USB keyboard (hle_hid.cpp). While its text entry takes them, they type and
    // only the arrows, Enter and Backspace stay on the pad (cursor, confirm, delete); otherwise they drive the pad, a
    // button with a key that types only once it cannot be a first letter typed there (pad_keys.h).
    uint8_t usb[32] = {};
    uint64_t mods = 0;
    const bool focused = g_window && (SDL_GetWindowFlags(g_window) & SDL_WINDOW_INPUT_FOCUS);
    const bool typing = nx::plat::keyboard_typing();
    g_keys.update(focused ? SDL_GetKeyboardState(nullptr) : nullptr, SDL_GetTicks(),
                  {nx::g_frame, nx::plat::keyboard_state_known(), typing});
    // The buttons of keys the settings screen acts on by itself are kept apart: it must not get both (ui_pad).
    uint64_t ui_keys = 0;
    auto press = [&](int key, uint64_t bit) { (nx::ui::ui_key_buttons(key) & bit ? ui_keys : p.buttons) |= bit; };
    // The settings screen's text fields: SDL only sends typed characters while text input is on.
    static bool text_on = false;
    if (g_window && nx::ui::ui_text_field() != text_on) {
        text_on = !text_on;
        if (text_on) SDL_StartTextInput(g_window);
        else SDL_StopTextInput(g_window);
    }
    if (focused && typing) {
        static const std::pair<int, uint64_t> keys[] = {
            {SDL_SCANCODE_UP, kUp},       {SDL_SCANCODE_DOWN, kDown},         {SDL_SCANCODE_LEFT, kLeft},
            {SDL_SCANCODE_RIGHT, kRight}, {SDL_SCANCODE_RETURN, kPlus},       {SDL_SCANCODE_KP_ENTER, kPlus},
            {SDL_SCANCODE_BACKSPACE, kB},
        };
        for (auto [key, bits] : keys)
            if (g_keys.button(key)) press(key, bits);
    } else if (focused && !nx::ui::ui_text_field()) {
        auto stick = [&](int i) { return g_keys.held(opt.keys[i]) || g_keys.held(opt.keys2[i]); };
        if (stick(2)) p.lx = -kStickMax;
        if (stick(3)) p.lx = kStickMax;
        if (stick(0)) p.ly = kStickMax;
        if (stick(1)) p.ly = -kStickMax;
        if (stick(6)) p.rx = -kStickMax;
        if (stick(7)) p.rx = kStickMax;
        if (stick(4)) p.ry = kStickMax;
        if (stick(5)) p.ry = -kStickMax;
        static const uint64_t bits[14] = {kA, kB, kX, kY, kL, kR, kZL, kZR, kPlus, kMinus, kUp, kDown, kLeft, kRight};
        for (int i = 0; i < 14; i++)
            for (int key : {int(opt.keys[8 + i]), int(opt.keys2[8 + i])})
                if (g_keys.button(key)) press(key, bits[i]);
        if (g_keys.button(SDL_SCANCODE_BACKSPACE) && opt.keys[17] == SDL_SCANCODE_ESCAPE)
            press(SDL_SCANCODE_BACKSPACE, kMinus);
    }
    if (focused) {
        for (int u = 4; u < 232; u++) {
            if (!g_keys.held(u)) continue;
            bool pad = typing && (u == SDL_SCANCODE_UP || u == SDL_SCANCODE_DOWN || u == SDL_SCANCODE_LEFT ||
                                  u == SDL_SCANCODE_RIGHT || u == SDL_SCANCODE_RETURN || u == SDL_SCANCODE_KP_ENTER ||
                                  u == SDL_SCANCODE_BACKSPACE);
            if (!pad) usb[u / 8] |= uint8_t(1u << (u % 8));
        }
        // KeyboardModifier bits: Control 0, Shift 1, LeftAlt 2, RightAlt 3, Gui 4, CapsLock 8, ScrollLock 9, NumLock 10.
        SDL_Keymod m = SDL_GetModState();
        mods = (m & SDL_KMOD_CTRL ? 1u : 0u) | (m & SDL_KMOD_SHIFT ? 2u : 0u) | (m & SDL_KMOD_LALT ? 4u : 0u) |
               (m & SDL_KMOD_RALT ? 8u : 0u) | (m & SDL_KMOD_GUI ? 16u : 0u) | (m & SDL_KMOD_CAPS ? 256u : 0u) |
               (m & SDL_KMOD_SCROLL ? 512u : 0u) | (m & SDL_KMOD_NUM ? 1024u : 0u);
    }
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
        for (PadState& q : players) q = PadState{};
        std::memset(usb, 0, sizeof usb);
        mods = 0;
    }
    nx::plat::set_keyboard(mods, usb);
    // The mouse: its left button touches the console's screen where the picture is (the game's own touch support).
    if (g_window) {
        float mx = 0, my = 0;
        int ww = 0, wh = 0;
        SDL_MouseButtonFlags mb = SDL_GetMouseState(&mx, &my);
        SDL_GetWindowSize(g_window, &ww, &wh);
        bool focus = SDL_GetWindowFlags(g_window) & SDL_WINDOW_INPUT_FOCUS;
        // With the drawn touch controls up, a finger is theirs: it does not also touch the console's screen.
        bool controls = false;
#if TARGET_OS_IPHONE
        controls = nx::plat::touch_input_active();
#endif
        nx::plat::set_mouse_touch(!ui && !controls && focus && (mb & SDL_BUTTON_LMASK) && ww > 0 && wh > 0, mx / float(ww), my / float(wh));
    }
    std::lock_guard lk(g_pad_lock);
    g_pad = p;
    for (int k = 1; k < kMaxPlayers; k++) g_players[k] = players[k], g_player_on[k] = g_pads[k] != nullptr;
}

// ---- settings screen hooks (platform.h) --------------------------------------------------------------------------

// The refresh rate of the window's display, read on the main thread when the window is made, when it moves (not only
// on SDL's display change event) and when its display's mode changes (nvn_vk.cpp presents each game frame for that
// many vsyncs).
std::atomic<int> g_refresh_hz{60};
bool g_refresh_logged = false;
void update_refresh_hz() {
    if (!g_window) return;
    const SDL_DisplayID d = SDL_GetDisplayForWindow(g_window);
    if (const SDL_DisplayMode* m = SDL_GetCurrentDisplayMode(d); m && m->refresh_rate > 20) {
        const int hz = int(m->refresh_rate + 0.5f);
        static SDL_DisplayID last = 0;
        if (std::exchange(last, d) != d) g_shown_count++;
        if (g_refresh_hz.exchange(hz) != hz || !g_refresh_logged) {
            const char* name = SDL_GetDisplayName(d);
            nx::log("platform: the window is on display %u (%s) at %d Hz", unsigned(d), name ? name : "?", hz);
            g_refresh_logged = true;
        }
        acnh_platform_window_set_refresh_hz(hz);
    }
}

void show_fatal(const char* text) {
    if (headless()) return;
    SDL_ShowSimpleMessageBox(SDL_MESSAGEBOX_ERROR, "ACNH Universal", text, nullptr);
}

void set_fullscreen(bool on) {
    run_on_main([on] {
        if (g_window) SDL_SetWindowFullscreen(g_window, on);
    });
}

std::string controller_name() {
    {
        std::lock_guard lk(g_pad_info_lock);
        if (g_pad_info_set && !g_pad_name.empty()) return g_pad_name;
    }
    // Before the main thread has sampled (the game opens its fonts while booting): the first connected pad.
    std::string name;
    int n = 0;
    if (SDL_JoystickID* ids = SDL_GetGamepads(&n)) {
        if (n > 0) {
            const char* s = SDL_GetGamepadNameForID(ids[0]);
            name = s ? s : "";
        }
        SDL_free(ids);
    }
    return name;
}

std::string controller_kind() {
    {
        std::lock_guard lk(g_pad_info_lock);
        if (g_pad_info_set && !g_pad_kind.empty()) return g_pad_kind;
    }
    std::string kind;
    int n = 0;
    if (SDL_JoystickID* ids = SDL_GetGamepads(&n)) {
        if (n > 0) kind = kind_of_type(SDL_GetGamepadTypeForID(ids[0]), SDL_GetGamepadVendorForID(ids[0]));
        SDL_free(ids);
    }
    return kind;
}

void rumble(float low_freq, float high_freq, uint32_t duration_ms) {
    uint16_t low16 = static_cast<uint16_t>(std::clamp(low_freq, 0.0f, 1.0f) * 65535.0f);
    uint16_t high16 = static_cast<uint16_t>(std::clamp(high_freq, 0.0f, 1.0f) * 65535.0f);
    std::lock_guard lk(g_main_lock);
    g_main_work.push_back([low16, high16, duration_ms] {
        if (g_gamepad) SDL_RumbleGamepad(g_gamepad, low16, high16, duration_ms);
    });
}

void open_path(const std::string& path) {
    std::string url = "file://" + path;
    if (!path.empty() && path[0] != '/') {
        char cwd[4096];
        if (getcwd(cwd, sizeof cwd)) url = std::string("file://") + cwd + "/" + path;
    }
    run_on_main([url] { SDL_OpenURL(url.c_str()); });
}

namespace {
std::mutex g_pick_lock;
bool g_pick_done = false;
uint32_t g_pick_id = 0;  // the latest request's: an older dialog's late answer is ignored
std::string g_pick_path;
void SDLCALL picked(void* id, const char* const* list, int) {
    std::lock_guard lk(g_pick_lock);
    if (uint32_t(reinterpret_cast<uintptr_t>(id)) != g_pick_id) return;
    acnh_platform_pick_complete(list && list[0] ? list[0] : "");
    g_pick_path = list && list[0] ? list[0] : "";
    g_pick_done = true;
}
uint32_t new_pick() {
    std::lock_guard lk(g_pick_lock);
    g_pick_done = false;
    return ++g_pick_id;
}
}  // namespace

uint32_t pick_path(bool zip, const std::string& title) {
    acnh_platform_pick_begin();
    const uint32_t id = new_pick();
    run_on_main([id, zip, title] {
        SDL_PropertiesID props = SDL_CreateProperties();
        SDL_SetPointerProperty(props, SDL_PROP_FILE_DIALOG_WINDOW_POINTER, g_window);
        SDL_SetStringProperty(props, SDL_PROP_FILE_DIALOG_TITLE_STRING, title.c_str());
        if (zip) {
            static const SDL_DialogFileFilter filter = {"ZIP", "zip"};
            SDL_SetPointerProperty(props, SDL_PROP_FILE_DIALOG_FILTERS_POINTER, const_cast<SDL_DialogFileFilter*>(&filter));
            SDL_SetNumberProperty(props, SDL_PROP_FILE_DIALOG_NFILTERS_NUMBER, 1);
        }
        SDL_ShowFileDialogWithProperties(zip ? SDL_FILEDIALOG_OPENFILE : SDL_FILEDIALOG_OPENFOLDER, picked,
                                         reinterpret_cast<void*>(uintptr_t(id)), props);
        SDL_DestroyProperties(props);
    });
    return id;
}

uint32_t pick_file(const std::string& title, const char* extension) {
    acnh_platform_pick_begin();
    const uint32_t id = new_pick();
    run_on_main([id, title, extension] {
        SDL_PropertiesID props = SDL_CreateProperties();
        SDL_SetPointerProperty(props, SDL_PROP_FILE_DIALOG_WINDOW_POINTER, g_window);
        SDL_SetStringProperty(props, SDL_PROP_FILE_DIALOG_TITLE_STRING, title.c_str());
        // SDL reads the filter until its callback, after this returns: one for each extension, kept (main thread only).
        static std::map<std::string, SDL_DialogFileFilter> filters;
        auto [filter, added] = filters.try_emplace(extension);
        if (added) filter->second = {filter->first.c_str(), filter->first.c_str()};
        SDL_SetPointerProperty(props, SDL_PROP_FILE_DIALOG_FILTERS_POINTER, &filter->second);
        SDL_SetNumberProperty(props, SDL_PROP_FILE_DIALOG_NFILTERS_NUMBER, 1);
        SDL_ShowFileDialogWithProperties(SDL_FILEDIALOG_OPENFILE, picked, reinterpret_cast<void*>(uintptr_t(id)), props);
        SDL_DestroyProperties(props);
    });
    return id;
}

bool pick_result(uint32_t id, std::string& path) {
    std::lock_guard lk(g_pick_lock);
    path.clear();
    if (id != g_pick_id) return true;  // another request replaced it
    if (!g_pick_done) return false;
    g_pick_done = false;
    path = g_pick_path;
    return true;
}

void read_pad(PadState& p) {
    std::lock_guard lk(g_pad_lock);
    p.buttons |= g_pad.buttons;
    if (g_pad.lx) p.lx = g_pad.lx;
    if (g_pad.ly) p.ly = g_pad.ly;
    if (g_pad.rx) p.rx = g_pad.rx;
    if (g_pad.ry) p.ry = g_pad.ry;
    input_script(p);
}

#if TARGET_OS_IPHONE
// The drawn touch controls over the picture (touch_input.cpp); the Mac player draws none.
size_t touch_overlay(OverlayShape* out, size_t max) { return touch_input_overlay(out, max); }
#endif

bool read_player_pad(int index, PadState& p) {
    if (index < 1 || index >= kMaxPlayers) return false;
    std::lock_guard lk(g_pad_lock);
    if (!g_player_on[index]) return false;
    p = g_players[index];
    return true;
}

// ---- audio: SDL3 stream, s16 stereo 48 kHz, fed from the queue of submitted buffers ----------------------------

namespace {
AudioDone g_done = nullptr;
SDL_AudioStream* g_stream = nullptr;
std::mutex g_audio;
SdlAudioQueue g_pending;
int g_audio_frame_bytes = 4;

// Master volume (settings screen, live) and the mute while the window is in the background (audio.mute_background).
void apply_gain(int16_t* pcm, int count) {
    const bool focused = !g_window || (SDL_GetWindowFlags(g_window) & SDL_WINDOW_INPUT_FOCUS);
    acnh_platform_apply_gain(pcm, size_t(count), focused);
}

void SDLCALL audio_cb(void*, SDL_AudioStream* s, int additional, int) {
    uint8_t buf[4096];
    // SDL rejects partial source frames; S16 5.1 frames are 12 bytes, not 4096-byte aligned.
    const int max_chunk = int(sizeof buf) - int(sizeof buf) % g_audio_frame_bytes;
    while (additional > 0) {
        int n = sdl_audio_frame_chunk(additional, max_chunk, g_audio_frame_bytes);
        int filled = 0;
        std::array<void*, SdlAudioQueue::kCapacity> finished;
        size_t finished_count = 0;
        {
            std::lock_guard lk(g_audio);
            while (filled < n && !g_pending.empty()) {
                AudioPending& p = g_pending.front();
                size_t take = std::min(size_t(n - filled), p.size - p.pos);
                std::memcpy(buf + filled, p.data + p.pos, take);
                filled += int(take);
                p.pos += take;
                if (p.pos == p.size) {
                    finished[finished_count++] = p.ctx;
                    g_pending.pop_front();
                }
            }
        }
        if (filled < n) std::memset(buf + filled, 0, size_t(n - filled));  // underrun: silence
        apply_gain(reinterpret_cast<int16_t*>(buf), n / 2);
        if (!SDL_PutAudioStreamData(s, buf, n)) log("audio: SDL_PutAudioStreamData: %s", SDL_GetError());
        for (size_t i = 0; i < finished_count; i++) g_done(finished[i]);
        additional -= n;
    }
}
}  // namespace

bool audio_open(AudioDone done, int channels) {
    g_done = done;
    // Headless test runs (and NX_MUTE=1) are silent: no device, the callers pace themselves with a timer.
    if (headless() || std::getenv("NX_MUTE")) return false;
    g_audio_frame_bytes = channels * int(sizeof(int16_t));
    SDL_AudioSpec spec{SDL_AUDIO_S16LE, Uint8(channels), 48000};
    g_stream = SDL_OpenAudioDeviceStream(SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, &spec, audio_cb, nullptr);
    if (!g_stream) return false;
    SDL_ResumeAudioStreamDevice(g_stream);
    return true;
}

bool audio_submit(const void* data, size_t bytes, void* ctx) {
    if (!g_stream) return false;
    std::lock_guard lk(g_audio);
    if (!g_pending.push_back({static_cast<const uint8_t*>(data), bytes, 0, ctx})) {
        log("audio: SDL pending queue full");
        return false;
    }
    return true;
}

uint32_t audio_queued() {
    std::lock_guard lk(g_audio);
    return uint32_t(g_pending.size());
}

void audio_pause(bool paused) {
    if (!g_stream) return;
    if (paused)
        SDL_PauseAudioStreamDevice(g_stream);
    else
        SDL_ResumeAudioStreamDevice(g_stream);
}

// ---- Vulkan (MoltenVK through the Vulkan loader SDL finds) ------------------------------------------------------

void* vulkan_get_instance_proc_addr() {
    static void* gipa = [] {
        if (!SDL_Vulkan_LoadLibrary(nullptr)) {
            log_line(SDL_GetError());
            return static_cast<void*>(nullptr);
        }
        return reinterpret_cast<void*>(SDL_Vulkan_GetVkGetInstanceProcAddr());
    }();
    return gipa;
}

const char* vulkan_surface_extension() { return VK_EXT_METAL_SURFACE_EXTENSION_NAME; }

int vulkan_create_surface(void* instance, void* native_window, uint64_t* surface, void* gipa) {
    auto create = reinterpret_cast<PFN_vkCreateMetalSurfaceEXT>(
        reinterpret_cast<PFN_vkGetInstanceProcAddr>(gipa)(static_cast<VkInstance>(instance), "vkCreateMetalSurfaceEXT"));
    if (!create) return VK_ERROR_EXTENSION_NOT_PRESENT;
    VkMetalSurfaceCreateInfoEXT ci{VK_STRUCTURE_TYPE_METAL_SURFACE_CREATE_INFO_EXT};
    ci.pLayer = static_cast<const CAMetalLayer*>(native_window);
    VkSurfaceKHR s = VK_NULL_HANDLE;
    VkResult r = create(static_cast<VkInstance>(instance), &ci, nullptr, &s);
    *surface = reinterpret_cast<uint64_t>(s);
    return r;
}

}  // namespace nx::plat

// ---- per-thread CPU (NX_THREAD_CPU=<seconds>) ---------------------------------------------------------------------
// Every that many seconds, the threads that used the most CPU over the interval, by name, as a share of one core:
// what the process spends, where (the replay, the game's threads, Metal's, the audio...), to cut its heat.
namespace {
void thread_cpu_watch() {
    const char* e = std::getenv("NX_THREAD_CPU");
    const int every = e ? std::atoi(e) : 0;
    if (every <= 0) return;
    std::thread([every] {
        pthread_setname_np("thread cpu");
        std::map<uint64_t, double> last;
        for (;;) {
            std::this_thread::sleep_for(std::chrono::seconds(every));
            thread_act_array_t threads = nullptr;
            mach_msg_type_number_t n = 0;
            if (task_threads(mach_task_self(), &threads, &n) != KERN_SUCCESS) continue;
            std::vector<std::pair<double, std::string>> rows;
            std::map<uint64_t, double> now;
            double total = 0;
            for (mach_msg_type_number_t k = 0; k < n; k++) {
                thread_basic_info_data_t bi{};
                mach_msg_type_number_t c = THREAD_BASIC_INFO_COUNT;
                thread_identifier_info_data_t ii{};
                mach_msg_type_number_t ic = THREAD_IDENTIFIER_INFO_COUNT;
                if (thread_info(threads[k], THREAD_BASIC_INFO, thread_info_t(&bi), &c) == KERN_SUCCESS &&
                    thread_info(threads[k], THREAD_IDENTIFIER_INFO, thread_info_t(&ii), &ic) == KERN_SUCCESS) {
                    const double t = bi.user_time.seconds + bi.user_time.microseconds / 1e6 + bi.system_time.seconds +
                                     bi.system_time.microseconds / 1e6;
                    now[ii.thread_id] = t;
                    auto it = last.find(ii.thread_id);
                    const double d = it == last.end() ? 0 : t - it->second;
                    char name[64] = {};
                    if (pthread_t pt = pthread_from_mach_thread_np(threads[k])) pthread_getname_np(pt, name, sizeof name);
                    if (!name[0]) std::snprintf(name, sizeof name, "tid %llu", (unsigned long long)ii.thread_id);
                    rows.push_back({d, name});
                    total += d;
                }
                mach_port_deallocate(mach_task_self(), threads[k]);
            }
            vm_deallocate(mach_task_self(), vm_address_t(threads), n * sizeof(thread_act_t));
            last = std::move(now);
            std::sort(rows.begin(), rows.end(), [](auto& a, auto& b) { return a.first > b.first; });
            std::string out;
            for (size_t k = 0; k < rows.size() && k < 12; k++) {
                char b[96];
                std::snprintf(b, sizeof b, "%s%s %.0f%%", k ? ", " : "", rows[k].second.c_str(), 100.0 * rows[k].first / every);
                out += b;
            }
            nx::log("thread cpu: %.0f%% of a core over %d s: %s", 100.0 * total / every, every, out.c_str());
        }
    }).detach();
}
}  // namespace

#if TARGET_OS_IPHONE
// save-relay inside the player (crates/runtime, relay.rs; issue #172). The Rust half pulls the island before the game
// boots (it returns only when the game may boot) and pushes it when the game quits or the app goes to the background.
extern "C" void acnh_relay_before_game(const char* data_root);
extern "C" void acnh_relay_after_game(const char* data_root);   // synchronous: the game has quit (game thread)
extern "C" void acnh_relay_terminate(const char* data_root);    // main thread: waits at most ~3 s, never longer
extern "C" void acnh_relay_background(const char* data_root);   // returns at once: the push runs on a worker
extern "C" void acnh_relay_foreground(const char* data_root);   // returns at once: a waiting mark is written on a worker

// The Rust half's log lines go into the player's log (Documents/logs/nx.log).
extern "C" void nx_relay_log(const char* line) { nx::log("%s", line); }

// relay.ask lives in the player's own settings: this side is the only writer of config.ini (config_save rewrites the
// file from the entries it loaded, so a key written behind its back would be lost at the next save).
extern "C" bool nx_relay_ask_off() { return nx::config_get("relay.ask", "") == "0"; }
extern "C" bool nx_relay_remember_not_now() {
    nx::config_set("relay.ask", "0");
    return nx::config_save();
}

// The final push, once: the game thread's end, SDL_EVENT_QUIT and SDL_EVENT_TERMINATING can all get here. The Rust half
// (relay_ios.rs, FinalPush) lets the first one run it and returns at once for the others, so no thread waits on a push
// another runs. The game thread's end and SDL_EVENT_QUIT wait for the whole push; TERMINATING waits at most about 3 s,
// because iOS gives applicationWillTerminate: about 5 s and ends the process when it returns: a push not done by then
// is cut off, and the island is already marked waiting (before the push queues for its turn), so the next start sends it. The push itself
// does nothing before the game booted or when it started with sync off, and a running checkpoint is waited for (PUSH_LOCK).
static void relay_after_game() {
    if (const char* root = std::getenv("NX_DATA_ROOT")) acnh_relay_after_game(root);
}
static void relay_terminate() {
    if (const char* root = std::getenv("NX_DATA_ROOT")) acnh_relay_terminate(root);
}

// The Saves page's Sync now (platform.h, SaveSync): the background push on a worker (relay_ios.rs), and what the page
// shows of it. Offered wherever the player has a data root, the relay's island.
extern "C" bool acnh_relay_sync_now(const char* data_root);  // returns at once
extern "C" void acnh_relay_sync_status(const char* data_root, int* ready, int* outcome, uint64_t* last, char* service,
                                       size_t cap);

namespace nx::plat {
SaveSync save_sync_status() {
    SaveSync s;
    const char* root = std::getenv("NX_DATA_ROOT");
    if (!root) return s;
    s.offered = true;
    uint64_t last = 0;
    char service[64] = {};
    acnh_relay_sync_status(root, &s.ready, &s.outcome, &last, service, sizeof service);
    s.last_unix = int64_t(last);
    s.service = service;
    // The game started with sync off and Not now is what kept it off: the setup prompt can be brought back.
    s.can_set_up = s.ready == kSyncStartedOff && nx_relay_ask_off();
    return s;
}
bool save_sync_now() {
    const char* root = std::getenv("NX_DATA_ROOT");
    return root && acnh_relay_sync_now(root);
}
// Not now (relay.ask = 0) forgotten: the next start asks again. The player's own settings are the only writer of
// config.ini (see nx_relay_remember_not_now), so this goes through them too.
bool save_sync_set_up() {
    nx::config_set("relay.ask", "");
    return nx::config_save();
}
}  // namespace nx::plat

// The app went to the background. SDL's WILL_ENTER_BACKGROUND is UIKit's resign-active, which also fires for
// Control Center or a notification pulled over the game, so the push waits for DID_ENTER_BACKGROUND. The watch runs
// on the main thread, which must keep its run loop: acnh_relay_background begins the background task here
// (beginBackgroundTaskWithExpirationHandler:), pushes on a worker thread and returns at once. It does nothing until
// acnh_relay_before_game has returned.
static bool background_watch(void*, SDL_Event* e) {
    if (e->type == SDL_EVENT_DID_ENTER_BACKGROUND)
        if (const char* root = std::getenv("NX_DATA_ROOT")) acnh_relay_background(root);
    // Back to the front: a "playing here" mark the background push could not write back is written now (on a worker).
    if (e->type == SDL_EVENT_WILL_ENTER_FOREGROUND)
        if (const char* root = std::getenv("NX_DATA_ROOT")) acnh_relay_foreground(root);
    // iOS is ending the process (applicationWillTerminate: the app was swiped away while in the foreground or
    // suspended and killed in memory pressure after a wake): a quit that never reaches SDL_EVENT_QUIT. The push runs
    // on a worker under a background task and this thread waits a bounded time (relay_terminate), never the whole push.
    if (e->type == SDL_EVENT_TERMINATING) relay_terminate();
    return true;
}
#else
static void relay_after_game() {}
static void relay_terminate() {}
#endif

// ---- crash handler and entry ----------------------------------------------------------------------------------

namespace {

void crash_handler(int sig, siginfo_t* info, void* uc) {
    if ((sig == SIGSEGV || sig == SIGBUS) && nx::plat::write_watch_fault(info->si_addr)) return;  // write_watch.cpp
    const auto* m = static_cast<ucontext_t*>(uc)->uc_mcontext;
    Dl_info d{};
    uint64_t pc = m->__ss.__pc;
    dladdr(reinterpret_cast<void*>(pc), &d);
    nx::log("CRASH: signal %d at %s+%llx, data address %llx", sig, d.dli_fname ? d.dli_fname : "?",
            (unsigned long long)(pc - uint64_t(d.dli_fbase)), (unsigned long long)uint64_t(info->si_addr));
    nx::CPU& c = nx::current_cpu();
    nx::log("  guest lr %s  sp %llx", nx::describe(c.x[30]).c_str(), (unsigned long long)c.x[31]);
    for (int k = 0; k < 32; k += 4)
        nx::log("  x%-2d %016llx %016llx %016llx %016llx", k, (unsigned long long)c.x[k], (unsigned long long)c.x[k + 1],
                (unsigned long long)c.x[k + 2], (unsigned long long)c.x[k + 3]);
    nx::backtrace(c);
    nx::log_recent_files();
    signal(sig, SIG_DFL);
    raise(sig);
}

void game_thread() {
    try {
#if TARGET_OS_IPHONE
        // The small .ipa holds no game: offer to download it (Dropbox, in the background, resumable) before anything
        // else. Returns when the game is there or the person said Not now (the fatal below says what is missing). Also
        // when the game root is the downloaded game and it is of another build or runtime than this app's (the app was
        // updated; Library/Application Support/game outlives that): the matching one replaces it, whole or not at all.
        {
            std::error_code ec;
            const std::string root = nx::plat::game_root();
            const bool missing =
                !std::filesystem::is_regular_file(std::filesystem::u8path(root + "/analysis/main.bin"), ec);
            const bool mismatched = !missing && root == nx_appgame_game_dir() && !nx_appgame_game_matches();
            if (missing || mismatched) {
                const bool installed = nx_appgame_first_start();
                // Not now, or the download failed: say so in plain words here, before the save-sync prompts and the
                // loader's developer message (it names a tool). The next launch offers the download again.
                if (!installed)
                    nx::fatal(mismatched
                                  ? "the downloaded game is for another version of this app: open the app again to download the matching one"
                                  : "the game is not downloaded yet: open the app again to download it");
            }
        }
        // On this thread, so the main thread keeps the run loop the prompts need. Returns when the game may boot.
        if (const char* root = std::getenv("NX_DATA_ROOT")) acnh_relay_before_game(root);
#endif
        nx::boot();
    } catch (const nx::LongJmp& j) {
        nx::fatal("longjmp to buffer %llx with no setjmp frame", (unsigned long long)j.buf);
    } catch (const std::exception& e) {
        nx::fatal("host exception: %s", e.what());
    }
}

}  // namespace

int main(int argc, char** argv) {
    // acnh <game folder>: the prepared game folder (else NX_DATA_ROOT, else the setup's data folder)
    if (argc > 1) setenv("NX_DATA_ROOT", argv[1], 1);
#if TARGET_OS_IPHONE
    // SideStore starts the app with no environment and no arguments: the writable data root is the app's
    // Documents folder (visible in the Files app, ios/Info.plist.in), where config.ini, user/ and the logs live.
    if (!std::getenv("NX_DATA_ROOT"))
        if (const char* home = std::getenv("HOME")) {
            const std::string docs = std::string(home) + "/Documents";
            setenv("NX_DATA_ROOT", docs.c_str(), 1);
        }
    // The log goes with the saves, where the Files app shows it (the loader's default is one folder above Documents).
    if (!std::getenv("NX_LOG"))
        if (const char* root = std::getenv("NX_DATA_ROOT")) {
            const std::string logs = std::string(root) + "/logs";
            mkdir(logs.c_str(), 0755);  // the player opens the log with fopen: the folder must exist
            setenv("NX_LOG", (logs + "/nx.log").c_str(), 1);
        }
#endif
    nx::config_apply();  // config.ini -> NX_* defaults, before anything reads them (config.h)
    if (nx::report_mode()) return 0;
    struct sigaction sa{};
    sa.sa_sigaction = crash_handler;
    sa.sa_flags = SA_SIGINFO | SA_ONSTACK;
    sigaction(SIGSEGV, &sa, nullptr);
    sigaction(SIGBUS, &sa, nullptr);
    sigaction(SIGILL, &sa, nullptr);
    sigaction(SIGFPE, &sa, nullptr);

    // MoltenVK encodes the Metal commands of a vkQueueSubmit inside the call. Its own dispatch queue (=0) took ~2.4 ms
    // of encoding per frame off the replay thread, but crashed MoltenVK 1.4.2 within minutes at 60 fps (signal 11 in
    // MVKAttachmentDescription, the render pass of a vkCmdBeginRendering, on its encoding thread; 5 of 5 runs, none of
    // 2 synchronous; the image views it named were all alive). Set before the Vulkan library loads; an
    // MVK_CONFIG_SYNCHRONOUS_QUEUE_SUBMITS in the environment wins.
    setenv("MVK_CONFIG_SYNCHRONOUS_QUEUE_SUBMITS", "1", 0);
    // Descriptor sets as Metal argument buffers (MoltenVK's default) cost the replay ~2.5 ms a frame at ~4000 sets a
    // frame: walking about the island's north at 60 fps on an M1 Air, replay 12.5 -> 10.1 ms and 56-59 -> 60 fps,
    // the picture the same (island, inventory, phone, map). Off; an MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS set wins.
    setenv("MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS", "0", 0);
    // A release package: the Vulkan loader and MoltenVK beside the player, before any
    // installed ones. A VK_DRIVER_FILES or SDL_VULKAN_LIBRARY in the environment wins.
    if (const char* base = SDL_GetBasePath()) {
        // Inside ACNHRecomp.app the libraries are in Contents/MacOS with the player, the ICD file in
        // Contents/Resources (SDL's base there); in a plain folder both are beside the player.
        // ACNH-Universal.app (the one contained app, crates/core/src/assemble.rs) keeps them in Contents/Frameworks.
        std::string dir = base;
        if (const size_t r = dir.rfind("/Contents/Resources/"); r != std::string::npos && r + 20 == dir.size()) {
            dir = dir.substr(0, r) + "/Contents/Frameworks/";
            if (access((dir + "libvulkan.1.dylib").c_str(), R_OK) != 0) dir = dir.substr(0, r) + "/Contents/MacOS/";
        }
        const std::string loader = dir + "libvulkan.1.dylib", icd = std::string(base) + "MoltenVK_icd.json";
        if (access(loader.c_str(), R_OK) == 0 && access(icd.c_str(), R_OK) == 0) {
            setenv("SDL_VULKAN_LIBRARY", loader.c_str(), 0);
            setenv("VK_DRIVER_FILES", icd.c_str(), 0);
        }
    }
    // One app id with the launcher: Wayland and the taskbars find the icon in io.github.acnhrecomp.desktop.
    SDL_SetAppMetadata("ACNH Universal", NX_VERSION_STRING, "io.github.acnhrecomp");
    // Controllers while another window is in front: only when the player asks (F1 > Controls; off by default).
    SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, nx::config_get_bool("input.background", false) ? "1" : "0");
    if (!SDL_Init(SDL_INIT_VIDEO | SDL_INIT_GAMEPAD | SDL_INIT_AUDIO)) {
        std::fprintf(stderr, "SDL_Init: %s\n", SDL_GetError());
        return 1;
    }
#if !TARGET_OS_IPHONE
    test_virtual_pad_start();  // TEST ONLY: NX_TEST_VIRTUAL_PAD, a scripted gamepad (test_virtual_pad.cpp)
#endif

    nx::plat::start_memory_guard();  // before anything can grow: a leak must never freeze the machine
#ifdef NX_GAME_DYNAMIC
    if (!nx::plat::load_game_or_explain()) return 1;  // game_folder.cpp
#endif
    thread_cpu_watch();              // NX_THREAD_CPU

    // The game on its own thread, with a big stack (recompiled calls nest deeply); the main thread keeps Cocoa's
    // event loop.
#if TARGET_OS_IPHONE
    SDL_AddEventWatch(background_watch, nullptr);
#endif
    nx::plat::start_thread([](void*) { game_thread(); relay_after_game(); nx::plat::exit_process(0); }, nullptr, 64ull << 20);

    using namespace nx::plat;
    pthread_setname_np("events");        // the Cocoa main thread (NX_THREAD_CPU names it)
    nx::cpu_profile_register("events");  // NX_CPU_PROFILE (cpu_profile.cpp)
    // One Cocoa event pump per turn (SDL_PollEvent pumps on every call: each pump walks AppKit's gesture recognizers,
    // ~0.25 ms on an M1), then the queue drained without pumping; a turn every 4 ms (250 Hz) when idle.
    for (;;) {
        SDL_Event e;
        SDL_PumpEvents();
#if !TARGET_OS_IPHONE
        test_virtual_pad_poll();  // TEST ONLY: runs the scripted gamepad's due steps
#endif
        while (SDL_PeepEvents(&e, 1, SDL_GETEVENT, SDL_EVENT_FIRST, SDL_EVENT_LAST) > 0) {
            nx::ui::ui_event(e);
            switch (e.type) {
#if !TARGET_OS_IPHONE
            case SDL_EVENT_WINDOW_CLOSE_REQUESTED:
#endif
            case SDL_EVENT_QUIT:
                nx::log("platform: quit requested (window closed / Cmd-Q)");
                nx::olsc_backup_on_exit();
                nx::game_clock_save();
                relay_after_game();  // the whole push: no watchdog here (relay_terminate is for TERMINATING)
                exit_process(0);
            case SDL_EVENT_WINDOW_MINIMIZED:
            case SDL_EVENT_WINDOW_HIDDEN:
                acnh_platform_window_set_minimized(true);
                break;
            case SDL_EVENT_WINDOW_RESTORED:
            case SDL_EVENT_WINDOW_SHOWN:
                acnh_platform_window_set_minimized(false);
                g_shown_count++;
                break;
            case SDL_EVENT_WINDOW_FOCUS_GAINED:
                g_shown_count++;
                break;
            case SDL_EVENT_WINDOW_OCCLUDED:
                g_occluded = true;
                break;
            case SDL_EVENT_WINDOW_EXPOSED:  // also each time it has to be drawn again
                if (std::exchange(g_occluded, false)) g_shown_count++;
                break;
            case SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED:
                acnh_platform_window_set_size(uint32_t(e.window.data1), uint32_t(e.window.data2));
                break;
            case SDL_EVENT_WINDOW_DISPLAY_CHANGED:
            case SDL_EVENT_WINDOW_MOVED:
            case SDL_EVENT_WINDOW_DISPLAY_SCALE_CHANGED:
            case SDL_EVENT_DISPLAY_CURRENT_MODE_CHANGED:
            case SDL_EVENT_WINDOW_RESIZED:
                update_refresh_hz();
                // Another display (its own pixels per point), or a size SDL reported in points only: the pixel size
                // read again, so video.aspect = auto and the swapchain follow the screen the window is on.
                if (g_window) {
                    int pw = 0, ph = 0;
                    if (SDL_GetWindowSizeInPixels(g_window, &pw, &ph) && pw > 0 && ph > 0)
                        acnh_platform_window_set_size(uint32_t(pw), uint32_t(ph));
                }
                break;
            case SDL_EVENT_WINDOW_ENTER_FULLSCREEN:
            case SDL_EVENT_WINDOW_LEAVE_FULLSCREEN: {
                // However it changed (F11, the green button, the settings screen), the setting follows the window,
                // so the settings screen shows it and the next start opens the same way.
                const char* now = e.type == SDL_EVENT_WINDOW_ENTER_FULLSCREEN ? "1" : "0";
                nx::log("platform: window %s full screen", *now == '1' ? "entered" : "left");
                if (nx::config_get("video.fullscreen", "0") != now) nx::config_set("video.fullscreen", now), nx::config_save();
                break;
            }
#if TARGET_OS_IPHONE
            // Fingers: the drawn touch controls take them (a finger goes to the settings screen as the mouse SDL makes of it).
            case SDL_EVENT_FINGER_DOWN:
                sample_touch_state();
                if (!nx::ui::ui_visible()) touch_input_down(int64_t(e.tfinger.fingerID), e.tfinger.x, e.tfinger.y);
                break;
            case SDL_EVENT_FINGER_MOTION:
                touch_input_move(int64_t(e.tfinger.fingerID), e.tfinger.x, e.tfinger.y);
                break;
            case SDL_EVENT_FINGER_UP:
            case SDL_EVENT_FINGER_CANCELED:
                touch_input_up(int64_t(e.tfinger.fingerID));
                break;
            case SDL_EVENT_WILL_ENTER_BACKGROUND:
            case SDL_EVENT_DID_ENTER_BACKGROUND:
                touch_input_clear();  // no end of a finger comes for the app that left the screen
                break;
#endif
            case SDL_EVENT_KEY_DOWN:
                if (e.key.scancode == SDL_SCANCODE_F11 && g_window)
                    SDL_SetWindowFullscreen(g_window, !(SDL_GetWindowFlags(g_window) & SDL_WINDOW_FULLSCREEN));
                break;
            default:
                break;
            }
        }
        std::deque<std::function<void()>> work;
        {
            std::lock_guard lk(g_main_lock);
            work.swap(g_main_work);
        }
        for (auto& fn : work) fn();
        sample_input();
        SDL_Delay(4);
    }
}
