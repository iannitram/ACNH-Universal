// Linux host (x86-64): memory (mmap at fixed addresses), pthreads, an SDL3 window with an SDL-made Vulkan surface
// (X11 or Wayland, whichever SDL picked), SDL3 gamepad + keyboard, SDL3 audio, a signal crash handler and main.
//
// Same shape as platform_mac.cpp: main() starts the game (nx::boot) on its own thread and then runs the SDL event
// loop. Anything that touches the window (creating it, its Vulkan surface) is done on the main thread; the game's
// threads ask for it and wait. Input is sampled on the main thread into a snapshot read_pad() copies.
//
// Data: NX_DATA_ROOT or games/<game>'s pc_data_root ("private/<game>"): analysis/{main,sdk}.bin, extract/romfs, user/.
// Settings: NX_<KEY> environment variables, as on Windows and macOS.
#include <dlfcn.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <ucontext.h>
#include <unistd.h>

#include <algorithm>
#include <array>
#include <atomic>
#include <cctype>
#include <cerrno>
#include <climits>
#include <condition_variable>
#include <cstdlib>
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
#include <SDL3/SDL_vulkan.h>

#define VK_NO_PROTOTYPES
#include <vulkan/vulkan.h>

#include <nx/game.h>
#include <nx/runtime.h>

#include "kernel.h"
#include "config.h"
#include "brand.h"
#include "nfp_host.h"
#include "ui/amiibo_importer.h"
#include "ui/ui.h"
#include "bug_report.h"
#include "pad_keys.h"
#include "platform.h"

#include <acnh_runtime.h>

#include "glyph_layout.h"
#include "sdl_audio_frame.h"
#include "sdl_audio_queue.h"

namespace nx {
void boot();
}

namespace nx {
void olsc_backup_on_exit();  // hle_olsc.cpp
void game_clock_save();     // game_clock.cpp: a faster clock's gained time into config.ini
}

namespace nx::plat {

namespace {

// Work for the main thread (rumble), queued from other threads and run between event polls.
std::mutex g_main_lock;
std::deque<std::function<void()>> g_main_work;

SDL_Window* g_window = nullptr;  // the Rust SDL loop sets it (acnh_platform_host_set_sdl_window)

std::mutex g_pad_lock;
PadState g_pad;

}  // namespace

// ---- the per-host callbacks the Rust SDL loop uses ------------------------------------------------------------

extern "C" void acnh_platform_host_set_sdl_window(void* window) {
    g_window = static_cast<SDL_Window*>(window);
}

extern "C" void acnh_platform_host_drain_main_work() {
    std::deque<std::function<void()>> work;
    {
        std::lock_guard lk(g_main_lock);
        work.swap(g_main_work);
    }
    for (auto& fn : work) fn();
}

void sample_input();  // below

extern "C" void acnh_platform_host_sample_input() { sample_input(); }

extern "C" void acnh_platform_host_on_quit() {
    nx::olsc_backup_on_exit();
    nx::game_clock_save();
}

// ---- memory ---------------------------------------------------------------------------------------------------

bool reserve(uint64_t addr, uint64_t size) {
    void* p = mmap(reinterpret_cast<void*>(addr), size, PROT_NONE,
                   MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_FIXED_NOREPLACE, -1, 0);
    if (p == MAP_FAILED) return false;
    if (uint64_t(p) != addr) {  // kernels before 4.17 take MAP_FIXED_NOREPLACE as a hint
        munmap(p, size);
        return false;
    }
    return true;
}

bool commit(uint64_t addr, uint64_t size) {
    uint64_t page = uint64_t(getpagesize()) - 1;
    uint64_t a = addr & ~page, e = (addr + size + page) & ~page;
    return mprotect(reinterpret_cast<void*>(a), e - a, PROT_READ | PROT_WRITE) == 0;
}

// As on macOS: only whole host pages are released (MADV_DONTNEED gives zero pages back on the next touch); the freed
// part of a page shared with live data is zeroed instead. With 4 KiB host pages that is the guest's own granule.
void decommit(uint64_t addr, uint64_t size) {
    uint64_t page = uint64_t(getpagesize());
    uint64_t lo = (addr + page - 1) & ~(page - 1), hi = (addr + size) & ~(page - 1);
    if (lo >= hi) {
        std::memset(reinterpret_cast<void*>(addr), 0, size);
        return;
    }
    if (addr < lo) std::memset(reinterpret_cast<void*>(addr), 0, lo - addr);
    if (hi < addr + size) std::memset(reinterpret_cast<void*>(hi), 0, addr + size - hi);
    madvise(reinterpret_cast<void*>(lo), hi - lo, MADV_DONTNEED);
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
    s.fn(s.arg);
    return nullptr;
}

void start_thread(ThreadFn fn, void* arg, size_t stack_size) {
    pthread_attr_t a;
    pthread_attr_init(&a);
    size_t page = size_t(getpagesize()) - 1;
    pthread_attr_setstacksize(&a, std::max<size_t>((stack_size + page) & ~page, PTHREAD_STACK_MIN));
    pthread_attr_setdetachstate(&a, PTHREAD_CREATE_DETACHED);
    pthread_t t;
    pthread_create(&t, &a, thread_entry, new ThreadStart{fn, arg});
    pthread_attr_destroy(&a);
}

void exit_thread() { pthread_exit(nullptr); }
void exit_process(int code) {
    std::fflush(nullptr);
    _exit(code);
}

void sleep_ns(int64_t ns) {
    timespec ts{time_t(ns / 1000000000), long(ns % 1000000000)};
    while (clock_nanosleep(CLOCK_MONOTONIC, 0, &ts, &ts) == EINTR) {
    }
}

void yield() { sched_yield(); }

void set_thread_name(const char* name) {
    char n[16];  // the kernel keeps 15 characters
    std::snprintf(n, sizeof n, "%s", name);
    pthread_setname_np(pthread_self(), n);
}

int64_t current_thread_id() { return int64_t(syscall(SYS_gettid)); }

bool profile(const int64_t*, const uint64_t* const*, size_t, int, const std::string&) { return false; }  // use perf

uint64_t monotonic_ns() {
    timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return uint64_t(ts.tv_sec) * 1000000000ull + uint64_t(ts.tv_nsec);
}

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

std::string device_locale() { return ""; }

// ---- window ---------------------------------------------------------------------------------------------------
// The window, its Vulkan surface and the event loop live in Rust (crates/runtime/src/platform/sdl). The host keeps
// only what its vblank tick needs.

uint64_t wait_vblank() { return 0; }  // no display vblank to wait on here: hle_vi.cpp keeps its timed tick

void screen_size(uint32_t& w, uint32_t& h) { window_size(w, h); }
float default_render_scale() { return 1.0f; }
// No save sync inside the game here: the launcher syncs (platform.h, SaveSync).
SaveSync save_sync_status() { return {}; }
bool save_sync_now() { return false; }
bool save_sync_set_up() { return false; }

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
static bool nintendo_pad(SDL_Gamepad* pad) {
    if (!pad) return false;
    const char* t = SDL_GetGamepadStringForType(SDL_GetGamepadType(pad));
    return nx::nintendo_pad_by(t ? t : "", SDL_GetGamepadVendor(pad));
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

// ---- several controllers, one per player (hle_hid.cpp reads players 2.. through read_player_pad) ---------------

namespace {
SDL_Gamepad* g_pads[kMaxPlayers] = {};  // the controller that holds each player
PadState g_players[kMaxPlayers];        // players 2..: their last sample, under g_pad_lock
bool g_player_on[kMaxPlayers] = {};
}  // namespace

// One controller's buttons and sticks, in the layout chosen in the settings.
static void read_gamepad(SDL_Gamepad* pad, const InputOptions& opt, PadState& p) {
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
        read_gamepad(g_pads[k], opt, players[k]);
        if (joining[k] && players[k].buttons) players[k] = PadState{};
        else joining[k] = false;
    }
    g_gamepad = g_pads[0];
}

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
        nx::plat::set_mouse_touch(!ui && focus && (mb & SDL_BUTTON_LMASK) && ww > 0 && wh > 0, mx / float(ww), my / float(wh));
    }
    std::lock_guard lk(g_pad_lock);
    g_pad = p;
    for (int k = 1; k < kMaxPlayers; k++) g_players[k] = players[k], g_player_on[k] = g_pads[k] != nullptr;
}

// ---- settings screen hooks (platform.h) --------------------------------------------------------------------------

std::string controller_name() {
    SDL_Gamepad* pad = g_gamepad;
    const char* n = pad ? SDL_GetGamepadName(pad) : nullptr;
    return n ? n : "";
}

std::string controller_kind() {
    SDL_Gamepad* pad = g_gamepad;
    if (!pad) return "";
    switch (SDL_GetGamepadType(pad)) {
        case SDL_GAMEPAD_TYPE_XBOX360:
        case SDL_GAMEPAD_TYPE_XBOXONE: return "xbox";
        case SDL_GAMEPAD_TYPE_PS3:
        case SDL_GAMEPAD_TYPE_PS4:
        case SDL_GAMEPAD_TYPE_PS5: return "playstation";
        default: return nintendo_pad(pad) ? "switch" : "generic";
    }
}

void rumble(float low_freq, float high_freq, uint32_t duration_ms) {
    uint16_t low16 = static_cast<uint16_t>(std::clamp(low_freq, 0.0f, 1.0f) * 65535.0f);
    uint16_t high16 = static_cast<uint16_t>(std::clamp(high_freq, 0.0f, 1.0f) * 65535.0f);
    std::lock_guard lk(g_main_lock);
    g_main_work.push_back([low16, high16, duration_ms] {
        if (g_gamepad) SDL_RumbleGamepad(g_gamepad, low16, high16, duration_ms);
    });
}

void read_pad(PadState& p) {
    {
        std::lock_guard lk(g_pad_lock);
        p.buttons |= g_pad.buttons;
        if (g_pad.lx) p.lx = g_pad.lx;
        if (g_pad.ly) p.ly = g_pad.ly;
        if (g_pad.rx) p.rx = g_pad.rx;
        if (g_pad.ry) p.ry = g_pad.ry;
    }
    input_script(p);
}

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
    if (!g_stream) {
        log("audio: %s", SDL_GetError());
        return false;
    }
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

}  // namespace nx::plat

// ---- crash handler and entry ----------------------------------------------------------------------------------

namespace {

void crash_handler(int sig, siginfo_t* info, void* uc) {
    if ((sig == SIGSEGV || sig == SIGBUS) && nx::plat::write_watch_fault(info->si_addr)) return;  // write_watch.cpp
    const auto& m = static_cast<ucontext_t*>(uc)->uc_mcontext;
    Dl_info d{};
    uint64_t pc = uint64_t(m.gregs[REG_RIP]);
    dladdr(reinterpret_cast<void*>(pc), &d);
    nx::log("CRASH: signal %d at %s+%llx (%s), data address %llx", sig, d.dli_fname ? d.dli_fname : "?",
            (unsigned long long)(pc - uint64_t(d.dli_fbase)), d.dli_sname ? d.dli_sname : "?",
            (unsigned long long)uint64_t(info->si_addr));
    nx::CPU& c = nx::current_cpu();
    nx::log("  guest lr %s  sp %llx", nx::describe(c.x[30]).c_str(), (unsigned long long)c.x[31]);
    for (int k = 0; k < 32; k += 4)
        nx::log("  x%-2d %016llx %016llx %016llx %016llx", k, (unsigned long long)c.x[k], (unsigned long long)c.x[k + 1],
                (unsigned long long)c.x[k + 2], (unsigned long long)c.x[k + 3]);
    nx::backtrace(c);
    nx::log_recent_files();
    std::fflush(nullptr);
    signal(sig, SIG_DFL);
    raise(sig);
}

void game_thread() {
    try {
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
    nx::config_apply();  // config.ini -> NX_* defaults, before anything reads them (config.h)
    if (nx::report_mode()) return 0;

    // The crash handler runs on its own stack: a guest stack overflow would leave it none.
    static std::vector<uint8_t> alt(1 << 20);
    stack_t ss{};
    ss.ss_sp = alt.data();
    ss.ss_size = alt.size();
    sigaltstack(&ss, nullptr);
    struct sigaction sa{};
    sa.sa_sigaction = crash_handler;
    sa.sa_flags = SA_SIGINFO | SA_ONSTACK;
    sigaction(SIGSEGV, &sa, nullptr);
    sigaction(SIGBUS, &sa, nullptr);
    sigaction(SIGILL, &sa, nullptr);
    sigaction(SIGFPE, &sa, nullptr);

    // The main thread's SDL_Init (the X11-first hint included) and its event loop live in Rust.
    if (!nx::plat::sdl_start()) return 1;

    nx::plat::start_memory_guard();  // before anything can grow: a leak must never freeze the machine

#ifdef NX_GAME_DYNAMIC
    if (!nx::plat::load_game_or_explain()) return 1;  // game_folder.cpp
#endif

    // The game on its own thread, with a big stack (recompiled calls nest deeply); the main thread keeps the event
    // loop.
    nx::plat::start_thread([](void*) { game_thread(); nx::plat::exit_process(0); }, nullptr, 64ull << 20);

    nx::plat::sdl_main_loop();
}
