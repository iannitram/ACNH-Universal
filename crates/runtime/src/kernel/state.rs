//! Kernel object tables, `KThread` state, guest atomic memory helpers, yield back-off, and
//! thread parking primitives (issues #356, #852).
//!
//! # Low-Contention State Partitioning
//!
//! Kernel state is split across four independent synchronization domains so hot paths do not
//! collide:
//!
//! 1. **Immutable `KThread` Fields**: `handle`, `id`, `entry`, and `tls` (`TPIDRRO_EL0`) are
//!    fixed at thread creation and stored directly on `KThread` outside `Mutex<ThreadData>`.
//!    `svcSendSyncRequest` (reading `t.tls`), `svcGetThreadId` (reading `t.id`), and diagnostic
//!    loggers read them with zero lock acquisitions.
//! 2. **Lock-Free Handle Counter (`NEXT_HANDLE`)**: Kernel handle numbers start at `0x10000` (well
//!    clear of `0` and `0xFFFF_8000` pseudo-handles) and allocate via a single atomic
//!    `fetch_add`.
//! 3. **Read-Shared Registries (`THREADS`, `HOST_OBJECTS`)**: Opaque C++ kernel objects (`KEvent`,
//!    `KSharedMemory`, `KTransferMemory`) and live `KThread` handles live in dedicated
//!    [`RwLock`] maps, so concurrent `host_object(h)` and `get_thread(h)` lookups share read
//!    locks without touching `KERNEL_LOCK` or `KSTATE`.
//! 4. **Scheduler Wait Queues (`KSTATE` under `KERNEL_LOCK`)**: Only actual wait-queue mutations
//!    (`mutex_waiters`, `cv_waiters`, `addr_waiters`, `sync_waiters`) and `heap_size` touch
//!    `KSTATE`.
//!
//! # Deferred Wakes (`DeferredWakeScope`)
//!
//! Waking a parked OS thread (`Condvar::notify_one`) while the waker still holds `KERNEL_LOCK`
//! causes the woken thread to wake up immediately on another CPU core only to block again trying
//! to re-acquire `KERNEL_LOCK` ("hurry up and wait"). `DeferredWakeScope` buffers woken
//! `KThread`s in thread-local `DEFERRED_WAKES` while `KERNEL_LOCK` is held and flushes the
//! condvar notifications in `Drop` *after* `KERNEL_LOCK` is released.

use super::*;
#[allow(unused_imports)]
use crate::sync::{CondvarExt, LockExt, RwLockExt};

// ---- Thread & Kernel State ---------------------------------------------------------------------

/// Mutable per-thread scheduler, register-snapshot, and wait-queue state protected by
/// `KThread::data`.
pub(crate) struct ThreadData {
    pub(crate) ctx: AcnhCpu,
    pub(crate) host_tid: i64,
    pub(crate) last_yield: u64,
    pub(crate) yields: u32,
    pub(crate) yb_run: u64,
    pub(crate) yb_regs: [u64; 10],
    pub(crate) last_tick_call: u64,
    pub(crate) tick_spins: u32,
    pub(crate) prio: i32,
    pub(crate) core: i32,
    pub(crate) started: bool,
    pub(crate) exited: bool,
    pub(crate) cancel: bool,
    pub(crate) sync_seq: u64,
    pub(crate) wake: bool,
    pub(crate) wait_result: u32,
    pub(crate) wait_mutex: u64,
    pub(crate) wait_key: u64,
    pub(crate) wait_addr: u64,
    pub(crate) wait_tag: u32,
}

/// Horizon guest thread object (`KThread`).
///
/// Immutable identity fields (`handle`, `id`, `entry`, `tls`) live outside `data` so hot SVCs
/// (`svcSendSyncRequest`, `svcGetThreadId`, address-arbiter tracing) never contend on `data`.
/// Because `ThreadData` embeds `#[repr(C, align(16))] AcnhCpu`, `KThread` remains 16-byte aligned.
pub(crate) struct KThread {
    pub(crate) handle: u32,
    pub(crate) id: u64,
    pub(crate) entry: u64,
    pub(crate) tls: u64,
    pub(crate) data: Mutex<ThreadData>,
    pub(crate) cv: Condvar,
}

impl KThread {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        handle: u32,
        id: u64,
        entry: u64,
        arg: u64,
        sp: u64,
        tls: u64,
        block: u64,
        prio: i32,
        core: i32,
    ) -> Arc<Self> {
        let mut ctx = AcnhCpu {
            tpidr: block,
            tpidrro: tls,
            ..Default::default()
        };
        ctx.x[0] = arg;
        ctx.x[31] = sp;
        Arc::new(Self {
            handle,
            id,
            entry,
            tls,
            data: Mutex::new(ThreadData {
                ctx,
                host_tid: 0,
                last_yield: 0,
                yields: 0,
                yb_run: 0,
                yb_regs: [0; 10],
                last_tick_call: 0,
                tick_spins: 0,
                prio,
                core,
                started: false,
                exited: false,
                cancel: false,
                sync_seq: 0,
                wake: false,
                wait_result: 0,
                wait_mutex: 0,
                wait_key: 0,
                wait_addr: 0,
                wait_tag: 0,
            }),
            cv: Condvar::new(),
        })
    }

    /// Unique pointer-identity key used to remove a specific `Arc<KThread>` from waiter vectors.
    #[inline]
    pub(crate) fn ptr_id(&self) -> usize {
        self as *const KThread as usize
    }
}

/// Destructor callback supplied by C++ when registering an opaque `std::shared_ptr<KObject>*` box
/// in the kernel handle table.
pub(crate) type HostObjectRelease = unsafe extern "C" fn(*mut c_void);

/// Opaque C++ kernel object (`KEvent`, `KSharedMemory`, `KTransferMemory`) stored in
/// `HOST_OBJECTS`.
pub(crate) struct HostObject {
    pub(crate) ptr: usize,
    pub(crate) release: HostObjectRelease,
}

/// Global scheduler wait-queue and heap state protected by `KERNEL_LOCK` and `KSTATE`.
pub(crate) struct KernelState {
    pub(crate) heap_size: u64,
    pub(crate) sync_waiters: Vec<Arc<KThread>>,
    pub(crate) mutex_waiters: Vec<Arc<KThread>>,
    pub(crate) cv_waiters: Vec<Arc<KThread>>,
    pub(crate) addr_waiters: Vec<Arc<KThread>>,
    pub(crate) invalid_wait_handles: HashSet<u32>,
}

impl KernelState {
    pub(crate) fn new() -> Self {
        Self {
            heap_size: 0,
            sync_waiters: Vec::new(),
            mutex_waiters: Vec::new(),
            cv_waiters: Vec::new(),
            addr_waiters: Vec::new(),
            invalid_wait_handles: HashSet::new(),
        }
    }
}

/// Lock-free monotonic kernel handle allocator (starts at `0x10000`).
pub(crate) static NEXT_HANDLE: AtomicU32 = AtomicU32::new(0x10000);
pub(crate) static HOST_OBJECTS: OnceLock<RwLock<HashMap<u32, HostObject>>> = OnceLock::new();
pub(crate) static THREADS: OnceLock<RwLock<HashMap<u32, Arc<KThread>>>> = OnceLock::new();
pub(crate) static KSTATE: OnceLock<Mutex<KernelState>> = OnceLock::new();
pub(crate) static ALL_THREADS: OnceLock<Mutex<Vec<Arc<KThread>>>> = OnceLock::new();
pub(crate) static NEXT_THREAD_ID: AtomicU64 = AtomicU64::new(0x50);

pub(crate) static TICK_CALLS: AtomicU64 = AtomicU64::new(0);
pub(crate) static YIELD_CALLS: AtomicU64 = AtomicU64::new(0);
pub(crate) static YIELD_NAPS: AtomicU64 = AtomicU64::new(0);
pub(crate) static SLEEP_CALLS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn host_objects() -> &'static RwLock<HashMap<u32, HostObject>> {
    HOST_OBJECTS.get_or_init(|| RwLock::new(HashMap::new()))
}

pub(crate) fn threads() -> &'static RwLock<HashMap<u32, Arc<KThread>>> {
    THREADS.get_or_init(|| RwLock::new(HashMap::new()))
}

pub(crate) fn kstate() -> &'static Mutex<KernelState> {
    KSTATE.get_or_init(|| Mutex::new(KernelState::new()))
}

pub(crate) fn all_threads() -> &'static Mutex<Vec<Arc<KThread>>> {
    ALL_THREADS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Allocates a fresh 32-bit Horizon handle without acquiring any mutex.
#[inline]
pub(crate) fn alloc_handle() -> u32 {
    NEXT_HANDLE.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn add_host_object(ptr: *mut c_void) -> u32 {
    add_host_object_with(ptr, host().host_object_release)
}

pub(crate) fn add_host_object_with(ptr: *mut c_void, release: HostObjectRelease) -> u32 {
    let h = alloc_handle();
    set_host_object_with(h, ptr, release);
    h
}

pub(crate) fn set_host_object(handle: u32, ptr: *mut c_void) {
    set_host_object_with(handle, ptr, host().host_object_release);
}

pub(crate) fn set_host_object_with(handle: u32, ptr: *mut c_void, release: HostObjectRelease) {
    host_objects().write_or_recover().insert(
        handle,
        HostObject {
            ptr: ptr as usize,
            release,
        },
    );
}

pub(crate) fn take_host_object(handle: u32) -> Option<HostObject> {
    host_objects().write_or_recover().remove(&handle)
}

/// Resolves a kernel handle to its opaque C++ `KObject` box under a shared read lock.
pub(crate) fn host_object(handle: u32) -> *mut c_void {
    host_objects()
        .read_or_recover()
        .get(&handle)
        .map_or(std::ptr::null_mut(), |o| o.ptr as *mut c_void)
}

std::thread_local! {
    pub(crate) static SELF_THREAD: std::cell::RefCell<Option<Arc<KThread>>> = const { std::cell::RefCell::new(None) };
    pub(crate) static DEFERRED_WAKES: std::cell::RefCell<Vec<Arc<KThread>>> = const { std::cell::RefCell::new(Vec::new()) };
    pub(crate) static SVC_ROLE: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

pub(crate) fn current_thread() -> Option<Arc<KThread>> {
    SELF_THREAD.with(|cell| cell.borrow().clone())
}

pub(crate) fn set_current_thread(t: Option<Arc<KThread>>) {
    SELF_THREAD.with(|cell| *cell.borrow_mut() = t);
}

// ---- Pure helpers (also unit-tested) -----------------------------------------------------------

/// Computes the sleep duration (in nanoseconds) for progress-aware `svcSleepThread(0)` yield
/// back-off (adapted from `fedebuonco/nxrt` `runtime/yield_backoff.{c,h}` `c41d913`, Unlicense;
/// see `NOTICE` and `PEERS.md`).
///
/// Guest worker threads often spin in `while (!ready) svcSleepThread(0);`. A thread whose
/// callee-saved registers (`x19..x28`) remain unchanged across consecutive yields is polling a
/// memory flag without doing new work; once it has spun for `start_ns` (default 2 ms), we sleep
/// for `run_ns / 8` clamped to `[10 us, cap_ns]` so host CPU cores aren't burned at 100%.
pub const fn yield_backoff_sleep_ns(run_ns: u64, start_ns: u64, cap_ns: u64) -> u64 {
    if run_ns < start_ns {
        return 0;
    }
    let mut s = run_ns / 8;
    if s < 10_000 {
        s = 10_000;
    }
    if s > cap_ns {
        s = cap_ns;
    }
    s
}

/// Returns `true` if any callee-saved register (`x19..x28`) changed since the previous yield,
/// indicating that the thread made forward progress rather than spinning on a single flag.
pub fn yield_backoff_progress(prev: &[u64; 10], now: &[u64; 10]) -> bool {
    prev != now
}

/// Parses `NX_YIELD_BACKOFF` (`"0"` / `""` to disable, or `"<start_us>,<cap_us>"`) into
/// `(enabled, start_ns, cap_ns)`.
pub fn parse_yield_backoff_env(val: Option<&str>) -> (bool, u64, u64) {
    let mut on = true;
    let mut start_ns = 2_000_000u64;
    let mut cap_ns = 250_000u64;
    if let Some(e) = val {
        let e = e.trim();
        if e.is_empty() || e == "0" {
            on = false;
            return (on, start_ns, cap_ns);
        }
        let mut parts = e.splitn(2, ',');
        if let Some(s_str) = parts.next() {
            if let Ok(s) = s_str.trim().parse::<u64>() {
                start_ns = s.saturating_mul(1000);
            }
        }
        if let Some(c_str) = parts.next() {
            if let Ok(mut cap) = c_str.trim().parse::<u64>() {
                if cap < 10 {
                    cap = 10;
                }
                cap_ns = cap.saturating_mul(1000);
            }
        }
    }
    (on, start_ns, cap_ns)
}

pub(crate) fn spin_naps_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if let Ok(v) = std::env::var("NX_SPIN_NAPS") {
            return v.starts_with('1');
        }
        HOST.get().is_some_and(|h| (h.is_hades)())
    })
}

pub(crate) fn yb_config() -> (bool, u64, u64) {
    static CFG: OnceLock<(bool, u64, u64)> = OnceLock::new();
    *CFG.get_or_init(|| parse_yield_backoff_env(std::env::var("NX_YIELD_BACKOFF").ok().as_deref()))
}

pub(crate) fn deferred_wakes_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| acnh_envflag::flag_or("NX_DEFER_WAKES", true))
}

pub(crate) fn trace_addr() -> u64 {
    static ADDR: OnceLock<u64> = OnceLock::new();
    *ADDR.get_or_init(|| {
        std::env::var("NX_TRACE_ADDR")
            .ok()
            .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
            .unwrap_or(0)
    })
}

/// Converts host monotonic nanoseconds into Nintendo Switch `CNTPCT_EL0` system ticks (19.2 MHz,
/// i.e. `ns * 192 / 10_000`).
pub const fn compute_system_tick(monotonic_ns: u64) -> u64 {
    monotonic_ns.wrapping_mul(192) / 10_000
}

/// Reconstructs a full 64-bit host virtual address from a 39-bit HIPC buffer descriptor address.
///
/// Horizon HIPC `X`/`A`/`B`/`W` descriptors store only bits `0..39` of a pointer because retail
/// Switch processes use a 39-bit (`512 GiB`) virtual address space. On macOS (`shift ==
/// 0xC0_0000_0000`) and iOS compact layout (`base != 0`), bits `39..64` are truncated when the
/// guest packs the descriptor and must be re-added when the kernel unpacks it.
pub fn desc_addr_with(v: u64, base: u64, shift: u64, compact_layout: bool) -> u64 {
    if v == 0 {
        return 0;
    }
    if compact_layout {
        base.wrapping_add(v.wrapping_sub(base) & 0x7F_FFFF_FFFF)
    } else if shift == 0 {
        v
    } else {
        shift.wrapping_add(v.wrapping_sub(shift) & 0x7F_FFFF_FFFF)
    }
}

pub(crate) fn desc_addr(v: u64) -> u64 {
    let b = region_bounds();
    let base = if b.compact_layout {
        (host().get_guest_base)()
    } else {
        0
    };
    desc_addr_with(v, base, b.guest_shift, b.compact_layout)
}

// ---- Guest atomic memory helpers ---------------------------------------------------------------

pub(crate) unsafe fn load32(addr: u64) -> u32 {
    // SAFETY: callers pass a guest address that is mapped for the life of the process; AtomicU32::from_ptr needs 4-byte alignment, which futex words and handle slots have, and unaligned reads and writes need none.
    unsafe { AtomicU32::from_ptr(addr as *mut u32).load(Ordering::SeqCst) }
}

pub(crate) unsafe fn store32(addr: u64, val: u32) {
    // SAFETY: callers pass a guest address that is mapped for the life of the process; AtomicU32::from_ptr needs 4-byte alignment, which futex words and handle slots have, and unaligned reads and writes need none.
    unsafe { AtomicU32::from_ptr(addr as *mut u32).store(val, Ordering::SeqCst) }
}

pub(crate) unsafe fn cas32(addr: u64, expected: u32, new_val: u32) -> bool {
    // SAFETY: callers pass a guest address that is mapped for the life of the process and 4-byte aligned, as futex words are.
    unsafe {
        AtomicU32::from_ptr(addr as *mut u32)
            .compare_exchange(expected, new_val, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }
}

pub(crate) unsafe fn ld_u8(addr: u64) -> u8 {
    // SAFETY: callers pass a guest address that is mapped for the life of the process; AtomicU32::from_ptr needs 4-byte alignment, which futex words and handle slots have, and unaligned reads and writes need none.
    unsafe { *(addr as *const u8) }
}

pub(crate) unsafe fn ld_u16(addr: u64) -> u16 {
    // SAFETY: callers pass a guest address that is mapped for the life of the process; AtomicU32::from_ptr needs 4-byte alignment, which futex words and handle slots have, and unaligned reads and writes need none.
    unsafe { std::ptr::read_unaligned(addr as *const u16) }
}

pub(crate) unsafe fn ld_u32(addr: u64) -> u32 {
    // SAFETY: callers pass a guest address that is mapped for the life of the process; AtomicU32::from_ptr needs 4-byte alignment, which futex words and handle slots have, and unaligned reads and writes need none.
    unsafe { std::ptr::read_unaligned(addr as *const u32) }
}

pub(crate) unsafe fn ld_u64(addr: u64) -> u64 {
    // SAFETY: callers pass a guest address that is mapped for the life of the process; AtomicU32::from_ptr needs 4-byte alignment, which futex words and handle slots have, and unaligned reads and writes need none.
    unsafe { std::ptr::read_unaligned(addr as *const u64) }
}

pub(crate) unsafe fn st_u32(addr: u64, v: u32) {
    // SAFETY: callers pass a guest address that is mapped for the life of the process; AtomicU32::from_ptr needs 4-byte alignment, which futex words and handle slots have, and unaligned reads and writes need none.
    unsafe { std::ptr::write_unaligned(addr as *mut u32, v) }
}

pub(crate) unsafe fn st_u64(addr: u64, v: u64) {
    // SAFETY: callers pass a guest address that is mapped for the life of the process; AtomicU32::from_ptr needs 4-byte alignment, which futex words and handle slots have, and unaligned reads and writes need none.
    unsafe { std::ptr::write_unaligned(addr as *mut u64, v) }
}

// ---- Deferred wakes & Wait primitives ----------------------------------------------------------

/// RAII scope guard that flushes queued `DEFERRED_WAKES` condvar notifications once
/// `KERNEL_LOCK` has been dropped by the enclosing SVC handler.
pub(crate) struct DeferredWakeScope;

impl DeferredWakeScope {
    pub(crate) fn flush() {
        let wakes: Vec<Arc<KThread>> =
            DEFERRED_WAKES.with(|cell| cell.borrow_mut().drain(..).collect());
        for t in wakes {
            t.cv.notify_one();
        }
    }
}

impl Drop for DeferredWakeScope {
    fn drop(&mut self) {
        Self::flush();
    }
}

pub(crate) fn wake_thread(t: &Arc<KThread>) {
    {
        let mut d = t.data.lock_or_recover();
        d.wake = true;
        d.wait_result = 0;
    }
    if deferred_wakes_on() {
        DEFERRED_WAKES.with(|cell| cell.borrow_mut().push(Arc::clone(t)));
    } else {
        t.cv.notify_one();
    }
}

pub(crate) fn remove_thread(vec: &mut Vec<Arc<KThread>>, target: &Arc<KThread>) {
    let id = target.ptr_id();
    vec.retain(|t| t.ptr_id() != id);
}

/// Blocks `t` until it is woken (`true`) or `timeout_ns` elapses (`false`; negative waits
/// indefinitely). The caller must hold `KERNEL_LOCK`, which is fully released while parked and
/// restored to its original recursion depth before returning.
///
/// # Post-Deadline Wakeup Invariant
///
/// A timeout counts *only* if nobody completed the wait while we were parked or waiting to
/// re-acquire `KERNEL_LOCK`. Because a waker holds `KERNEL_LOCK`, it can run after our condvar
/// deadline expires—setting `wake = true` and (for a condition variable) transferring ownership of
/// the guest mutex word to `t`'s handle tag. Reporting `RC_TIMEOUT` in that window would send the
/// guest back to lock a mutex it already owns, deadlocking it against itself (`fedebuonco/nxrt`
/// `2142862`). Re-reading `d.wake` *after* `KERNEL_LOCK.relock_all(depth)` closes that race.
pub(crate) fn block_thread(t: &Arc<KThread>, timeout_ns: i64) -> bool {
    DeferredWakeScope::flush();
    let depth = KERNEL_LOCK.unlock_all();
    let mut ok = if timeout_ns < 0 {
        let mut d = t.data.lock_or_recover();
        while !d.wake {
            d = t.cv.wait_or_recover(d);
        }
        true
    } else {
        let dur = Duration::from_nanos(timeout_ns as u64);
        let deadline = Instant::now() + dur;
        let mut d = t.data.lock_or_recover();
        while !d.wake {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let (guard, res) = t.cv.wait_timeout_or_recover(d, deadline - now);
            d = guard;
            if res.timed_out() && !d.wake {
                break;
            }
        }
        d.wake
    };
    KERNEL_LOCK.relock_all(depth);
    if !ok {
        ok = t.data.lock_or_recover().wake;
    }
    ok
}

/// Hands ownership of the guest user-space mutex at `addr` to the next queued waiter in
/// `ks.mutex_waiters`, preserving [`HANDLE_WAIT_MASK`] if further waiters remain, or zeroes the
/// mutex word if no waiters exist.
pub(crate) fn unlock_mutex_locked(ks: &mut KernelState, addr: u64) {
    let mut next_idx: Option<usize> = None;
    let mut more = 0usize;
    for (idx, t) in ks.mutex_waiters.iter().enumerate() {
        if t.data.lock_or_recover().wait_mutex == addr {
            if next_idx.is_none() {
                next_idx = Some(idx);
            } else {
                more += 1;
            }
        }
    }
    let Some(idx) = next_idx else {
        // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
        unsafe { store32(addr, 0) };
        return;
    };
    let next = ks.mutex_waiters.remove(idx);
    let tag = next.data.lock_or_recover().wait_tag;
    let val = tag | if more > 0 { HANDLE_WAIT_MASK } else { 0 };
    // SAFETY: guest addresses come from the recompiled code; the guest address space is one identity-mapped region that stays mapped for the life of the process, and the access is atomic or unaligned-safe.
    unsafe { store32(addr, val) };
    wake_thread(&next);
}
