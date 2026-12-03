// iOS host (iPhone and iPad): memory (vm_allocate at fixed addresses), the first-start game download, the save
// relay, the on-screen touch controls and the per-thread CPU watch. The SDL window, the event loop, input, audio and
// main live in Rust (crates/runtime/src/platform), and the C++ shared with Linux and macOS is
// runtime/src/platform_unix_host.cpp. This file is empty on macOS.
#include <TargetConditionals.h>
#if TARGET_OS_IPHONE

#include <dlfcn.h>
#include <mach/mach.h>
#include <mach/vm_map.h>
#include <pthread.h>
#include <signal.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#include <algorithm>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <map>
#include <string>
#include <thread>
#include <utility>
#include <vector>

#include <SDL3/SDL.h>
#include <SDL3/SDL_main.h>  // the UIKit main, which runs ours as SDL_main
#include <SDL3/SDL_metal.h>
#include <SDL3/SDL_vulkan.h>

#define VK_NO_PROTOTYPES
#define VK_USE_PLATFORM_METAL_EXT
#include <vulkan/vulkan.h>

#include <nx/game.h>
#include <nx/runtime.h>

#include "touch_input.h"

// The small .ipa's first-start download (runtime/src/appgame_ios.mm; issue #231).
extern "C" bool nx_appgame_first_start();      // blocks until the game is installed (true) or given up (false)
extern "C" bool nx_appgame_game_matches();      // the downloaded game is of this app's build and runtime
extern "C" const char* nx_appgame_game_dir();  // Library/Application Support/game

// runtime/src/platform_unix_host.cpp (shared with Linux and macOS).
extern "C" bool acnh_platform_host_crash_dump(int sig, uint64_t pc, uint64_t data_addr);

#include "kernel.h"
#include "config.h"
#include "brand.h"
#include "bug_report.h"
#include "platform.h"

#include <acnh_runtime.h>

namespace nx {
void boot();
void cpu_profile_register(const char* name);  // cpu_profile.cpp
}

namespace nx {
void olsc_backup_on_exit();  // hle_olsc.cpp
void game_clock_save();     // game_clock.cpp: a faster clock's gained time into config.ini
}

namespace nx::plat {

// ---- memory ---------------------------------------------------------------------------------------------------
// The iPad keeps its vm_allocate branch here (the Mac's lives in Rust, crates/runtime/src/platform/unix.rs).

bool reserve(uint64_t addr, uint64_t size) {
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
}

// The game inside the app (ACNH.app/game on the iPad), or NX_GAME_ROOT from the launcher; the data root otherwise (a
// development build). threads, time and files live in Rust (crates/runtime/src/platform/unix.rs).
std::string game_root() {
    const char* base = SDL_GetBasePath();
    const auto is_file = [](const std::string& path) {
        std::error_code ec;
        return std::filesystem::is_regular_file(std::filesystem::u8path(path), ec);
    };
    // The game the app downloaded at first start, when the .ipa has none (appgame_ios.mm, issue #231).
    return choose_game_root(std::getenv("NX_GAME_ROOT"), true, base ? base : "", is_file, data_root(), nx_appgame_game_dir());
}

// ---- settings screen hooks (platform.h) --------------------------------------------------------------------------

// The drawn touch controls over the picture (touch_input.cpp).
size_t touch_overlay(OverlayShape* out, size_t max) { return touch_input_overlay(out, max); }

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

}  // namespace nx::plat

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

// The shared host's on_quit (platform_unix_host.cpp) pushes the island too, after the game's clock is saved.
extern "C" void acnh_platform_host_relay_after_game() { relay_after_game(); }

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

// ---- crash handler and entry ----------------------------------------------------------------------------------

namespace {

void crash_handler(int sig, siginfo_t* info, void* uc) {
    const auto* m = static_cast<ucontext_t*>(uc)->uc_mcontext;
    if (acnh_platform_host_crash_dump(sig, m->__ss.__pc, uint64_t(info->si_addr))) return;
    signal(sig, SIG_DFL);
    raise(sig);
}

void game_thread() {
    try {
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
    nx::config_apply();  // config.ini -> NX_* defaults, before anything reads them (config.h)
    if (nx::report_mode()) return 0;
    struct sigaction sa{};
    sa.sa_sigaction = crash_handler;
    sa.sa_flags = SA_SIGINFO | SA_ONSTACK;
    sigaction(SIGSEGV, &sa, nullptr);
    sigaction(SIGBUS, &sa, nullptr);
    sigaction(SIGILL, &sa, nullptr);
    sigaction(SIGFPE, &sa, nullptr);

    // The main thread's SDL_Init and its event loop live in Rust.
    if (!nx::plat::sdl_start()) return 1;

    nx::plat::start_memory_guard();  // before anything can grow: a leak must never freeze the machine
#ifdef NX_GAME_DYNAMIC
    if (!nx::plat::load_game_or_explain()) return 1;  // game_folder.cpp
#endif
    nx::plat::thread_cpu_watch();  // NX_THREAD_CPU

    // The game on its own thread, with a big stack (recompiled calls nest deeply); the main thread keeps Cocoa's
    // event loop.
    SDL_AddEventWatch(background_watch, nullptr);
    nx::plat::start_thread([](void*) { game_thread(); relay_after_game(); nx::plat::exit_process(0); }, nullptr, 64ull << 20);

    pthread_setname_np("events");        // the Cocoa main thread (NX_THREAD_CPU names it)
    nx::cpu_profile_register("events");  // NX_CPU_PROFILE (cpu_profile.cpp)
    nx::plat::sdl_main_loop();
}

#endif  // TARGET_OS_IPHONE
