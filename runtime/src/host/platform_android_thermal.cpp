/**
 * @file platform_android_thermal.cpp
 * @brief Android NDK thermal headroom, ADPF session management, KGSL GPU power control, and
 *        optional root/keeper clock governors (`AcnhPlatformHost` callbacks).
 *
 * Why this lives in C++ rather than Rust:
 *   - `AThermal_*`, `APerformanceHint_*`, and Android 16 (API 36+) `ASessionCreationConfig_*`
 *     symbols must be resolved dynamically via `dlopen("libandroid.so")` + `dlsym` so a single APK
 *     Targeting older NDK minimums can opportunistically use newer Android scheduling APIs (such as
 *     surface-bound graphics-pipeline ADPF sessions on MediaTek SoCs, #676).
 *   - All policy decisions (target work durations, dynamic render-scale throttling, and sysfs clock
 *     step selection) live in `crates/runtime/src/platform/{thermal,perf_hint}.rs`; this file only
 *     executes the raw NDK, `ioctl`, `posix_spawnp("su")`, and `SCHED_IDLE` OS primitives.
 */
#include "host/platform_android_thermal.h"

#if defined(__ANDROID__)
#include <android/api-level.h>
#include <android/native_window.h>
#include <dirent.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <poll.h>
#include <sched.h>
#include <spawn.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#include <algorithm>
#include <array>
#include <cerrno>
#include <chrono>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include <nx/env_flag.h>
#include <nx/runtime.h>
#include <acnh_runtime.h>

#include "platform.h"
#include "platform_android.h"

extern char** environ;

namespace nx::plat::detail {

namespace {

/**
 * @brief Query `AThermal_getThermalHeadroom` at most once every 1.5 s (Android rate-limits rapid calls).
 * @return Thermal headroom ratio (`< 1.0` comfortable, `>= 1.0` throttling), or `-1.0f` if unsupported.
 */
float android_thermal_headroom() {
    using Acquire = void* (*)();
    using Headroom = float (*)(void*, int);
    static std::mutex mx;
    static void* mgr = nullptr;
    static Headroom headroom = nullptr;
    static bool tried = false;
    static float last = -1.0f;
    static uint64_t at = 0;
    std::lock_guard lk(mx);
    if (!tried) {
        tried = true;
        if (void* lib = dlopen("libandroid.so", RTLD_NOW)) {
            auto acquire = reinterpret_cast<Acquire>(dlsym(lib, "AThermal_acquireManager"));
            headroom = reinterpret_cast<Headroom>(dlsym(lib, "AThermal_getThermalHeadroom"));
            if (acquire && headroom) mgr = acquire();
        }
    }
    const uint64_t now = monotonic_ns();
    if (mgr && headroom && (!at || now - at >= 1'500'000'000ull)) {
        const float h = headroom(mgr, 0);
        last = (h == h) ? h : -1.0f;
        at = now;
    }
    return last;
}

/** @brief Dynamically resolved Android Dynamic Performance Framework (`APerformanceHint_*`) function table. */
struct AdpfApi {
    using GetManager = void* (*)();
    using CreateSession = void* (*)(void*, const int32_t*, size_t, int64_t);
    using ReportActual = int (*)(void*, int64_t);
    using CloseSession = void (*)(void*);
    using UpdateTarget = int (*)(void*, int64_t);
    using PreferEfficiency = int (*)(void*, bool);
    using PreferredRate = int64_t (*)(void*);

    GetManager get_manager = nullptr;
    CreateSession create = nullptr;
    ReportActual report = nullptr;
    CloseSession close = nullptr;
    UpdateTarget update = nullptr;
    PreferEfficiency efficiency = nullptr;
    PreferredRate preferred_rate = nullptr;
    bool ok = false;
};

const AdpfApi& adpf_api() {
    static const AdpfApi a = [] {
        AdpfApi x;
        if (!nx::env_flag("NX_ADPF", true)) return x;
        void* lib = dlopen("libandroid.so", RTLD_NOW);
        if (!lib) return x;
        x.get_manager = reinterpret_cast<AdpfApi::GetManager>(dlsym(lib, "APerformanceHint_getManager"));
        x.create = reinterpret_cast<AdpfApi::CreateSession>(dlsym(lib, "APerformanceHint_createSession"));
        x.report = reinterpret_cast<AdpfApi::ReportActual>(dlsym(lib, "APerformanceHint_reportActualWorkDuration"));
        x.close = reinterpret_cast<AdpfApi::CloseSession>(dlsym(lib, "APerformanceHint_closeSession"));
        x.update = reinterpret_cast<AdpfApi::UpdateTarget>(dlsym(lib, "APerformanceHint_updateTargetWorkDuration"));
        x.efficiency =
            reinterpret_cast<AdpfApi::PreferEfficiency>(dlsym(lib, "APerformanceHint_setPreferPowerEfficiency"));
        x.preferred_rate =
            reinterpret_cast<AdpfApi::PreferredRate>(dlsym(lib, "APerformanceHint_getPreferredUpdateRateNanos"));
        x.ok = x.get_manager && x.create && x.report && x.close;
        return x;
    }();
    return a;
}

/**
 * @brief Android 16+ (API 36) `ASessionCreationConfig_*` loader for surface-bound graphics-pipeline sessions.
 *
 * Binding the ADPF session to `ANativeWindow` with `setGraphicsPipeline(true)` lets the SoC governor boost
 * GPU/interconnect clocks alongside CPU cores (critical on MediaTek Dimensity devices, #676). Falls back
 * transparently to a plain CPU ADPF session if API < 36 or if the HAL refuses the pipeline session.
 */
struct AdpfConfigApi {
    using Create = void* (*)();
    using Release = void (*)(void*);
    using SetTids = void (*)(void*, const int32_t*, size_t);
    using SetTarget = void (*)(void*, int64_t);
    using SetBool = void (*)(void*, bool);
    using SetSurfaces = void (*)(void*, ANativeWindow**, size_t, void**, size_t);
    using CreateUsing = int (*)(void*, void*, void**);
    using MaxThreads = int (*)(void*);

    MaxThreads max_threads = nullptr;
    Create create = nullptr;
    Release release = nullptr;
    SetTids tids = nullptr;
    SetTarget target = nullptr;
    SetBool pipeline = nullptr;
    SetBool efficiency = nullptr;
    SetSurfaces surfaces = nullptr;
    CreateUsing create_using = nullptr;
    bool ok = false;
};

const AdpfConfigApi& adpf_config_api() {
    static const AdpfConfigApi a = [] {
        AdpfConfigApi x;
        if ((!nx::env_flag("NX_ADPF_PIPELINE", true)) || android_get_device_api_level() < 36) return x;
        void* lib = dlopen("libandroid.so", RTLD_NOW);
        if (!lib) return x;
        x.create = reinterpret_cast<AdpfConfigApi::Create>(dlsym(lib, "ASessionCreationConfig_create"));
        x.release = reinterpret_cast<AdpfConfigApi::Release>(dlsym(lib, "ASessionCreationConfig_release"));
        x.tids = reinterpret_cast<AdpfConfigApi::SetTids>(dlsym(lib, "ASessionCreationConfig_setTids"));
        x.target =
            reinterpret_cast<AdpfConfigApi::SetTarget>(dlsym(lib, "ASessionCreationConfig_setTargetWorkDurationNanos"));
        x.pipeline = reinterpret_cast<AdpfConfigApi::SetBool>(dlsym(lib, "ASessionCreationConfig_setGraphicsPipeline"));
        x.efficiency =
            reinterpret_cast<AdpfConfigApi::SetBool>(dlsym(lib, "ASessionCreationConfig_setPreferPowerEfficiency"));
        x.surfaces =
            reinterpret_cast<AdpfConfigApi::SetSurfaces>(dlsym(lib, "ASessionCreationConfig_setNativeSurfaces"));
        x.create_using =
            reinterpret_cast<AdpfConfigApi::CreateUsing>(dlsym(lib, "APerformanceHint_createSessionUsingConfig"));
        x.max_threads = reinterpret_cast<AdpfConfigApi::MaxThreads>(
            dlsym(lib, "APerformanceHint_getMaxGraphicsPipelineThreadsCount"));
        x.ok = x.max_threads && x.create && x.release && x.tids && x.target && x.pipeline && x.create_using;
        return x;
    }();
    return a;
}

// Guarded by Rust's `adpf_mu` across `host_adpf_create` and `host_adpf_set_threads`.
// 0 denotes a plain CPU session; >0 caps thread count to the device's graphics-pipeline limit.
size_t g_pipeline_max = 0;

int32_t host_adpf_set_threads(void* s, const int32_t* tids, size_t count) {
    using SetThreads = int (*)(void*, const int32_t*, size_t);
    static const SetThreads fn = [] {
        void* lib = dlopen("libandroid.so", RTLD_NOW);
        return lib ? reinterpret_cast<SetThreads>(dlsym(lib, "APerformanceHint_setThreads")) : nullptr;
    }();
    if (!fn || !s) return -1;
    return fn(s, tids, g_pipeline_max ? std::min(count, g_pipeline_max) : count);
}

void* host_adpf_create(const int32_t* tids, size_t count, int64_t target_ns) {
    const AdpfApi& a = adpf_api();
    if (!a.ok) return nullptr;
    void* mgr = a.get_manager();
    if (!mgr) return nullptr;
    const AdpfConfigApi& c = adpf_config_api();
    const int max_threads = c.ok ? c.max_threads(mgr) : 0;
    if (max_threads > 0) {
        const size_t limit = size_t(max_threads);
        void* cfg = c.create();
        void* session = nullptr;
        int r = -1;
        if (cfg) {
            c.tids(cfg, tids, std::min(count, limit));
            c.target(cfg, target_ns);
            c.pipeline(cfg, true);
            if (c.efficiency) c.efficiency(cfg, false);
            if (ANativeWindow* w = android_window(); w && c.surfaces) c.surfaces(cfg, &w, 1, nullptr, 0);
            r = c.create_using(mgr, cfg, &session);
            c.release(cfg);
        }
        static int said = -2;
        const int outcome = (r == 0 && session) ? 1 : 0;
        if (said != outcome) {
            said = outcome;
            nx::log("adpf: graphics pipeline session (%zu of %zu threads, window %s): %s (%d)",
                    std::min(count, limit), count, android_window() ? "bound" : "none",
                    outcome ? "made" : "refused, a plain session instead", r);
        }
        // EBUSY can still return a live handle: close it before falling back.
        if (!outcome && session) a.close(session);
        g_pipeline_max = outcome ? limit : 0;
        if (outcome) return session;
    }
    g_pipeline_max = 0;
    return a.create(mgr, tids, count, target_ns);
}

void host_adpf_close(void* s) {
    if (adpf_api().close && s) adpf_api().close(s);
}

void host_adpf_update(void* s, int64_t target_ns) {
    if (adpf_api().update && s) adpf_api().update(s, target_ns);
}

void host_adpf_report(void* s, int64_t actual_ns) {
    if (adpf_api().report && s) adpf_api().report(s, actual_ns);
}

void host_adpf_efficiency(void* s, bool eff) {
    if (adpf_api().efficiency && s) adpf_api().efficiency(s, eff);
}

int64_t host_adpf_preferred_rate() {
    const AdpfApi& a = adpf_api();
    if (!a.preferred_rate || !a.get_manager) return 0;
    void* mgr = a.get_manager();
    return mgr ? a.preferred_rate(mgr) : 0;
}

/**
 * @brief Toggle Qualcomm Adreno KGSL power control (`KGSL_PROP_PWRCTRL` = `0xE`) via `/dev/kgsl-3d0`.
 *
 * When `enable_normal == false` (`NX_GPU_TURBO=1`), keeps the file descriptor open so the kernel driver
 * holds the GPU in fixed turbo clock state until normal power control is re-enabled or the process exits.
 */
int32_t host_kgsl_pwrctrl(bool enable_normal) {
    struct Property {
        unsigned int type;
        void* value;
        size_t sizebytes;
    };
    const int fd = open("/dev/kgsl-3d0", O_RDWR | O_CLOEXEC);
    if (fd < 0) {
        nx::log("gpu turbo: /dev/kgsl-3d0 not opened (errno %d)", errno);
        return -1;
    }
    unsigned int enable = enable_normal ? 1 : 0;
    Property p{0xE, &enable, sizeof enable};
    const int r = ioctl(fd, _IOW(0x09, 0x32, Property), &p);
    nx::log("gpu turbo: KGSL power control %s: %s (errno %d)",
            enable_normal ? "on (normal)" : "off (NX_GPU_TURBO=1)", r == 0 ? "done" : "refused",
            r == 0 ? 0 : errno);
    if (enable_normal) close(fd);
    return r;
}

/** @brief Persistent `su` child shell connected over an `AF_UNIX` socketpair for `NX_ROOT_CLOCKS=1`. */
struct RootShell {
    int fd = -1;
    pid_t pid = -1;
    std::string in;

    bool start() {
        int sv[2];
        if (socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, sv) != 0) return false;
        static const char kScript[] = "trap '' PIPE; R=:; while IFS= read -r l; do eval \"$l\"; done; eval \"$R\"";
        posix_spawn_file_actions_t fa;
        posix_spawn_file_actions_init(&fa);
        posix_spawn_file_actions_adddup2(&fa, sv[1], 0);
        posix_spawn_file_actions_adddup2(&fa, sv[1], 1);
        posix_spawn_file_actions_addopen(&fa, 2, "/dev/null", O_WRONLY, 0);
        char* argv[] = {const_cast<char*>("su"), const_cast<char*>("-c"), const_cast<char*>(kScript), nullptr};
        const int rc = posix_spawnp(&pid, "su", &fa, nullptr, argv, environ);
        posix_spawn_file_actions_destroy(&fa);
        close(sv[1]);
        if (rc != 0) {
            close(sv[0]);
            pid = -1;
            return false;
        }
        fd = sv[0];
        return true;
    }

    bool fail() {
        if (fd >= 0) close(fd);
        fd = -1;
        if (pid > 0) waitpid(pid, nullptr, WNOHANG);
        return false;
    }

    bool run(const std::string& cmd, std::string* out, int timeout_ms) {
        if (fd < 0) return false;
        const std::string line = cmd + "; echo @@\n";
        for (size_t at = 0; at < line.size();) {
            const ssize_t w = send(fd, line.data() + at, line.size() - at, MSG_NOSIGNAL);
            if (w < 0 && errno == EINTR) continue;
            if (w <= 0) return fail();
            at += size_t(w);
        }
        const uint64_t until = monotonic_ns() + uint64_t(timeout_ms) * 1'000'000ull;
        for (;;) {
            const size_t end = in.find("@@\n");
            if (end != std::string::npos) {
                if (out) *out = in.substr(0, end);
                in.erase(0, end + 3);
                return true;
            }
            const uint64_t now = monotonic_ns();
            if (now >= until) return fail();
            pollfd pf{fd, POLLIN, 0};
            const int r = poll(&pf, 1, int((until - now) / 1'000'000ull) + 1);
            if (r <= 0) continue;
            char buf[2048];
            const ssize_t n = recv(fd, buf, sizeof buf, 0);
            if (n < 0 && errno == EINTR) continue;
            if (n <= 0) return fail();
            in.append(buf, size_t(n));
        }
    }
};

std::mutex g_thermal_mx;
std::condition_variable g_thermal_cv;
bool g_thermal_paused = false;

void governor_main() {
    set_thread_name("thermal");
    RootShell sh;
    nx::log("thermal: asking for root (NX_ROOT_CLOCKS=1)");
    if (!sh.start()) {
        nx::log("thermal: su not available: ADPF only");
        return;
    }
    const char* cmd =
        "K=/sys/class/kgsl/kgsl-3d0; G=/sys/kernel/gpu/gpu_max_clock; "
        "[ -f $G ] && echo \"sgpu $(cat $G)\"; echo \"kgpu $(cat $K/max_gpuclk)\"; "
        "echo \"freqs $(cat $K/gpu_available_frequencies)\"; echo \"limit $(cat /sys/power/cpufreq_max_limit)\"; "
        "for p in /sys/devices/system/cpu/cpufreq/policy*; do echo \"policy ${p##*policy} $(cat $p/cpuinfo_max_freq) "
        "$(cat $p/scaling_max_freq) $(cat $p/scaling_available_frequencies)\"; done; "
        "for z in /sys/class/thermal/thermal_zone*; do echo \"zone ${z##*thermal_zone} $(cat $z/type)\"; done; "
        "echo \"id $(id -u)\"";
    std::string out;
    if (!sh.run(cmd, &out, 30'000)) {
        sh.fail();
        return;
    }
    AcnhThermalGovernor* gov = acnh_platform_governor_new();
    std::array<char, 4096> reads_buf{};
    if (!acnh_platform_governor_discover_parse(gov, out.c_str(), reads_buf.data(), reads_buf.size()) ||
        !sh.run("nxrd() { v=; read -r v < $2; echo \"$1 $v\"; }", nullptr, 3000)) {
        acnh_platform_governor_free(gov);
        sh.fail();
        nx::log("thermal: root refused or the clock files not found: ADPF only");
        return;
    }
    const std::string reads = reads_buf.data();
    bool restored = false;
    for (uint64_t tick = 1;; tick++) {
        {
            std::unique_lock lk(g_thermal_mx);
            g_thermal_cv.wait_for(lk, std::chrono::seconds(1), [&] { return g_thermal_paused != restored; });
            if (g_thermal_paused && restored) continue;
            if (g_thermal_paused) {
                lk.unlock();
                sh.run("eval \"$R\"", nullptr, 3000);
                acnh_platform_governor_mark_restored(gov);
                restored = true;
                continue;
            }
        }
        if (restored) {
            restored = false;
            acnh_platform_governor_reset_on_resume(gov);
        }
        const int mode = thermal_mode();
        if (!sh.run(reads, &out, 3000)) {
            acnh_platform_governor_free(gov);
            nx::log("thermal: the root shell ended: clock control off");
            return;
        }
        acnh_platform_governor_sample_parse(gov, out.c_str());
        if (tick % 2 == 0) acnh_platform_governor_decide(gov, mode, thermal_headroom());
        std::array<char, 4096> restore_cmd{}, write_cmd{};
        acnh_platform_governor_build_apply(gov, mode, restore_cmd.data(), restore_cmd.size(), write_cmd.data(),
                                           write_cmd.size());
        if (restore_cmd[0]) sh.run(restore_cmd.data(), nullptr, 3000);
        if (write_cmd[0]) sh.run(write_cmd.data(), nullptr, 3000);
    }
}

void keeper_main(int cpu, int duty) {
    cpu_set_t set;
    CPU_ZERO(&set);
    CPU_SET(cpu, &set);
    sched_setaffinity(0, sizeof set, &set);
    sched_param sp{};
    sched_setscheduler(0, SCHED_IDLE, &sp);
    char name[16];
    std::snprintf(name, sizeof name, "keeper cpu%d", cpu);
    set_thread_name(name);
    const uint64_t spin = 2'000'000ull * uint64_t(duty) / 100;
    const uint64_t rest_us = uint64_t(2'000 * (100 - duty) / 100);
    for (;;) {
        const uint64_t now = monotonic_ns();
        if (now - acnh_platform_perf_hint_last_frame_ns() > 1'000'000'000ull) {
            usleep(200'000);
            continue;
        }
        for (uint64_t until = now + spin; monotonic_ns() < until;) {
        }
        if (rest_us) usleep(useconds_t(rest_us));
    }
}

void clock_keeper_start() {
    const char* e = std::getenv("NX_CLOCK_KEEPER");
    if (!e || !*e || std::string(e) == "0") return;
    const char* d = std::getenv("NX_CLOCK_KEEPER_DUTY");
    const int duty = d ? std::clamp(std::atoi(d), 1, 100) : 100;
    std::vector<int32_t> cpus;
    if (std::string(e) == "1") {
        if (DIR* dir = opendir("/sys/devices/system/cpu/cpufreq")) {
            while (dirent* de = readdir(dir))
                if (std::strncmp(de->d_name, "policy", 6) == 0) cpus.push_back(std::atoi(de->d_name + 6));
            closedir(dir);
        }
        std::sort(cpus.begin(), cpus.end());
    } else {
        std::array<int32_t, 64> buf{};
        const size_t n = acnh_platform_parse_keeper_cpus(e, buf.data(), buf.size());
        cpus.assign(buf.begin(), buf.begin() + n);
    }
    for (int cpu : cpus) std::thread(keeper_main, cpu, duty).detach();
}

}  // namespace

void populate_android_platform_host(AcnhPlatformHost& h) {
    // These callbacks invoke C NDK (`libandroid.so`) and POSIX/sysfs syscalls only; none throw C++ exceptions.
    h.thermal_headroom = android_thermal_headroom;
    h.adpf_create_session = host_adpf_create;
    h.adpf_close_session = host_adpf_close;
    h.adpf_update_target = host_adpf_update;
    h.adpf_report_actual = host_adpf_report;
    h.adpf_set_efficiency = host_adpf_efficiency;
    h.adpf_preferred_rate_ns = host_adpf_preferred_rate;
    h.kgsl_set_pwrctrl = host_kgsl_pwrctrl;
    h.adpf_set_threads = host_adpf_set_threads;
}

bool android_adpf_ready() { return adpf_api().ok; }

void android_thermal_start() {
    if (nx::env_flag("NX_ROOT_CLOCKS")) std::thread(governor_main).detach();
}

void android_thermal_pause(bool paused) {
    {
        std::lock_guard lk(g_thermal_mx);
        g_thermal_paused = paused;
    }
    g_thermal_cv.notify_all();
}

void android_perf_hint_thread() {
    if (!adpf_api().ok) return;
    thread_local bool joined = false;
    if (joined) return;
    joined = true;
    acnh_platform_perf_hint_thread(int32_t(syscall(SYS_gettid)));
}

void android_perf_hint_frame(int64_t ns) {
    static std::once_flag keeper;
    std::call_once(keeper, clock_keeper_start);
    static std::once_flag said;
    std::call_once(said, [] {
        const AdpfApi& a = adpf_api();
        nx::log("adpf: API %s (getManager %d, createSession %d, report %d, close %d)", a.ok ? "found" : "missing",
                a.get_manager != nullptr, a.create != nullptr, a.report != nullptr, a.close != nullptr);
    });
    if (!adpf_api().ok) return;
    acnh_platform_perf_hint_frame(ns);
}

}  // namespace nx::plat::detail
#endif  // defined(__ANDROID__)
