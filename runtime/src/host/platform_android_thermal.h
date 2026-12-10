/**
 * @file platform_android_thermal.h
 * @brief Android OS thermal headroom, ADPF performance-hint sessions, KGSL GPU power control,
 *        and root clock-governor glue behind `AcnhPlatformHost` (`platform_wrapper.cpp`).
 *
 * Isolates Android-specific `libandroid.so` `dlsym` loaders (`AThermal_*`, `APerformanceHint_*`,
 * Android 16+ `ASessionCreationConfig_*` graphics-pipeline hints), Adreno `/dev/kgsl-3d0`
 * `ioctl` turbo requests, and optional `NX_ROOT_CLOCKS` / `NX_CLOCK_KEEPER` threads so that
 * `runtime/src/platform_wrapper.cpp` stays a thin, cross-platform FFI shim.
 */
#pragma once

#include <cstddef>
#include <cstdint>

struct AcnhPlatformHost;

namespace nx::plat::detail {

#if defined(__ANDROID__)
/** @brief Populate the Android-only callback slots (`thermal_headroom`, `adpf_*`, `kgsl_*`) on `AcnhPlatformHost`. */
void populate_android_platform_host(AcnhPlatformHost& h);

/** @brief Return whether `libandroid.so` exposes a working ADPF `APerformanceHint` implementation. */
bool android_adpf_ready();

/** @brief Spawn the optional `NX_ROOT_CLOCKS=1` root-shell thermal governor thread on Android. */
void android_thermal_start();

/** @brief Pause or resume the root-shell thermal governor when the Android activity pauses/resumes. */
void android_thermal_pause(bool paused);

/** @brief Register the calling thread's Linux TID with the active ADPF performance-hint session once. */
void android_perf_hint_thread();

/** @brief Report a completed frame duration (`ns`) to ADPF and lazily start `NX_CLOCK_KEEPER` if configured. */
void android_perf_hint_frame(int64_t ns);
#endif

}  // namespace nx::plat::detail
