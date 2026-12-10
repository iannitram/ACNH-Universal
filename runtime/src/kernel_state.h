/**
 * @file kernel_state.h
 * @brief Internal kernel state declarations shared across handle management, `svc*` waits, and stall/hang diagnostics.
 *
 * Exposes thread, mutex/condvar wait, and diagnostic helpers bridging `kernel_wrapper.cpp` and `crates/runtime/src/kernel/`.
 */
#pragma once

#include <atomic>
#include <memory>
#include <mutex>
#include <vector>

#include "kernel.h"

namespace nx::kstate {

constexpr uint32_t kHandleWaitMask = 0x40000000;
constexpr uint32_t kPseudoCurrentThread = 0xFFFF8000;
constexpr uint32_t kPseudoCurrentProcess = 0xFFFF8001;

extern std::recursive_mutex g_k;              // the "kernel lock"
extern std::vector<KThread*> g_sync_waiters;  // threads in WaitSynchronization: woken by any change of waitable state
extern uint32_t g_next_handle;
extern std::atomic<uint64_t> g_next_thread_id;
extern uint64_t g_heap_size;

extern std::vector<KThread*> g_mutex_waiters;  // FIFO
extern std::vector<KThread*> g_cv_waiters;
extern std::vector<KThread*> g_addr_waiters;

extern thread_local KThread* t_self;

extern std::mutex g_all_lock;  // every thread ever created, for the hang report
extern std::vector<std::weak_ptr<KThread>> g_all;

}  // namespace nx::kstate
