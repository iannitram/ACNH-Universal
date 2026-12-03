// The Windows host's input, audio and settings-screen half: every gamepad SDL knows + keyboard + mouse, SDL3 audio and
// the settings screen's hooks (volume, controller). The window, its Vulkan surface and the main thread's event loop
// live in Rust (crates/runtime/src/platform/sdl); this file only samples input and runs the host's main-thread work.
//
// Input is sampled on the main thread into a snapshot read_pad() copies.
#include <algorithm>
#include <array>
#include <atomic>
#include <cctype>
#include <cerrno>
#include <condition_variable>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <filesystem>
#include <functional>
#include <map>
#include <mutex>
#include <set>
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

#include "brand.h"
#include "config.h"
#include "platform.h"

#include <acnh_runtime.h>

#include "glyph_layout.h"
#include "sdl_audio_frame.h"
#include "sdl_audio_queue.h"
#include "nfp_host.h"
#include "ui/amiibo_importer.h"
#include "ui/ui.h"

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

extern "C" void acnh_platform_host_on_quit() {
    nx::olsc_backup_on_exit();
    nx::game_clock_save();
}

void screen_size(uint32_t& w, uint32_t& h) { window_size(w, h); }
float default_render_scale() { return 1.0f; }
// No save sync inside the game here: the launcher syncs (platform.h, SaveSync).
SaveSync save_sync_status() { return {}; }
bool save_sync_now() { return false; }
bool save_sync_set_up() { return false; }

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
