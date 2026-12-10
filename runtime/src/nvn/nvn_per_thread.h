/**
 * @file nvn_per_thread.h
 * @brief Zero-overhead register-indexed per-replay-thread storage (`PerThread<T>`) avoiding Android dynamic TLS (`__tls_get_addr`) penalties.
 *
 * Reads `tpidr_el0` directly on Android AArch64 to map the primary replay thread (`slot 0`) and up to 3 parallel replay workers (`slots 1..3`) without shared-library TLS resolver overhead (~15% replay speedup on Snapdragon 865).
 */
#pragma once

#include <cstdint>

namespace nx::nvn {

#if defined(__aarch64__) && defined(__ANDROID__)
constexpr int kReplaySlots = 4;
inline uintptr_t g_replay_tp[kReplaySlots] = {};  // [1..3]: the workers' thread pointers (nvn_parallel.cpp)
inline uintptr_t thread_pointer() {
    uintptr_t tp;
    asm("mrs %0, tpidr_el0" : "=r"(tp));
    return tp;
}
inline int replay_slot() {
    const uintptr_t tp = thread_pointer();
    return tp == g_replay_tp[1] ? 1 : tp == g_replay_tp[2] ? 2 : tp == g_replay_tp[3] ? 3 : 0;
}
#else
constexpr int kReplaySlots = 1;  // one replaying thread
inline int replay_slot() { return 0; }
#endif

template <typename T>
struct PerThread {
    T v[kReplaySlots];
    PerThread() = default;
    explicit PerThread(const T& init) {
        for (T& x : v) x = init;
    }
    T& operator*() { return v[replay_slot()]; }
    T* operator->() { return &v[replay_slot()]; }
};

}  // namespace nx::nvn
