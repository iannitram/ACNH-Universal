//! Horizon OS Supervisor Call (`SVC`) implementations and domain dispatchers (issues #356, #852).
//!
//! # Horizon User-Space Synchronization Primitives
//!
//! Unlike POSIX pthreads on older kernels, Horizon implements uncontended locks entirely in guest
//! user space and traps into the kernel *only* on contention:
//!
//! - **User-Space Mutexes (`svcArbitrateLock` `0x1A` / `svcArbitrateUnlock` `0x1B`)**:
//!   A guest `nn::os::MutexType` is a single 32-bit word in guest RAM holding the owner thread's
//!   `Handle`, ORed with [`HANDLE_WAIT_MASK`] (`0x4000_0000`) whenever at least one waiter is
//!   parked. `svcArbitrateLock` atomically re-verifies that the word still equals
//!   `owner | HANDLE_WAIT_MASK` under `KERNEL_LOCK` before parking so an unlock racing with a
//!   lock attempt can never lose a wakeup.
//! - **Process-Wide Condition Variables (`svcWaitProcessWideKey` `0x1C` /
//!   `svcSignalProcessWideKey` `0x1D`)**:
//!   Atomically marks the condition-variable word non-zero (`1`), unlocks the companion guest
//!   mutex via `unlock_mutex_locked`, and parks. On `SignalProcessWideKey`, woken threads either
//!   claim the companion mutex directly via atomic CAS (if free) or requeue onto `mutex_waiters`
//!   with `HANDLE_WAIT_MASK` set ("wait morphing"), avoiding thundering-herd wakeups.
//! - **Address Arbiters / Futexes (`svcWaitForAddress` `0x34` / `svcSignalToAddress` `0x35`)**:
//!   General compare-and-park / modify-and-wake futexes backing `nn::os::LightEventType`,
//!   `SemaphoreType`, and barrier primitives (`WaitIfLessThan`, `DecrementAndWaitIfLessThan`,
//!   `WaitIfEqual`).
//! - **Waitable Kernel Objects (`svcWaitSynchronization` `0x18`)**:
//!   Polls up to 64 event/thread handles (`KReadableEvent`, `KThread`), parking on a per-thread
//!   monotonic `sync_seq` counter until `notify_all_locked` or `svcCancelSynchronization` (`0x19`)
//!   fires.
//!
//! # SVC ABI Return Convention
//!
//! Almost every Horizon SVC writes a 32-bit `Result` code into `x0` and secondary outputs (`Handle`,
//! `addr`, `prio`, `id`, `index`) into `x1`/`x2`. Three SVCs are special and return directly
//! without overwriting `x0` with `RC_OK`:
//! - `0x0B` (`svcSleepThread`): `void` return.
//! - `0x10` (`svcGetCurrentProcessorNumber`): returns processor index directly in `x0`.
//! - `0x1E` (`svcGetSystemTick`): returns 64-bit 19.2 MHz tick counter directly in `x0`.

use super::*;
#[allow(unused_imports)]
use crate::sync::{CondvarExt, LockExt, RwLockExt};

// ---- Synchronization & Futex Primitives --------------------------------------------------------

/// `SVC 0x1A` (`svcArbitrateLock`): parks the calling thread if the guest mutex word at `addr`
/// still holds `owner | HANDLE_WAIT_MASK`.
pub(crate) fn svc_arbitrate_lock(owner: u32, addr: u64, tag: u32) -> u32 {
    let _kl = KERNEL_LOCK.lock();
    let Some(self_t) = current_thread() else {
        return RC_INVALID_STATE;
    };
    // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
    if unsafe { load32(addr) } != (owner | HANDLE_WAIT_MASK) {
        return RC_OK;
    }
    {
        let mut d = self_t.data.lock_or_recover();
        d.wake = false;
        d.wait_mutex = addr;
        d.wait_tag = tag;
    }
    kstate()
        .lock_or_recover()
        .mutex_waiters
        .push(Arc::clone(&self_t));
    block_thread(&self_t, -1);
    let res = self_t.data.lock_or_recover().wait_result;
    res
}

/// `SVC 0x1B` (`svcArbitrateUnlock`): transfers ownership of the guest mutex at `addr` to the next
/// waiting thread (or zeroes it if none), flushing condvar wakeups after `KERNEL_LOCK` drops.
pub(crate) fn svc_arbitrate_unlock(addr: u64) -> u32 {
    let _wakes = DeferredWakeScope;
    let _kl = KERNEL_LOCK.lock();
    let mut ks = kstate().lock_or_recover();
    unlock_mutex_locked(&mut ks, addr);
    RC_OK
}

/// `SVC 0x1C` (`svcWaitProcessWideKeyAtomic`): atomically releases `mutex`, marks `key` waited,
/// and parks `tag` on `cv_waiters` with optional `timeout` (nanoseconds; negative = infinite).
pub(crate) fn svc_wait_process_wide_key(mutex: u64, key: u64, tag: u32, timeout: i64) -> u32 {
    let _wakes = DeferredWakeScope;
    let _kl = KERNEL_LOCK.lock();
    let Some(self_t) = current_thread() else {
        return RC_INVALID_STATE;
    };
    {
        let mut d = self_t.data.lock_or_recover();
        d.wake = false;
        d.wait_mutex = mutex;
        d.wait_key = key;
        d.wait_tag = tag;
        d.wait_result = 0;
    }
    {
        let mut ks = kstate().lock_or_recover();
        ks.cv_waiters.push(Arc::clone(&self_t));
        // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
        unsafe { store32(key, 1) };
        unlock_mutex_locked(&mut ks, mutex);
    }
    if block_thread(&self_t, timeout) {
        return self_t.data.lock_or_recover().wait_result;
    }
    let mut ks = kstate().lock_or_recover();
    remove_thread(&mut ks.cv_waiters, &self_t);
    remove_thread(&mut ks.mutex_waiters, &self_t);
    let others = ks
        .cv_waiters
        .iter()
        .any(|t| t.data.lock_or_recover().wait_key == key);
    if !others {
        // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
        unsafe { store32(key, 0) };
    }
    RC_TIMEOUT
}

/// `SVC 0x1D` (`svcSignalProcessWideKey`): wakes up to `count` (`<= 0` = all) threads waiting on
/// `key`, either handing them their companion guest mutex directly or morphing them onto
/// `mutex_waiters` with [`HANDLE_WAIT_MASK`] set.
pub(crate) fn svc_signal_process_wide_key(key: u64, count: i32) -> u32 {
    let _wakes = DeferredWakeScope;
    let _kl = KERNEL_LOCK.lock();
    let mut ks = kstate().lock_or_recover();
    let mut n = 0i32;
    let mut i = 0usize;
    while i < ks.cv_waiters.len() && (count <= 0 || n < count) {
        let match_key = ks.cv_waiters[i].data.lock_or_recover().wait_key == key;
        if !match_key {
            i += 1;
            continue;
        }
        let t = ks.cv_waiters.remove(i);
        n += 1;
        let (wait_mutex, wait_tag) = {
            let d = t.data.lock_or_recover();
            (d.wait_mutex, d.wait_tag)
        };
        loop {
            // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
            let v = unsafe { load32(wait_mutex) };
            if v == 0 {
                // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
                if unsafe { !cas32(wait_mutex, 0, wait_tag) } {
                    continue;
                }
                wake_thread(&t);
                break;
            }
            // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
            if (v & HANDLE_WAIT_MASK) == 0 && unsafe { !cas32(wait_mutex, v, v | HANDLE_WAIT_MASK) }
            {
                continue;
            }
            ks.mutex_waiters.push(t);
            break;
        }
    }
    let others = ks
        .cv_waiters
        .iter()
        .any(|t| t.data.lock_or_recover().wait_key == key);
    if !others {
        // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
        unsafe { store32(key, 0) };
    }
    RC_OK
}

const MAIN_THREAD_ID: u64 = 0x50;

static MAIN_WAIT_COUNT: AtomicU64 = AtomicU64::new(0);
static MAIN_WAIT_NS: AtomicU64 = AtomicU64::new(0);
static MAIN_WAIT_MAX_NS: AtomicU64 = AtomicU64::new(0);
static MAIN_WAIT_MAX_ADDR: AtomicU64 = AtomicU64::new(0);
static MAIN_WAIT_MAX_LR: AtomicU64 = AtomicU64::new(0);
static MAIN_WAIT_ACTIVE_ADDR: AtomicU64 = AtomicU64::new(0);
static MAIN_WAIT_ACTIVE_LR: AtomicU64 = AtomicU64::new(0);

/// Resets and formats the main thread's `svcWaitForAddress` (e.g. `nn::os::WaitLightEvent`)
/// activity over the last interval for the 1 Hz movie-playback diagnostic line.
pub(crate) fn format_main_wait_diag() -> String {
    let count = MAIN_WAIT_COUNT.swap(0, Ordering::Relaxed);
    let total_ns = MAIN_WAIT_NS.swap(0, Ordering::Relaxed);
    let max_ns = MAIN_WAIT_MAX_NS.swap(0, Ordering::Relaxed);
    let max_addr = MAIN_WAIT_MAX_ADDR.swap(0, Ordering::Relaxed);
    let max_lr = MAIN_WAIT_MAX_LR.swap(0, Ordering::Relaxed);
    let active_addr = MAIN_WAIT_ACTIVE_ADDR.load(Ordering::Relaxed);
    let active_lr = MAIN_WAIT_ACTIVE_LR.load(Ordering::Relaxed);
    let describe = |pc: u64| {
        if pc == 0 {
            String::from("0")
        } else if HOST.get().is_some() {
            host_describe(pc)
        } else {
            format!("{pc:#x}")
        }
    };
    let active = if active_addr != 0 {
        format!(" active={active_addr:x}@{}", describe(active_lr))
    } else {
        String::new()
    };
    if count == 0 && active_addr == 0 {
        return String::from("none");
    }
    format!(
        "waits={count} total={:.1}ms max={:.1}ms addr={max_addr:x}@{}{active}",
        total_ns as f64 / 1e6,
        max_ns as f64 / 1e6,
        describe(max_lr),
    )
}

/// `SVC 0x34` (`svcWaitForAddress`): Horizon futex wait supporting `ArbitrationType`:
/// - `0` (`WaitIfLessThan`): parks if `*addr < value`.
/// - `1` (`DecrementAndWaitIfLessThan`): if `*addr < value`, decrements `*addr` and parks.
/// - `2` (`WaitIfEqual`): parks if `*addr == value`.
pub(crate) fn svc_wait_for_address(
    addr: u64,
    wait_type: u32,
    value: i32,
    timeout: i64,
    caller_lr: u64,
) -> u32 {
    let self_t = current_thread();
    if addr == trace_addr() && addr != 0 {
        let h = self_t.as_ref().map_or(0, |t| t.handle);
        host_log(&format!(
            "arb: thread {h:x} waits on {addr:x} type {wait_type} value {value} (memory {}) timeout {timeout}",
            // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
            unsafe { load32(addr) as i32 }
        ));
    }
    let _kl = KERNEL_LOCK.lock();
    let Some(self_t) = self_t else {
        return RC_INVALID_STATE;
    };
    // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
    let cur = unsafe { load32(addr) as i32 };
    match wait_type {
        0 => {
            if cur >= value {
                return RC_INVALID_STATE;
            }
        }
        1 => {
            if cur >= value {
                return RC_INVALID_STATE;
            }
            // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
            unsafe { store32(addr, (cur - 1) as u32) };
        }
        2 => {
            if cur != value {
                return RC_INVALID_STATE;
            }
        }
        _ => return RC_INVALID_ENUM,
    }
    if timeout == 0 {
        return RC_TIMEOUT;
    }
    {
        let mut d = self_t.data.lock_or_recover();
        d.wake = false;
        d.wait_addr = addr;
        d.wait_result = 0;
    }
    let is_main = self_t.id == MAIN_THREAD_ID;
    let wait_start = if is_main {
        MAIN_WAIT_ACTIVE_LR.store(caller_lr, Ordering::Relaxed);
        MAIN_WAIT_ACTIVE_ADDR.store(addr, Ordering::Relaxed);
        Some(Instant::now())
    } else {
        None
    };
    kstate()
        .lock_or_recover()
        .addr_waiters
        .push(Arc::clone(&self_t));
    let woken = block_thread(&self_t, timeout);
    if let Some(t0) = wait_start {
        MAIN_WAIT_ACTIVE_ADDR.store(0, Ordering::Relaxed);
        let ns = t0.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        MAIN_WAIT_COUNT.fetch_add(1, Ordering::Relaxed);
        MAIN_WAIT_NS.fetch_add(ns, Ordering::Relaxed);
        if ns >= MAIN_WAIT_MAX_NS.load(Ordering::Relaxed) {
            MAIN_WAIT_MAX_NS.store(ns, Ordering::Relaxed);
            MAIN_WAIT_MAX_ADDR.store(addr, Ordering::Relaxed);
            MAIN_WAIT_MAX_LR.store(caller_lr, Ordering::Relaxed);
        }
    }
    if !woken {
        let mut ks = kstate().lock_or_recover();
        remove_thread(&mut ks.addr_waiters, &self_t);
        return RC_TIMEOUT;
    }
    let res = self_t.data.lock_or_recover().wait_result;
    res
}

/// Pure Horizon state-transition rule for `svcSignalToAddress` (`SignalType` 0, 1, 2).
///
/// `SignalType == 2` (`ModifyByWaitingCountAndSignalIfEqual`) encodes `nn::os::LightEvent`
/// transitions by adjusting `value` based on whether any threads remain waiting after `count`
/// threads are woken.
pub fn compute_signal_to_address_update(
    wait_type: u32,
    value: i32,
    count: i32,
    waiters: usize,
) -> Result<i32, u32> {
    match wait_type {
        0 => Ok(value),
        1 => Ok(value.wrapping_add(1)),
        2 => {
            let updated = if count <= 0 {
                if waiters > 0 {
                    value.wrapping_sub(2)
                } else {
                    value.wrapping_add(1)
                }
            } else if waiters > 0 {
                if waiters <= count as usize {
                    value.wrapping_sub(1)
                } else {
                    value
                }
            } else {
                value.wrapping_add(1)
            }
            ;
            Ok(updated)
        }
        _ => Err(RC_INVALID_ENUM),
    }
}

/// `SVC 0x35` (`svcSignalToAddress`): atomically updates `*addr` according to `sig_type` and wakes
/// up to `count` (`<= 0` = all) threads parked in `svcWaitForAddress(addr, ...)`.
pub(crate) fn svc_signal_to_address(addr: u64, sig_type: u32, value: i32, count: i32) -> u32 {
    if addr == trace_addr() && addr != 0 {
        let h = current_thread().map_or(0, |t| t.handle);
        host_log(&format!(
            "arb: thread {h:x} signals {addr:x} type {sig_type} value {value} count {count} (memory {})",
            // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
            unsafe { load32(addr) as i32 }
        ));
    }
    let _wakes = DeferredWakeScope;
    let _kl = KERNEL_LOCK.lock();
    let mut ks = kstate().lock_or_recover();
    let waiters = ks
        .addr_waiters
        .iter()
        .filter(|t| t.data.lock_or_recover().wait_addr == addr)
        .count();
    match sig_type {
        0 => {}
        1 => {
            // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
            if unsafe { !cas32(addr, value as u32, value.wrapping_add(1) as u32) } {
                return RC_INVALID_STATE;
            }
        }
        2 => {
            let updated = match compute_signal_to_address_update(sig_type, value, count, waiters) {
                Ok(v) => v,
                Err(rc) => return rc,
            };
            // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
            if unsafe { !cas32(addr, value as u32, updated as u32) } {
                return RC_INVALID_STATE;
            }
        }
        _ => return RC_INVALID_ENUM,
    }
    let mut n = 0i32;
    let mut i = 0usize;
    while i < ks.addr_waiters.len() && (count <= 0 || n < count) {
        if ks.addr_waiters[i].data.lock_or_recover().wait_addr != addr {
            i += 1;
            continue;
        }
        let t = ks.addr_waiters.remove(i);
        wake_thread(&t);
        n += 1;
    }
    RC_OK
}

/// Parks `self_t` on its condvar until `sync_seq` advances (from `notify_all_locked`), `cancel` is
/// set, or `deadline` expires. Returns `true` only if `deadline` expired with no wake/cancel.
///
/// Re-checking `sync_seq` and `cancel` under `self_t.data` after releasing `KERNEL_LOCK` closes
/// the lost-wakeup window where `notify_all_locked()` or `svcCancelSynchronization` ran between
/// `KERNEL_LOCK.unlock_all()` and `cv.wait`.
pub(crate) fn wait_sync_park(self_t: &Arc<KThread>, seq: u64, deadline: Option<Instant>) -> bool {
    let mut d = self_t.data.lock_or_recover();
    if let Some(dl) = deadline {
        while d.sync_seq == seq && !d.cancel {
            let now = Instant::now();
            if now >= dl {
                return true;
            }
            let (guard, res) = self_t.cv.wait_timeout_or_recover(d, dl - now);
            d = guard;
            if res.timed_out() && d.sync_seq == seq && !d.cancel {
                return true;
            }
        }
        false
    } else {
        while d.sync_seq == seq && !d.cancel {
            d = self_t.cv.wait_or_recover(d);
        }
        false
    }
}

/// `SVC 0x18` (`svcWaitSynchronization`): waits until at least one handle in
/// `handles_ptr[0..count]` becomes signaled (writing its index to `c.x[1]` and consuming auto-clear
/// events), `svcCancelSynchronization` cancels the thread, or `timeout` expires.
pub(crate) fn svc_wait_synchronization(
    c: &mut AcnhCpu,
    handles_ptr: u64,
    count: i32,
    timeout: i64,
) -> u32 {
    let _kl = KERNEL_LOCK.lock();
    let mut handles = Vec::with_capacity(count.max(0) as usize);
    for i in 0..count.max(0) {
        // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
        let h = unsafe { ld_u32(handles_ptr + 4 * (i as u64)) };
        let sig = (host().obj_signaled)(h);
        if sig < 0 {
            let first_time = kstate().lock_or_recover().invalid_wait_handles.insert(h);
            if first_time {
                host_log(&format!(
                    "svcWaitSynchronization: invalid handle {h:x} (lr {})",
                    host_describe(c.x[30])
                ));
                backtrace_cpu(c);
            }
            return RC_INVALID_HANDLE;
        }
        handles.push(h);
    }

    let ready_idx = |hs: &[u32]| -> Option<usize> {
        for (i, &h) in hs.iter().enumerate() {
            if (host().obj_signaled)(h) > 0 {
                return Some(i);
            }
        }
        None
    };

    let Some(self_t) = current_thread() else {
        return RC_INVALID_STATE;
    };
    kstate()
        .lock_or_recover()
        .sync_waiters
        .push(Arc::clone(&self_t));
    struct LeaveGuard(Arc<KThread>);
    impl Drop for LeaveGuard {
        fn drop(&mut self) {
            let mut ks = kstate().lock_or_recover();
            remove_thread(&mut ks.sync_waiters, &self.0);
        }
    }
    let _leave = LeaveGuard(Arc::clone(&self_t));

    let deadline = if timeout < 0 {
        None
    } else {
        Some(Instant::now() + Duration::from_nanos(timeout as u64))
    };

    loop {
        if let Some(idx) = ready_idx(&handles) {
            c.x[1] = idx as u64;
            (host().obj_consume)(handles[idx]);
            return RC_OK;
        }
        if timeout == 0 {
            return RC_TIMEOUT;
        }
        let seq = {
            let mut d = self_t.data.lock_or_recover();
            if d.cancel {
                d.cancel = false;
                return RC_CANCELLED;
            }
            d.sync_seq
        };
        let depth = KERNEL_LOCK.unlock_all();
        let timed_out = wait_sync_park(&self_t, seq, deadline);
        KERNEL_LOCK.relock_all(depth);
        if timed_out && ready_idx(&handles).is_none() {
            return RC_TIMEOUT;
        }
    }
}

// ---- Guest Thread Lifecycle --------------------------------------------------------------------

/// Host OS thread entry point passed to `host().start_thread` on `svcStartThread` (`SVC 0x09`).
extern "C-unwind" fn thread_main_trampoline(p: *mut c_void) {
    // SAFETY: p came from Arc::into_raw on a KThread when StartThread ran, handing one strong count to this OS thread.
    let t = unsafe { Arc::from_raw(p as *const KThread) };
    set_current_thread(Some(Arc::clone(&t)));
    {
        let mut d = t.data.lock_or_recover();
        d.host_tid = (host().current_thread_id)();
    }
    let name = format!("g{:x}", t.id);
    if let Ok(c_name) = CString::new(name) {
        (host().set_thread_name)(c_name.as_ptr());
        (host().cpu_profile_register)(c_name.as_ptr());
    }
    let mut ctx_copy = t.data.lock_or_recover().ctx;
    (host().call_guest)(&mut ctx_copy, t.entry);
    t.data.lock_or_recover().ctx = ctx_copy;

    let _kl = KERNEL_LOCK.lock();
    t.data.lock_or_recover().exited = true;
    (host().on_thread_exited)(t.handle);
    notify_all_locked();
}

/// Allocates a guest `0x1000`-byte Thread-Local Region (`TPIDRRO_EL0`) and `0x4000`-byte C++ TLS
/// block (`TPIDR_EL0`, linked at `tls + 0x1F0`), registers a new `KThread`, and notifies the C++
/// host wrapper so `KThread` is waitable via `svcWaitSynchronization`.
pub(crate) fn new_thread(entry: u64, arg: u64, sp: u64, prio: i32, core: i32) -> Arc<KThread> {
    let id = NEXT_THREAD_ID.fetch_add(1, Ordering::SeqCst);
    let tls = (host().kernel_alloc)(0x1000, 0x1000);
    let block = (host().kernel_alloc)(0x4000, 0x1000);
    (host().init_tls_block)(block);
    // SAFETY: `tls` is a freshly committed 0x1000-byte kernel page; `+0x1F0` is within bounds.
    unsafe { st_u64(tls + 0x1F0, block) };
    let handle = alloc_handle();
    let t = KThread::new(handle, id, entry, arg, sp, tls, block, prio, core);
    threads().write_or_recover().insert(handle, Arc::clone(&t));
    all_threads().lock_or_recover().push(Arc::clone(&t));
    (host().on_thread_created)(handle, id, entry, tls, prio, core);
    t
}

/// Bumps `sync_seq` and wakes every thread currently inside `svcWaitSynchronization`.
pub(crate) fn notify_all_locked() {
    let waiters: Vec<Arc<KThread>> = kstate().lock_or_recover().sync_waiters.clone();
    for t in waiters {
        {
            let mut d = t.data.lock_or_recover();
            d.sync_seq = d.sync_seq.wrapping_add(1);
        }
        t.cv.notify_one();
    }
}

/// Resolves a thread handle (or [`PSEUDO_CURRENT_THREAD`]) under a shared read lock.
pub(crate) fn get_thread(handle: u32) -> Option<Arc<KThread>> {
    if handle == PSEUDO_CURRENT_THREAD {
        return current_thread();
    }
    threads().read_or_recover().get(&handle).cloned()
}

// ---- Decomposed SVC Domain Handlers ------------------------------------------------------------

/// Serializes a 40-byte Horizon `MemoryInfo` struct into guest memory at `p` for `svcQueryMemory`.
pub(crate) fn write_meminfo(p: u64, addr: u64, size: u64, state: u32, perm: u32) {
    // SAFETY: `p` is a guest-supplied MemoryInfo output slot of 0x28 bytes, mapped for the life of the process; the stores are unaligned-safe.
    unsafe {
        st_u64(p, addr);
        st_u64(p + 8, size);
        st_u32(p + 16, state);
        st_u32(p + 20, 0);
        st_u32(p + 24, perm);
        st_u32(p + 28, 0);
        st_u32(p + 32, 0);
        st_u32(p + 36, 0);
    }
}

/// Handles virtual/physical/shared/transfer memory SVCs (`0x01..0x06`, `0x13..0x15`, `0x2C..0x2D`,
/// `0x51..0x52`).
fn svc_memory_op(c: &mut AcnhCpu, imm: u32) -> u32 {
    let bounds = region_bounds();
    match imm {
        0x01 => {
            // svcSetHeapSize(out_addr, size x1)
            let size = c.x[1];
            if size > bounds.heap_max {
                return RC_OUT_OF_MEMORY;
            }
            let _kl = KERNEL_LOCK.lock();
            let prev = kstate().lock_or_recover().heap_size;
            if size > prev {
                (host().commit)(bounds.heap_base + prev, size - prev);
            }
            (host().vm_set)(bounds.heap_base, bounds.heap_max, MEM_INACCESSIBLE, 0);
            if size > 0 {
                (host().vm_set)(bounds.heap_base, size, MEM_HEAP, 3);
            }
            if size != prev {
                host_log(&format!(
                    "svcSetHeapSize({size:#x}) from {}",
                    host_describe(c.x[30])
                ));
            }
            kstate().lock_or_recover().heap_size = size;
            c.x[1] = bounds.heap_base;
            RC_OK
        }
        0x02 | 0x03 | 0x14 => RC_OK,
        0x04 => {
            // svcMapMemory(dst x0, src x1, size x2)
            let (dst, src, size) = (c.x[0], c.x[1], c.x[2]);
            (host().commit)(dst, size);
            // SAFETY: `src` and `dst` are non-overlapping guest memory ranges of `size` bytes committed above.
            unsafe {
                std::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, size as usize);
            }
            let st = if dst.wrapping_sub(bounds.stack_base) < bounds.stack_size {
                MEM_STACK
            } else {
                MEM_ALIAS
            };
            (host().vm_set)(dst, size, st, 3);
            RC_OK
        }
        0x05 => {
            // svcUnmapMemory(dst x0, src x1, size x2)
            let (dst, src, size) = (c.x[0], c.x[1], c.x[2]);
            // SAFETY: `dst` and `src` are non-overlapping guest memory ranges of `size` bytes mapped before decommit.
            unsafe {
                std::ptr::copy_nonoverlapping(dst as *const u8, src as *mut u8, size as usize);
            }
            (host().decommit)(dst, size);
            (host().vm_set)(dst, size, MEM_FREE, 0);
            RC_OK
        }
        0x06 => {
            // svcQueryMemory(meminfo* x0, pageinfo* x1, addr x2)
            let (mut addr, mut size, mut state, mut perm) = (0, 0, 0, 0);
            (host().vm_query)(c.x[2], &mut addr, &mut size, &mut state, &mut perm);
            write_meminfo(c.x[0], addr, size, state, perm);
            c.x[1] = 0;
            RC_OK
        }
        0x13 => (host().shared_mem_map)(c.x[0] as u32, c.x[1], c.x[2]),
        0x15 => {
            // svcCreateTransferMemory(out_handle, addr x1, size x2, perm w3)
            let h = alloc_handle();
            (host().on_transfer_memory_created)(h, c.x[1], c.x[2]);
            c.x[1] = h as u64;
            RC_OK
        }
        0x2C => {
            // svcMapPhysicalMemory(addr x0, size x1)
            (host().commit)(c.x[0], c.x[1]);
            (host().vm_set)(c.x[0], c.x[1], MEM_HEAP, 3);
            RC_OK
        }
        0x2D => {
            // svcUnmapPhysicalMemory(addr x0, size x1)
            (host().decommit)(c.x[0], c.x[1]);
            let st = if c.x[0].wrapping_sub(bounds.alias_base) < bounds.alias_size {
                MEM_FREE
            } else {
                MEM_INACCESSIBLE
            };
            (host().vm_set)(c.x[0], c.x[1], st, 0);
            RC_OK
        }
        0x51 => (host().map_transfer_memory)(c.x[0] as u32, c.x[1], c.x[2]),
        0x52 => (host().unmap_transfer_memory)(c.x[0] as u32, c.x[1], c.x[2]),
        _ => RC_OK,
    }
}

/// Handles `SVC 0x0B` (`svcSleepThread`), distinguishing positive nanosecond sleeps from `ns <= 0`
/// yield hints (`YieldType_WithoutCoreMigration` / `WithCoreMigration` / `ToAnyThread`) and
/// applying progress-aware yield back-off when a guest thread spins without changing `x19..x28`.
fn svc_sleep_or_yield(c: &AcnhCpu) {
    let ns = c.x[0] as i64;
    if ns > 0 {
        SLEEP_CALLS.fetch_add(1, Ordering::Relaxed);
        if let Some(t) = current_thread() {
            t.data.lock_or_recover().yb_run = 0;
        }
        (host().sleep_ns)(ns);
        return;
    }

    YIELD_CALLS.fetch_add(1, Ordering::Relaxed);
    let Some(t) = current_thread() else {
        (host().yield_thread)();
        return;
    };
    let now = (host().monotonic_ns)();
    let (yb_on, start_ns, cap_ns) = yb_config();
    if !spin_naps_enabled() && yb_on {
        let mut regs = [0u64; 10];
        regs.copy_from_slice(&c.x[19..29]);
        let action = {
            let mut d = t.data.lock_or_recover();
            if d.yb_run == 0 || yield_backoff_progress(&d.yb_regs, &regs) {
                d.yb_run = now;
                d.yb_regs = regs;
                0
            } else {
                yield_backoff_sleep_ns(now.saturating_sub(d.yb_run), start_ns, cap_ns)
            }
        };
        if action > 0 {
            YIELD_NAPS.fetch_add(1, Ordering::Relaxed);
            (host().sleep_ns)(action as i64);
        } else {
            (host().yield_thread)();
        }
        return;
    }

    let do_yield = {
        let mut d = t.data.lock_or_recover();
        if now.saturating_sub(d.last_yield) > 2_000_000 {
            d.yields = 0;
        }
        if !spin_naps_enabled() {
            true
        } else {
            d.yields += 1;
            d.yields <= 32
        }
    };
    if do_yield {
        (host().yield_thread)();
    } else {
        (host().sleep_ns)(500_000);
    }
    t.data.lock_or_recover().last_yield = (host().monotonic_ns)();
}

/// Handles thread creation, startup, exit, priority, affinity, and ID SVCs (`0x08..0x10`, `0x25`).
///
/// Returns `None` when the SVC writes its return value directly into `x0` (`0x10`
/// `GetCurrentProcessorNumber`) rather than a Horizon `Result`.
fn svc_thread_op(c: &mut AcnhCpu, imm: u32) -> Option<u32> {
    match imm {
        0x08 => {
            // svcCreateThread(out_handle, entry x1, arg x2, stack_top x3, prio w4, core w5)
            let entry = c.x[1];
            let t = new_thread(entry, c.x[2], c.x[3], c.x[4] as i32, c.x[5] as i32);
            let h = t.handle;
            c.x[1] = h as u64;
            if (host().get_trace)() {
                host_log(&format!(
                    "CreateThread {} handle {h:x}",
                    host_describe(entry)
                ));
            }
            Some(RC_OK)
        }
        0x09 => {
            // svcStartThread(handle x0)
            if let Some(t) = get_thread(c.x[0] as u32) {
                t.data.lock_or_recover().started = true;
                let raw = Arc::into_raw(t) as *mut c_void;
                (host().start_thread)(thread_main_trampoline, raw, 64usize << 20);
                Some(RC_OK)
            } else {
                Some(RC_INVALID_HANDLE)
            }
        }
        0x0A => {
            // svcExitThread()
            if let Some(t) = current_thread() {
                let _kl = KERNEL_LOCK.lock();
                t.data.lock_or_recover().exited = true;
                (host().on_thread_exited)(t.handle);
                notify_all_locked();
            }
            (host().exit_thread)();
            Some(RC_OK)
        }
        0x0C => {
            // svcGetThreadPriority(out_prio, handle x1)
            c.x[1] = get_thread(c.x[1] as u32)
                .map_or(44u64, |t| t.data.lock_or_recover().prio as u32 as u64);
            Some(RC_OK)
        }
        0x0D => {
            // svcSetThreadPriority(handle x0, prio x1)
            if let Some(t) = get_thread(c.x[0] as u32) {
                t.data.lock_or_recover().prio = c.x[1] as i32;
            }
            Some(RC_OK)
        }
        0x0E => {
            // svcGetThreadCoreMask(out_core, out_mask, handle x2)
            c.x[1] = get_thread(c.x[2] as u32)
                .map_or(0u64, |t| t.data.lock_or_recover().core as u32 as u64);
            c.x[2] = 0xF;
            Some(RC_OK)
        }
        0x0F => {
            // svcSetThreadCoreMask(handle x0, ideal_core w1, affinity_mask x2)
            let h = c.x[0] as u32;
            let mut core_out = 0i32;
            let rc = (host().set_thread_core_mask)(h, c.x[1] as i32, c.x[2], &mut core_out);
            if let Some(t) = get_thread(h) {
                t.data.lock_or_recover().core = core_out;
            }
            Some(rc)
        }
        0x10 => {
            // svcGetCurrentProcessorNumber() -> core index in x0
            c.x[0] = current_thread().map_or(0u64, |t| t.data.lock_or_recover().core.max(0) as u64);
            None
        }
        0x25 => {
            // svcGetThreadId(out_id, handle x1) — lock-free read of immutable `t.id`
            c.x[1] = get_thread(c.x[1] as u32).map_or(0, |t| t.id);
            Some(RC_OK)
        }
        _ => Some(RC_OK),
    }
}

/// Handles synchronization, event, handle, system-tick, and IPC SVCs (`0x11..0x12`, `0x16..0x22`,
/// `0x34..0x36`, `0x45`).
///
/// Returns `None` for `0x1E` (`svcGetSystemTick`), which places its 64-bit tick result directly in
/// `x0`.
fn svc_sync_or_ipc_op(c: &mut AcnhCpu, imm: u32) -> Option<u32> {
    match imm {
        0x11 => {
            // svcSignalEvent(w_handle x0)
            let h = c.x[0] as u32;
            let _kl = KERNEL_LOCK.lock();
            let rc = (host().event_signal)(h);
            if rc == RC_OK {
                notify_all_locked();
            }
            Some(rc)
        }
        0x12 | 0x17 => {
            // svcClearEvent(w_handle x0) / svcResetSignal(r_handle x0)
            let h = c.x[0] as u32;
            let _kl = KERNEL_LOCK.lock();
            Some((host().event_clear)(h, imm == 0x17))
        }
        0x16 => {
            // svcCloseHandle(handle x0)
            close_handle(c.x[0] as u32);
            Some(RC_OK)
        }
        0x18 => Some(svc_wait_synchronization(
            c,
            c.x[1],
            c.x[2] as i32,
            c.x[3] as i64,
        )),
        0x19 => {
            // svcCancelSynchronization(thread_handle x0)
            let _kl = KERNEL_LOCK.lock();
            if let Some(t) = get_thread(c.x[0] as u32) {
                t.data.lock_or_recover().cancel = true;
            }
            notify_all_locked();
            Some(RC_OK)
        }
        0x1A => Some(svc_arbitrate_lock(c.x[0] as u32, c.x[1], c.x[2] as u32)),
        0x1B => Some(svc_arbitrate_unlock(c.x[0])),
        0x1C => Some(svc_wait_process_wide_key(
            c.x[0],
            c.x[1],
            c.x[2] as u32,
            c.x[3] as i64,
        )),
        0x1D => Some(svc_signal_process_wide_key(c.x[0], c.x[1] as i32)),
        0x1E => {
            // svcGetSystemTick() -> 19.2 MHz tick count in x0
            c.x[0] = compute_system_tick((host().monotonic_ns)());
            None
        }
        0x1F => {
            // svcConnectToNamedPort(out_session, name_ptr x1)
            let mut out_h = 0u64;
            let rc = ipc_connect_ptr(
                c.x[1] as *const c_char,
                if c.x[1] != 0 { Some(&mut out_h) } else { None },
            );
            if c.x[1] != 0 {
                c.x[1] = out_h;
            }
            Some(rc)
        }
        0x21 => {
            // svcSendSyncRequest(session_handle x0) — reads immutable `t.tls` lock-free
            let tls = current_thread().map_or(0, |t| t.tls);
            Some(ipc_request_inner(c, c.x[0] as u32, tls, 0x100))
        }
        0x22 => {
            // svcSendSyncRequestWithUserBuffer(buf x0, size x1, session_handle x2)
            Some(ipc_request_inner(c, c.x[2] as u32, c.x[0], c.x[1]))
        }
        0x34 => Some(svc_wait_for_address(
            c.x[0],
            c.x[1] as u32,
            c.x[2] as i32,
            c.x[3] as i64,
            c.x[30],
        )),
        0x35 => Some(svc_signal_to_address(
            c.x[0],
            c.x[1] as u32,
            c.x[2] as i32,
            c.x[3] as i32,
        )),
        0x36 => Some(RC_OK),
        0x45 => {
            // svcCreateEvent(out_write x1, out_read x2)
            let w = alloc_handle();
            let r = alloc_handle();
            (host().on_event_created)(w, r);
            c.x[1] = w as u64;
            c.x[2] = r as u64;
            Some(RC_OK)
        }
        _ => Some(RC_OK),
    }
}

/// Handles process info, debug logging, exception abort, and unknown SVC fallbacks (`0x07`,
/// `0x24`, `0x26..0x2A`).
fn svc_info_or_debug_op(c: &mut AcnhCpu, imm: u32, pc: u64) -> u32 {
    match imm {
        0x07 => {
            host_log("svcExitProcess");
            (host().exit_process)(0);
            RC_OK
        }
        0x24 => {
            // svcGetProcessId(out_pid, handle x1)
            c.x[1] = 0x51;
            RC_OK
        }
        0x26 => {
            // svcBreak(reason x0, arg x1, size x2)
            if c.x[2] == 4 && c.x[1] != 0 {
                // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
                let r = unsafe { ld_u32(c.x[1]) };
                host_log(&format!(
                    "abort with Result {r:#x} (module {}, description {})",
                    r & 0x1FF,
                    (r >> 9) & 0x1FFF
                ));
            }
            backtrace_cpu(c);
            host_fatal(&format!(
                "svcBreak({:x}, {:x}, {:x}) from {}",
                c.x[0],
                c.x[1],
                c.x[2],
                host_describe(c.x[30])
            ));
        }
        0x27 => {
            // svcOutputDebugString(str x0, len x1)
            if c.x[0] != 0 {
                // SAFETY: `c.x[0]..c.x[0] + c.x[1]` is a guest debug string buffer mapped for the call duration.
                let slice =
                    unsafe { std::slice::from_raw_parts(c.x[0] as *const u8, c.x[1] as usize) };
                let s = String::from_utf8_lossy(slice);
                let trimmed = s.trim_end_matches(['\n', '\r']);
                host_log(&format!("[guest] {trimmed}"));
            }
            RC_OK
        }
        0x28 => {
            host_fatal(&format!("svcReturnFromException({:x})", c.x[0]));
        }
        0x29 => {
            // svcGetInfo(out_val x1, info_type w1, handle w2, sub_id x3)
            let mut rc = RC_OK;
            c.x[1] = (host().get_info)(c.x[1] as u32, c.x[2] as u32, c.x[3], &mut rc);
            rc
        }
        0x2A => RC_OK,
        _ => {
            host_log(&format!(
                "unhandled svc {imm:#x} from {} (x0 {:x} x1 {:x} x2 {:x})",
                host_describe(pc),
                c.x[0],
                c.x[1],
                c.x[2]
            ));
            RC_OK
        }
    }
}

// ---- Top-Level SVC Router & Handle Teardown ----------------------------------------------------

/// Routes a guest AArch64 `svc #imm` trap at guest program counter `pc` to its subsystem handler.
pub(crate) fn svc_impl(c: &mut AcnhCpu, imm: u32, pc: u64) {
    if (host().get_trace)() {
        host_log(&format!("svc {imm:#x} from {}", host_describe(pc)));
    }
    if imm != 0x0B {
        // Only reset yield-backoff run state when one was actually active, avoiding a mutex lock
        // on every non-yielding SVC in the normal steady state.
        if let Some(t) = current_thread() {
            let mut d = t.data.lock_or_recover();
            if d.yb_run != 0 {
                d.yb_run = 0;
            }
        }
    }

    let rc = match imm {
        0x01..=0x06 | 0x13..=0x15 | 0x2C..=0x2D | 0x51..=0x52 => Some(svc_memory_op(c, imm)),
        0x0B => {
            svc_sleep_or_yield(c);
            None
        }
        0x08..=0x10 | 0x25 => svc_thread_op(c, imm),
        0x11..=0x12 | 0x16..=0x1F | 0x21..=0x22 | 0x34..=0x36 | 0x45 => svc_sync_or_ipc_op(c, imm),
        _ => Some(svc_info_or_debug_op(c, imm, pc)),
    };

    if let Some(code) = rc {
        c.x[0] = code as u64;
    }
}

/// Closes any kernel handle `h` (thread, C++ host object, or IPC session) without holding
/// `KERNEL_LOCK` across C++ object destructors.
pub(crate) fn close_handle(h: u32) {
    threads().write_or_recover().remove(&h);
    let released = take_host_object(h);
    ipc_close_session(h);
    if let Some(obj) = released {
        // SAFETY: the pointer is the box C++ allocated for this handle and `release` is the C++
        // deleter for that box; taking it out of `HOST_OBJECTS` first ensures this runs once.
        unsafe { (obj.release)(obj.ptr as *mut c_void) };
    }
}
