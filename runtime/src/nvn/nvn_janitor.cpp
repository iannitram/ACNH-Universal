/**
 * @file nvn_janitor.cpp
 * @brief Background janitor thread offloading retired command-pool resets and descriptor cleanup off the hot replay thread (`PHASE4.md`, C2b).
 *
 * Prevents driver-side `vkResetCommandPool` / `vkResetDescriptorPool` latency spikes from stalling frame pacing on mobile Vulkan drivers.
 */
#include <condition_variable>
#include "nx/env_flag.h"
#include <cstdlib>
#include <deque>
#include <functional>
#include <mutex>
#include <thread>

#include "nvn_vk.h"
#include "platform.h"

namespace nx::nvn {

namespace {

std::mutex g_lock;
std::condition_variable g_cv, g_done_cv;
std::deque<std::function<void()>> g_jobs;
bool g_started = false;

void run() {
    plat::set_thread_name("nvn janitor");
    for (;;) {
        std::function<void()> job;
        {
            std::unique_lock lk(g_lock);
            g_cv.wait(lk, [] { return !g_jobs.empty(); });
            job = std::move(g_jobs.front());
            g_jobs.pop_front();
        }
        job();
        {
            std::lock_guard lk(g_lock);  // pairs with janitor_wait's predicate check
        }
        g_done_cv.notify_all();
    }
}

}  // namespace

bool janitor_on() {
    static const bool on = [] {
        return nx::env_flag("NX_JANITOR", true);
    }();
    return on;
}

void janitor_run(std::function<void()> job) {
    {
        std::lock_guard lk(g_lock);
        if (!g_started) {
            g_started = true;
            std::thread(run).detach();
        }
        g_jobs.push_back(std::move(job));
    }
    g_cv.notify_one();
}

void janitor_wait(const std::atomic<bool>& done) {
    // Normally done already. A short spin, then a real wait: 200 yields kept a core busy (~3% of the replay thread in
    // a heavy island scene, where the reset of ~5,000 descriptor sets was still running): heat for nothing.
    for (int k = 0; k < 16 && !done.load(std::memory_order_acquire); k++) plat::yield();
    if (done.load(std::memory_order_acquire)) return;
    std::unique_lock lk(g_lock);
    g_done_cv.wait(lk, [&] { return done.load(std::memory_order_acquire); });
}

}  // namespace nx::nvn
