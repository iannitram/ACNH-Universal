// The Android AAudio output against a fake AAudio (#751): the first open fails, a retry succeeds, and the game keeps
// feeding samples (audio_open reports a device all the same, so sound is not turned off for the session).
//   c++ -std=c++20 -pthread -Itests/fake_aaudio tests/android_audio_test.cpp
#define NX_ANDROID_AUDIO_STANDALONE
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <thread>

#include <aaudio/AAudio.h>

namespace nx {
inline void log(const char*, ...) {}
namespace plat {
using AudioDone = void (*)(void* ctx);
inline bool headless() { return false; }
}  // namespace plat
}  // namespace nx

#include "../runtime/src/platform_android_audio_wrapper.cpp"

// ---- the fake AAudio ----
namespace {
std::mutex g_fake_mu;
int g_fail_opens = 0;  // the next N openStream calls fail
int g_open_calls = 0, g_live = 0;
AAudioStream_dataCallback g_data_cb = nullptr;
int g_stream_storage;
int g_done_calls = 0;
}  // namespace

aaudio_result_t AAudio_createStreamBuilder(AAudioStreamBuilder** b) {
    *b = reinterpret_cast<AAudioStreamBuilder*>(&g_stream_storage);
    return AAUDIO_OK;
}
void AAudioStreamBuilder_setFormat(AAudioStreamBuilder*, aaudio_format_t) {}
void AAudioStreamBuilder_setChannelCount(AAudioStreamBuilder*, int32_t) {}
void AAudioStreamBuilder_setSampleRate(AAudioStreamBuilder*, int32_t) {}
void AAudioStreamBuilder_setPerformanceMode(AAudioStreamBuilder*, aaudio_performance_mode_t) {}
void AAudioStreamBuilder_setDataCallback(AAudioStreamBuilder*, AAudioStream_dataCallback cb, void*) {
    std::lock_guard lk(g_fake_mu);
    g_data_cb = cb;
}
void AAudioStreamBuilder_setErrorCallback(AAudioStreamBuilder*, AAudioStream_errorCallback, void*) {}
aaudio_result_t AAudioStreamBuilder_openStream(AAudioStreamBuilder*, AAudioStream** s) {
    std::lock_guard lk(g_fake_mu);
    g_open_calls++;
    if (g_fail_opens > 0) {
        g_fail_opens--;
        return AAUDIO_ERROR_UNAVAILABLE;
    }
    g_live++;
    *s = reinterpret_cast<AAudioStream*>(&g_stream_storage);
    return AAUDIO_OK;
}
aaudio_result_t AAudioStreamBuilder_delete(AAudioStreamBuilder*) { return AAUDIO_OK; }
aaudio_result_t AAudioStream_requestStart(AAudioStream*) { return AAUDIO_OK; }
aaudio_result_t AAudioStream_requestPause(AAudioStream*) { return AAUDIO_OK; }
aaudio_result_t AAudioStream_requestStop(AAudioStream*) { return AAUDIO_OK; }
aaudio_result_t AAudioStream_close(AAudioStream*) {
    std::lock_guard lk(g_fake_mu);
    g_live--;
    return AAUDIO_OK;
}
int32_t AAudioStream_getDeviceId(AAudioStream*) { return 1; }
int32_t AAudioStream_getSampleRate(AAudioStream*) { return 48000; }

namespace {
int g_failures = 0;
void check(bool ok, const char* what) {
    if (!ok) {
        std::fprintf(stderr, "FAIL: %s\n", what);
        g_failures++;
    }
}
template <class F>
bool wait_for(F f, int ms) {
    for (int i = 0; i < ms / 10; i++) {
        if (f()) return true;
        std::this_thread::sleep_for(std::chrono::milliseconds(10));
    }
    return f();
}
void done(void*) { g_done_calls++; }
int live() {
    std::lock_guard lk(g_fake_mu);
    return g_live;
}

// What the audio thread does once the stream is up: one buffer in, the stream's data callback drains it.
void feed_and_drain(const char* label) {
    static uint8_t buf[480 * 4];  // static: the lambda below uses it without a capture
    int before = g_done_calls;
    // The worker publishes the stream just after the fake counts it: allow a moment.
    bool taken = wait_for([] { return nx::plat::audio_submit(buf, sizeof buf, nullptr); }, 1000);
    check(taken, label);
    if (!taken) return;
    AAudioStream_dataCallback cb;
    {
        std::lock_guard lk(g_fake_mu);
        cb = g_data_cb;
    }
    static uint8_t out[480 * 4];
    cb(nullptr, nullptr, out, 480);
    check(g_done_calls == before + 1, "the submitted buffer reached the stream");
}
}  // namespace

int main() {
    // 1. The first open fails: audio_open still reports a device; the retry opens the stream; samples flow.
    {
        g_fail_opens = 1;
        bool dev = nx::plat::audio_open(done, 2);
        check(dev, "audio_open reports a device although the first open failed");
        check(wait_for([] { return live() == 1; }, 3000), "the worker retried and opened a stream");
        feed_and_drain("audio_submit takes a buffer once the stream is open");
        nx::plat::audio_shutdown();
        check(live() == 0, "shutdown closed the stream");
    }
    // 2. The worker gives up (5 failed tries): audio_submit asks again and the stream comes back.
    {
        g_open_calls = 0;
        g_fail_opens = 6;  // the first open and the worker's five tries
        bool dev = nx::plat::audio_open(done, 2);
        check(dev, "audio_open reports a device with every first try failing");
        static uint8_t buf[16];
        bool taken = false;
        for (int i = 0; i < 700 && !taken; i++) {  // refused (timer pacing) until the stream is back
            taken = nx::plat::audio_submit(buf, sizeof buf, nullptr);
            if (!taken) std::this_thread::sleep_for(std::chrono::milliseconds(10));
        }
        check(taken, "audio_submit is taken after the worker gave up and was asked again");
        check(g_open_calls >= 7, "the first open and the five tries failed, then one more when asked");
        nx::plat::audio_shutdown();
        check(live() == 0, "shutdown closed the stream");
    }
    if (g_failures == 0) std::puts("android_audio_test: ok");
    return g_failures ? 1 : 0;
}
