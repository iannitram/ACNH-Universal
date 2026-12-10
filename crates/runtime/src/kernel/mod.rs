//! Horizon OS microkernel emulation: CPU context, `SVC` traps, synchronization primitives,
//! HIPC/CMIF/TIPC inter-process communication, and hang/stall diagnostics.
//!
//! Replaces upstream's `runtime/src/kernel.cpp`, `runtime/src/ipc.cpp`, and
//! `runtime/src/kernel_watch.cpp`.
//!
//! # Horizon Microkernel Primer
//!
//! On retail Nintendo Switch hardware, games run in unprivileged EL0 user space atop Nintendo's
//! **Horizon** microkernel (reimplemented in open source by Atmosphere's *mesosphere*). Even basic
//! facilities such as file I/O (`fsp-srv`), audio output (`audout:u`), controller polling (`hid`),
//! and display presentation (`vi:m` / `nvdrv`) live in separate user-space system processes.
//!
//! Consequently, recompiled guest code interacts with the kernel through two hot paths:
//!
//! 1. **Supervisor Calls (`SVC`, `svc.rs`)**: In AArch64 assembly, `svc #imm` traps into EL1 with
//!    arguments in `x0..x7` and writes a 32-bit Horizon `Result` code back into `x0` (except for
//!    fast register queries like `svcGetSystemTick` and `svcGetCurrentProcessorNumber`). Our AOT
//!    recompiler lowers `svc #imm` into a direct C-ABI call to [`acnh_kernel_svc`].
//! 2. **Horizon IPC (`HIPC` / `CMIF` / `TIPC`, `ipc.rs`)**: To invoke an OS service, a guest thread
//!    writes a serialized command block into the first `0x100` bytes of its Thread-Local Region
//!    (`TPIDRRO_EL0`) and executes `svcSendSyncRequest(session_handle)` (`SVC 0x21`).
//!
//! # Result Code Encoding
//!
//! Horizon `Result` values pack a 9-bit **module** (`bits 0..9`) and a 13-bit **description**
//! (`bits 9..22`): `(description << 9) | module`, with `0` ([`RC_OK`]) denoting success. Kernel
//! results always carry `module == 1`, so `ResultInvalidHandle` (description 114) encodes as
//! `(114 << 9) | 1 == 0xE401` ([`RC_INVALID_HANDLE`]).
//!
//! # Concurrency & Locking Architecture (Issue #852)
//!
//! Animal Crossing: New Horizons runs ~15 concurrent guest threads (main game loop, NVN render
//! submission, 48 kHz audio DSP, filesystem streaming, worker jobs, vsync). To keep those threads
//! from serializing on a single global mutex:
//!
//! - **Lock-Free Handle & Thread-ID Allocation**: Kernel handle numbers (`NEXT_HANDLE`, starting at
//!   `0x10000`) and thread IDs (`NEXT_THREAD_ID`, starting at `0x50`) allocate via atomic
//!   `fetch_add` with zero mutex acquisitions.
//! - **Immutable `KThread` Identity**: Frequently queried thread attributes (`handle`, `id`,
//!   `entry`, and `tls` address—read on *every* `svcSendSyncRequest`) sit directly on `KThread`
//!   outside `Mutex<ThreadData>`.
//! - **Read-Shared Handle Tables (`RwLock`)**: `THREADS`, `HOST_OBJECTS` (C++ `KEvent` /
//!   `KSharedMemory` / `KTransferMemory` boxes), and `SESSIONS` use poison-tolerant `RwLock`s so
//!   concurrent lookups share read access without blocking one another.
//! - **Per-Session-Tree Reentrant IPC Locks**: Instead of holding one process-wide IPC lock across
//!   every service call, each IPC session tree (a root session plus any `CloneCurrentObject` clones
//!   and CMIF domain sub-objects) owns its own `Arc<ReentrantMutex>` and reference-counted
//!   `ServiceBox` tokens. Audio (`audout:u`), input (`hid`), filesystem (`fsp-srv`), and graphics
//!   (`vi:m`) HIPC calls therefore execute in parallel across CPU cores.
//! - **Scheduler Wait-Queue Lock (`KERNEL_LOCK` + `KSTATE`)**: Reserved strictly for guest
//!   wait-queue transitions (`mutex_waiters`, `cv_waiters`, `addr_waiters`, `sync_waiters`) and
//!   `svcSetHeapSize`, and always released while a thread is parked on its condition variable.

use crate::ffi::host_log;
#[allow(unused_imports)]
use crate::sync::{CondvarExt, LockExt, RwLockExt};
use std::collections::{BTreeMap, HashMap, HashSet};
#[allow(unused_imports)]
use std::ffi::{c_char, c_void, CStr, CString};
#[allow(unused_imports)]
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
#[allow(unused_imports)]
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
#[allow(unused_imports)]
use std::time::{Duration, Instant};

// ---- Constants & result codes ------------------------------------------------------------------

/// Bit 30 (`0x4000_0000`) set inside a guest user-space mutex word whenever at least one other
/// thread is queued inside the kernel (`svcArbitrateLock`) waiting for that mutex.
///
/// When the owner releases the mutex in user space, seeing `HANDLE_WAIT_MASK` forces it to trap
/// into `svcArbitrateUnlock` instead of clearing the word purely with an atomic CAS.
pub const HANDLE_WAIT_MASK: u32 = 0x4000_0000;

/// Horizon pseudo-handle referring to the calling `KThread` (`nn::os::GetCurrentThreadHandle`).
pub const PSEUDO_CURRENT_THREAD: u32 = 0xFFFF_8000;
/// Horizon pseudo-handle referring to the calling `KProcess`.
pub const PSEUDO_CURRENT_PROCESS: u32 = 0xFFFF_8001;

/// Horizon `ResultSuccess` (`0`).
pub const RC_OK: u32 = 0;
/// `svc::ResultOutOfMemory` (module 1, description 104).
pub const RC_OUT_OF_MEMORY: u32 = 0xD001;
/// `svc::ResultInvalidHandle` (module 1, description 114).
pub const RC_INVALID_HANDLE: u32 = 0xE401;
/// `svc::ResultTimedOut` (module 1, description 117).
pub const RC_TIMEOUT: u32 = 0xEA01;
/// `svc::ResultCancelled` (module 1, description 118), returned when `svcCancelSynchronization`
/// interrupts an in-progress `svcWaitSynchronization`.
pub const RC_CANCELLED: u32 = 0xEC01;
// Horizon kernel results are module 1: `(description << 9) | 1`. Values and names follow
// switchbrew.org's Error codes page (module 1 table) and Atmosphere's
// libvapours/include/vapours/results/svc_results.hpp (#750). 0xDC01 is description 110,
// InvalidMemoryRegion, so it is not used for IPC size refusals.
/// `svc::ResultInvalidSize` (module 1, description 101).
pub const RC_INVALID_SIZE: u32 = 0xCA01;
/// `svc::ResultOutOfRange` (module 1, description 119).
pub const RC_OUT_OF_RANGE: u32 = 0xEE01;
/// `svc::ResultMessageTooLarge` (module 1, description 260), returned when an IPC request or reply
/// exceeds the receiver's HIPC message buffer capacity (mesosphere `kern_k_server_session.cpp`,
/// `R_UNLESS(dst_buffer_size >= src_end_offset * sizeof(u32), svc::ResultMessageTooLarge())`, #750).
pub const RC_MESSAGE_TOO_LARGE: u32 = 0x20801;
/// `svc::ResultInvalidEnumValue` (module 1, description 120).
pub const RC_INVALID_ENUM: u32 = 0xF001;
/// `svc::ResultNotFound` / missing CMIF domain object ID (module 1, description 123).
pub const RC_IPC_DOMAIN_NOT_FOUND: u32 = 0xF601;
/// `svc::ResultInvalidState` (module 1, description 125).
pub const RC_INVALID_STATE: u32 = 0xFA01;

/// Horizon `MemoryState_Free` (`0x00`): unmapped virtual memory.
pub const MEM_FREE: u32 = 0x00;
/// Horizon `MemoryState_Shared` (`0x06`): `KSharedMemory` (such as `hid` or font shared pages).
pub const MEM_SHARED: u32 = 0x06;
/// Horizon `MemoryState_Normal` / Heap (`0x05`): dynamic heap committed via `svcSetHeapSize`.
pub const MEM_HEAP: u32 = 0x05;
/// Horizon `MemoryState_Stack` (`0x0B`): mapped thread stack alias region.
pub const MEM_STACK: u32 = 0x0B;
/// Horizon `MemoryState_Alias` (`0x0E`): `svcMapMemory` alias window.
pub const MEM_ALIAS: u32 = 0x0E;
/// Horizon `MemoryState_Inaccessible` (`0x10`): reserved guard region outside active mappings.
pub const MEM_INACCESSIBLE: u32 = 0x10;

/// Little-endian `"SFCI"` (`0x4943_4653`): CMIF input payload magic header.
pub const SFCI: u32 = 0x4943_4653;
/// Little-endian `"SFCO"` (`0x4F43_4653`): CMIF output payload magic header.
pub const SFCO: u32 = 0x4F43_4653;

// ---- C-ABI structs -----------------------------------------------------------------------------

/// 128-bit ARMv8 NEON / FP vector register (`V0..V31`), 16-byte aligned so host SIMD loads/stores
/// emitted by recompiled C code can access `cpu->v[i]` without alignment faults.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default)]
pub struct AcnhV128 {
    pub u64: [u64; 2],
}

/// Complete architectural state of one virtualized AArch64 EL0 guest thread (832 bytes, 16-byte
/// aligned).
///
/// Every AOT-recompiled guest function (`void fn_XXXXXXXX(CPU* c)`) takes a pointer to its
/// thread's `AcnhCpu`. Layout offsets are frozen by compile-time assertions below because both
/// C++ HLE wrappers and generated C translation units index fields directly:
/// - `x[0..30]`: general-purpose 64-bit registers (`x29` = frame pointer `FP`, `x30` = link
///   register `LR`), while `x[31]` holds the guest stack pointer (`SP`).
/// - `v[0..31]`: 128-bit NEON / floating-point SIMD registers.
/// - `nf`, `zf`, `cf`, `vf`: unpacked `NZCV` condition flags (one byte each for branchless C flag
///   updates).
/// - `fpcr`, `fpsr`: IEEE-754 rounding/FZ control and sticky status registers.
/// - `tpidr` (`TPIDR_EL0`) & `tpidrro` (`TPIDRRO_EL0`): guest TLS base and Horizon's read-only
///   `0x200`-byte Thread-Local Region (whose first `0x100` bytes carry HIPC messages, and whose
///   slot at `+0x1F8` points to `nn::os::detail::InternalThread` / C++ TLS block).
/// - `excl_addr`, `excl_val`, `excl_val_hi`: per-thread local monitor state backing `LDXR`/`STXR`
///   and 128-bit `LDAXP`/`STLXP` atomic loops.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug)]
pub struct AcnhCpu {
    pub x: [u64; 32],
    pub v: [AcnhV128; 32],
    pub nf: u8,
    pub zf: u8,
    pub cf: u8,
    pub vf: u8,
    pub fpcr: u64,
    pub fpsr: u64,
    pub tpidr: u64,
    pub tpidrro: u64,
    pub excl_addr: u64,
    pub excl_val: u64,
    pub excl_val_hi: u64,
}

impl Default for AcnhCpu {
    fn default() -> Self {
        Self {
            x: [0; 32],
            v: [AcnhV128::default(); 32],
            nf: 0,
            zf: 0,
            cf: 0,
            vf: 0,
            fpcr: 0,
            fpsr: 0,
            tpidr: 0,
            tpidrro: 0,
            excl_addr: !0u64,
            excl_val: 0,
            excl_val_hi: 0,
        }
    }
}

const _: () = {
    assert!(std::mem::align_of::<AcnhCpu>() == 16);
    assert!(std::mem::size_of::<AcnhCpu>() == 832);
    assert!(std::mem::offset_of!(AcnhCpu, x) == 0);
    assert!(std::mem::offset_of!(AcnhCpu, v) == 256);
    assert!(std::mem::offset_of!(AcnhCpu, nf) == 768);
    assert!(std::mem::offset_of!(AcnhCpu, zf) == 769);
    assert!(std::mem::offset_of!(AcnhCpu, cf) == 770);
    assert!(std::mem::offset_of!(AcnhCpu, vf) == 771);
    assert!(std::mem::offset_of!(AcnhCpu, fpcr) == 776);
    assert!(std::mem::offset_of!(AcnhCpu, fpsr) == 784);
    assert!(std::mem::offset_of!(AcnhCpu, tpidr) == 792);
    assert!(std::mem::offset_of!(AcnhCpu, tpidrro) == 800);
    assert!(std::mem::offset_of!(AcnhCpu, excl_addr) == 808);
    assert!(std::mem::offset_of!(AcnhCpu, excl_val) == 816);
    assert!(std::mem::offset_of!(AcnhCpu, excl_val_hi) == 824);
    assert!(std::mem::align_of::<AcnhV128>() == 16);
    assert!(std::mem::size_of::<AcnhV128>() == 16);
};

/// Virtual address-space sub-region boundaries reported by the host memory manager to the kernel
/// for `svcSetHeapSize`, `svcMapMemory`, `svcGetInfo`, and 39-bit HIPC pointer reconstruction.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AcnhRegionBounds {
    pub module_base: u64,
    pub heap_base: u64,
    pub heap_max: u64,
    pub alias_base: u64,
    pub alias_size: u64,
    pub stack_base: u64,
    pub stack_size: u64,
    pub guest_shift: u64,
    pub compact_layout: bool,
}

/// Decoded guest memory buffer `(addr, size)` extracted from a HIPC `X` (Pointer), `A` (Send),
/// `B` (Receive), or `C` (ReceiveList) descriptor.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AcnhIpcBuffer {
    pub addr: u64,
    pub size: u64,
}

/// FFI envelope passed from Rust's HIPC/CMIF/TIPC parser (`ipc.rs`) into C++
/// `host_service_dispatch` (`runtime/src/kernel_wrapper.cpp`).
#[repr(C)]
pub struct AcnhIpcDispatch {
    pub cpu: *mut AcnhCpu,
    pub service: u64,
    pub cmd: u32,
    pub msg_type: u32,
    pub pid: u64,
    pub in_ptr: *const u8,
    pub in_size: usize,
    pub in_copy: *const u32,
    pub in_copy_len: usize,
    pub in_move: *const u32,
    pub in_move_len: usize,
    pub a_bufs: *const AcnhIpcBuffer,
    pub a_len: usize,
    pub b_bufs: *const AcnhIpcBuffer,
    pub b_len: usize,
    pub x_bufs: *const AcnhIpcBuffer,
    pub x_len: usize,
    pub c_bufs: *const AcnhIpcBuffer,
    pub c_len: usize,
    pub in_services: *const u64,
    pub in_services_len: usize,
    pub out_buf: *mut u8,
    pub out_cap: usize,
    pub out_len: *mut usize,
    pub out_copy: *mut u32,
    pub out_copy_cap: usize,
    pub out_copy_len: *mut usize,
    pub out_move: *mut u32,
    pub out_move_cap: usize,
    pub out_move_len: *mut usize,
    pub out_services: *mut u64,
    pub out_services_cap: usize,
    pub out_services_len: *mut usize,
}

/// Host callback vtable installed once at boot by `runtime/src/kernel_wrapper.cpp` via
/// [`acnh_kernel_set_host`].
#[repr(C)]
pub struct AcnhKernelHost {
    pub monotonic_ns: extern "C" fn() -> u64,
    pub sleep_ns: extern "C" fn(ns: i64),
    pub yield_thread: extern "C" fn(),
    pub current_thread_id: extern "C" fn() -> i64,
    pub set_thread_name: extern "C" fn(name: *const c_char),
    pub start_thread: extern "C-unwind" fn(
        entry: extern "C-unwind" fn(*mut c_void),
        arg: *mut c_void,
        stack_size: usize,
    ),
    /// Ends the calling thread. On glibc `pthread_exit` unwinds the stack through the Rust frames above it.
    pub exit_thread: extern "C-unwind" fn(),
    pub exit_process: extern "C" fn(code: i32),
    pub window_minimized: extern "C" fn() -> bool,
    pub data_root: extern "C" fn(buf: *mut c_char, cap: usize) -> usize,
    pub profile_samples: extern "C" fn(
        tids: *const i64,
        lrs: *const *const u64,
        count: usize,
        seconds: i32,
        out_path: *const c_char,
    ) -> bool,
    pub log: extern "C" fn(msg: *const c_char),
    pub fatal: extern "C" fn(msg: *const c_char),
    pub describe: extern "C" fn(addr: u64, buf: *mut c_char, cap: usize) -> usize,
    pub kernel_alloc: extern "C" fn(size: u64, align: u64) -> u64,
    pub commit: extern "C" fn(addr: u64, size: u64) -> bool,
    pub decommit: extern "C" fn(addr: u64, size: u64),
    pub vm_set: extern "C" fn(addr: u64, size: u64, state: u32, perm: u32),
    pub vm_query: extern "C" fn(
        addr: u64,
        out_addr: *mut u64,
        out_size: *mut u64,
        out_state: *mut u32,
        out_perm: *mut u32,
    ),
    pub call_guest: extern "C-unwind" fn(cpu: *mut AcnhCpu, target: u64),
    pub cpu_profile_register: extern "C" fn(name: *const c_char),
    pub init_tls_block: extern "C" fn(block: u64),
    pub get_info: extern "C" fn(info_type: u32, handle: u32, sub: u64, out_rc: *mut u32) -> u64,
    pub set_thread_core_mask:
        extern "C" fn(handle: u32, ideal: i32, mask: u64, out_core: *mut i32) -> u32,
    pub map_transfer_memory: extern "C" fn(handle: u32, addr: u64, size: u64) -> u32,
    pub unmap_transfer_memory: extern "C" fn(handle: u32, addr: u64, size: u64) -> u32,
    pub is_hades: extern "C" fn() -> bool,
    pub get_trace: extern "C" fn() -> bool,
    pub get_frame: extern "C" fn() -> u64,
    pub get_guest_base: extern "C" fn() -> u64,
    pub get_region_bounds: extern "C" fn(out: *mut AcnhRegionBounds),
    pub obj_signaled: extern "C" fn(handle: u32) -> i32,
    pub obj_consume: extern "C" fn(handle: u32),
    pub event_signal: extern "C" fn(handle: u32) -> u32,
    pub event_clear: extern "C" fn(handle: u32, reset_signal: bool) -> u32,
    pub on_thread_created:
        extern "C" fn(handle: u32, id: u64, entry: u64, tls: u64, prio: i32, core: i32),
    pub on_thread_exited: extern "C" fn(handle: u32),
    pub on_event_created: extern "C" fn(w_handle: u32, r_handle: u32),
    pub on_transfer_memory_created: extern "C" fn(handle: u32, addr: u64, size: u64),
    pub host_object_release: unsafe extern "C" fn(ptr: *mut c_void),
    pub service_make: extern "C" fn(name: *const c_char) -> u64,
    pub service_name: extern "C" fn(service: u64, buf: *mut c_char, cap: usize) -> usize,
    pub service_dispatch: extern "C" fn(dispatch: *mut AcnhIpcDispatch) -> u32,
    pub service_drop: extern "C" fn(service: u64),
    pub shared_mem_create: extern "C" fn(name: *const c_char, size: u64, host_addr: u64) -> u32,
    pub shared_mem_map: extern "C" fn(handle: u32, addr: u64, size: u64) -> u32,
}

// SAFETY: AcnhKernelHost only contains plain C function pointers.
unsafe impl Send for AcnhKernelHost {}
// SAFETY: the host table holds only plain function pointers installed once and never mutated afterwards, so sharing it across threads is sound.
unsafe impl Sync for AcnhKernelHost {}

pub(crate) static HOST: OnceLock<AcnhKernelHost> = OnceLock::new();

pub(crate) fn host() -> &'static AcnhKernelHost {
    HOST.get()
        .expect("acnh_kernel_set_host must be called first")
}

pub(crate) fn host_fatal(msg: &str) -> ! {
    if let Some(h) = HOST.get() {
        if let Ok(c) = CString::new(msg) {
            (h.fatal)(c.as_ptr());
        }
    }
    std::process::abort();
}

pub(crate) fn host_describe(addr: u64) -> String {
    let Some(h) = HOST.get() else {
        return format!("{addr:#x}");
    };
    let mut buf = [0u8; 256];
    let len = (h.describe)(addr, buf.as_mut_ptr().cast::<c_char>(), buf.len());
    let n = len.min(buf.len().saturating_sub(1));
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

pub(crate) fn host_data_root() -> String {
    let Some(h) = HOST.get() else {
        return String::new();
    };
    let mut buf = [0u8; 512];
    let len = (h.data_root)(buf.as_mut_ptr().cast::<c_char>(), buf.len());
    let n = len.min(buf.len().saturating_sub(1));
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

pub(crate) fn region_bounds() -> AcnhRegionBounds {
    let mut b = AcnhRegionBounds::default();
    if let Some(h) = HOST.get() {
        (h.get_region_bounds)(&mut b);
    }
    b
}

// ---- Reentrant lock ----------------------------------------------------------------------------

pub(crate) struct ReentrantState {
    pub(crate) owner: Option<std::thread::ThreadId>,
    pub(crate) depth: usize,
}

/// Poison-tolerant reentrant mutex supporting recursive acquisition by the owning OS thread as well
/// as temporary full release (`unlock_all` / `relock_all`) while a guest thread parks on a condvar.
///
/// Used both for `KERNEL_LOCK` (where host event callbacks can re-enter `acnh_kernel_notify_all`)
/// and per-session-tree IPC locks (where a C++ service handler may invoke nested guest or kernel
/// operations on the same session).
pub(crate) struct ReentrantMutex {
    pub(crate) state: Mutex<ReentrantState>,
    pub(crate) cv: Condvar,
}

impl ReentrantMutex {
    pub(crate) const fn new() -> Self {
        Self {
            state: Mutex::new(ReentrantState {
                owner: None,
                depth: 0,
            }),
            cv: Condvar::new(),
        }
    }

    pub(crate) fn lock(&self) -> ReentrantGuard<'_> {
        let me = std::thread::current().id();
        let mut st = self.state.lock_or_recover();
        while let Some(owner) = st.owner {
            if owner == me {
                st.depth += 1;
                return ReentrantGuard { mutex: self };
            }
            st = self.cv.wait_or_recover(st);
        }
        st.owner = Some(me);
        st.depth = 1;
        ReentrantGuard { mutex: self }
    }

    pub(crate) fn try_lock(&self) -> Option<ReentrantGuard<'_>> {
        let me = std::thread::current().id();
        let mut st = self.state.lock_or_recover();
        match st.owner {
            None => {
                st.owner = Some(me);
                st.depth = 1;
                Some(ReentrantGuard { mutex: self })
            }
            Some(owner) if owner == me => {
                st.depth += 1;
                Some(ReentrantGuard { mutex: self })
            }
            Some(_) => None,
        }
    }

    pub(crate) fn unlock_one(&self) {
        let mut st = self.state.lock_or_recover();
        st.depth -= 1;
        if st.depth == 0 {
            st.owner = None;
            self.cv.notify_one();
        }
    }

    pub(crate) fn unlock_all(&self) -> usize {
        let mut st = self.state.lock_or_recover();
        let saved = st.depth;
        st.depth = 0;
        st.owner = None;
        self.cv.notify_one();
        saved
    }

    pub(crate) fn relock_all(&self, depth: usize) {
        let me = std::thread::current().id();
        let mut st = self.state.lock_or_recover();
        while st.owner.is_some() {
            st = self.cv.wait_or_recover(st);
        }
        st.owner = Some(me);
        st.depth = depth;
    }
}

pub(crate) struct ReentrantGuard<'a> {
    pub(crate) mutex: &'a ReentrantMutex,
}

impl Drop for ReentrantGuard<'_> {
    fn drop(&mut self) {
        self.mutex.unlock_one();
    }
}

/// Scheduler wait-queue lock protecting atomic transitions across guest user-space futex words and
/// `KSTATE` waiter lists (`mutex_waiters`, `cv_waiters`, `addr_waiters`, `sync_waiters`).
pub(crate) static KERNEL_LOCK: ReentrantMutex = ReentrantMutex::new();

mod state;
#[allow(unused_imports)]
pub use state::*;
mod svc;
#[allow(unused_imports)]
pub use svc::*;
mod ipc;
#[allow(unused_imports)]
pub use ipc::*;
pub(crate) mod ipc_trace;
#[allow(unused_imports)]
pub use ipc_trace::*;
mod diag;
#[allow(unused_imports)]
pub use diag::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn exit_thread_and_svc_are_c_unwind_so_a_forced_unwind_can_pass() {
        // glibc's pthread_exit (the guest's ExitThread) unwinds the stack through the SVC frame. These
        // coercions only compile while the types are `C-unwind`.
        let _: fn(&AcnhKernelHost) -> extern "C-unwind" fn() = |h| h.exit_thread;
        let _: unsafe extern "C-unwind" fn(*mut AcnhCpu, u32, u64) = acnh_kernel_svc;

        // And an unwind from such a function passes a trampoline shaped like the SVC entry.
        extern "C-unwind" fn exit_here() {
            panic!("from exit_thread");
        }
        extern "C-unwind" fn svc_shaped(exit: extern "C-unwind" fn()) {
            exit();
        }
        let result = std::panic::catch_unwind(|| svc_shaped(exit_here));
        assert!(result.is_err());
    }

    #[test]
    fn host_handle_table_add_lookup_close() {
        unsafe extern "C" fn count_release(ptr: *mut c_void) {
            // SAFETY: the test passes a live AtomicUsize as the opaque host object.
            let counter = unsafe { &*(ptr as *const AtomicUsize) };
            counter.fetch_add(1, Ordering::SeqCst);
        }

        let counter = Box::new(AtomicUsize::new(0));
        let ptr = Box::into_raw(counter) as *mut c_void;
        let handle = add_host_object_with(ptr, count_release);
        assert_eq!(host_object(handle), ptr);

        close_handle(handle);
        assert_eq!(release_calls(ptr), 1);
        assert!(host_object(handle).is_null());

        close_handle(handle);
        assert_eq!(release_calls(ptr), 1);

        // SAFETY: a box allocated by Box::into_raw above is reclaimed once, here.
        drop(unsafe { Box::from_raw(ptr as *mut AtomicUsize) });
    }

    fn release_calls(ptr: *mut c_void) -> usize {
        // SAFETY: count_release never frees the counter, so the pointer is still valid here.
        unsafe { (*(ptr as *const AtomicUsize)).load(Ordering::SeqCst) }
    }

    #[test]
    fn independent_ipc_session_trees_have_distinct_locks_while_clones_share_theirs() {
        let h1 = new_session_handle(0);
        let h2 = new_session_handle(0);
        let lock1 = sessions()
            .read_or_recover()
            .get(&h1)
            .map(|s| Arc::clone(&s.lock))
            .unwrap();
        let lock2 = sessions()
            .read_or_recover()
            .get(&h2)
            .map(|s| Arc::clone(&s.lock))
            .unwrap();

        // While thread A holds session h1's lock, another thread can immediately acquire session h2's lock.
        let _g1 = lock1.lock();
        let acquired_h2 = std::thread::spawn(move || lock2.try_lock().is_some())
            .join()
            .unwrap();
        assert!(
            acquired_h2,
            "independent IPC sessions must not block each other"
        );
        drop(_g1);

        // Simulate ConvertCurrentObjectToDomain + CloneCurrentObject via CMIF control messages
        // (msg_type = 5, SFCI at 16-byte aligned offset 0x10) without installing a global C++ host.
        #[repr(C, align(16))]
        struct AlignedMsg([u32; 0x40]);
        let mut cpu = AcnhCpu::default();
        let mut aligned = AlignedMsg([0u32; 0x40]);
        let msg = &mut aligned.0;
        let buf = msg.as_mut_ptr() as u64;
        // ConvertCurrentObjectToDomain (control cmd 0)
        msg[0] = 5;
        msg[1] = 8;
        msg[4] = SFCI;
        msg[6] = 0;
        assert_eq!(ipc_request_inner(&mut cpu, h1, buf, 0x100), RC_OK);

        // CloneCurrentObject (control cmd 2) -> returns a new move handle sharing h1's lock & domain
        msg.fill(0);
        msg[0] = 5;
        msg[1] = 8;
        msg[4] = SFCI;
        msg[6] = 2;
        assert_eq!(ipc_request_inner(&mut cpu, h1, buf, 0x100), RC_OK);
        let clone_h = msg[3];
        assert_ne!(clone_h, 0);

        let (root_arc, clone_arc, shared_lock) = {
            let map = sessions().read_or_recover();
            let s1 = map.get(&h1).unwrap();
            let sc = map.get(&clone_h).unwrap();
            assert!(Arc::ptr_eq(&s1.lock, &sc.lock));
            assert!(Arc::ptr_eq(&s1.dom, &sc.dom));
            assert!(sc.domain.load(Ordering::Acquire));
            (
                Arc::clone(&s1.service),
                Arc::clone(&sc.service),
                Arc::clone(&sc.lock),
            )
        };
        assert!(Arc::ptr_eq(&root_arc, &clone_arc));
        let _ = shared_lock;

        // Closing the original handle leaves the cloned session and its root ServiceBox alive.
        ipc_close_session(h1);
        assert!(sessions().read_or_recover().contains_key(&clone_h));
        assert!(Arc::strong_count(&clone_arc) >= 2);

        ipc_close_session(clone_h);
        ipc_close_session(h2);
    }

    #[test]
    fn result_codes_match_horizon_numbering() {
        // Module 1 (kernel), `(description << 9) | 1`, per switchbrew's Error codes page (#750).
        let kernel = |desc: u32| (desc << 9) | 1;
        assert_eq!(RC_INVALID_SIZE, kernel(101));
        assert_eq!(RC_OUT_OF_RANGE, kernel(119));
        assert_eq!(RC_MESSAGE_TOO_LARGE, kernel(260));
        assert_eq!(RC_MESSAGE_TOO_LARGE, 0x20801);
    }

    #[test]
    fn ipc_reply_end_math() {
        // The largest TIPC and CMIF replies that fit with no handles.
        assert_eq!(tipc_reply_end(0, 0xF4), 0x100);
        assert!(tipc_reply_end(0, 0xF5) > 0x100);
        assert_eq!(cmif_reply_end(0x1000, 0, false, 0xE0, 0), 0x100);
        assert!(cmif_reply_end(0x1000, 0, false, 0xE1, 0) > 0x100);
        // A domain header takes another 16 bytes.
        assert_eq!(cmif_reply_end(0x1000, 0, true, 0xD0, 0), 0x100);
        assert!(cmif_reply_end(0x1000, 0, true, 0xD1, 0) > 0x100);
        // Handles lower the threshold.
        assert!(tipc_reply_end(2, 0xF4) > 0x100);
        // Worst case (16 copy + 16 move handles, domain, 0x100 payload, 16 ids).
        assert_eq!(cmif_reply_end(0x1000, 1 + 32, true, 0x100, 16), 0x1F0);
        // The user-buffer size is honoured but never raised above the HIPC area.
        assert_eq!(ipc_msg_capacity(0x40), 0x40);
        assert_eq!(ipc_msg_capacity(0x1000), 0x100);
        assert_eq!(ipc_msg_capacity(0), 0);
    }

    #[test]
    fn yield_backoff_matches_nxrt_table() {
        assert_eq!(yield_backoff_sleep_ns(999, 1000, 250_000), 0);
        assert_eq!(yield_backoff_sleep_ns(1000, 1000, 250_000), 10_000);
        assert_eq!(yield_backoff_sleep_ns(800_000, 1000, 250_000), 100_000);
        assert_eq!(yield_backoff_sleep_ns(100_000_000, 1000, 250_000), 250_000);

        let a = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let b = [1, 2, 3, 4, 5, 6, 7, 8, 9, 11];
        assert!(!yield_backoff_progress(&a, &a));
        assert!(yield_backoff_progress(&a, &b));
    }

    #[test]
    fn yield_backoff_env_parsing() {
        assert_eq!(parse_yield_backoff_env(None), (true, 2_000_000, 250_000));
        assert_eq!(
            parse_yield_backoff_env(Some("0")),
            (false, 2_000_000, 250_000)
        );
        assert_eq!(
            parse_yield_backoff_env(Some("")),
            (false, 2_000_000, 250_000)
        );
        assert_eq!(
            parse_yield_backoff_env(Some("500,5")),
            (true, 500_000, 10_000)
        );
        assert_eq!(
            parse_yield_backoff_env(Some("3000,120")),
            (true, 3_000_000, 120_000)
        );
    }

    #[test]
    fn system_tick_is_19_2_mhz() {
        assert_eq!(compute_system_tick(0), 0);
        assert_eq!(compute_system_tick(1_000_000_000), 19_200_000);
    }

    #[test]
    fn desc_addr_handles_shift_and_compact() {
        assert_eq!(desc_addr_with(0, 0, 0, false), 0);
        assert_eq!(desc_addr_with(0x40_1234_5678, 0, 0, false), 0x40_1234_5678);
        // macOS shift: 0xC0_0000_0000 + 0x10_1234_5678 -> low 39 bits only -> restored
        let shift = 0xC0_0000_0000u64;
        let full = shift + 0x10_1234_5678u64;
        let truncated = full & 0x7F_FFFF_FFFF;
        assert_eq!(desc_addr_with(truncated, 0, shift, false), full);
        // iOS compact layout
        let base = 0x1_4000_0000u64;
        let compact_full = base + 0x1234_5678u64;
        let compact_trunc = compact_full & 0x7F_FFFF_FFFF;
        assert_eq!(desc_addr_with(compact_trunc, base, 0, true), compact_full);
    }

    #[test]
    fn signal_to_address_count_math() {
        assert_eq!(compute_signal_to_address_update(2, 10, 0, 0), Ok(11));
        assert_eq!(compute_signal_to_address_update(2, 10, 0, 3), Ok(8));
        assert_eq!(compute_signal_to_address_update(2, 10, 2, 2), Ok(9));
        assert_eq!(compute_signal_to_address_update(2, 10, 2, 3), Ok(10));
        assert_eq!(compute_signal_to_address_update(2, 10, 2, 0), Ok(11));
        assert_eq!(
            compute_signal_to_address_update(9, 10, 1, 0),
            Err(RC_INVALID_ENUM)
        );
    }

    #[test]
    fn parse_hipc_header_extracts_special_and_descriptors() {
        // type = 4, nx = 1, na = 1, nb = 0, nw = 0; ndata = 8, cflags = 0, special = 1
        let w0 = 4u32 | (1 << 16) | (1 << 20);
        let w1 = 8u32 | (1 << 31);
        // special: pid=1, ncopy=1, nmove=1
        let sh = 1u32 | (1 << 1) | (1 << 5);
        // x0: size = 0x20, addr = 0x12_3456_789A
        let x_d0 = (0x20u32 << 16) | (0x2 << 12) | (0x1 << 6);
        let x_d1 = 0x3456_789Au32;
        // a0: size = 0x100, addr = 0x05_1122_3344
        let a_sz = 0x100u32;
        let a_ad = 0x1122_3344u32;
        let a_d2 = 0x5u32 << 28;
        let words = [
            w0,
            w1,
            sh,
            0xAAAA_BBBB,
            0x0000_0001,
            0x44,
            0x55,
            x_d0,
            x_d1,
            a_sz,
            a_ad,
            a_d2,
        ];
        let parsed = parse_hipc_words(&words, |a| a);
        assert_eq!(parsed.msg_type, 4);
        assert_eq!(parsed.ndata, 8);
        assert_eq!(parsed.pid, 0x0000_0001_AAAA_BBBB);
        assert_eq!(parsed.in_copy, vec![0x44]);
        assert_eq!(parsed.in_move, vec![0x55]);
        assert_eq!(parsed.x.len(), 1);
        assert_eq!(parsed.x[0].addr, 0x12_3456_789A);
        assert_eq!(parsed.x[0].size, 0x20);
        assert_eq!(parsed.a.len(), 1);
        assert_eq!(parsed.a[0].addr, 0x05_1122_3344);
        assert_eq!(parsed.a[0].size, 0x100);
        assert_eq!(parsed.data_start, 12);
    }

    /// A wake that lands after the deadline but before the kernel lock is back must not read as a timeout
    /// (nxrt 2142862): the waker has already handed this thread the guest mutex.
    #[test]
    fn timed_wait_woken_after_the_deadline_is_a_wake() {
        let t = KThread::new(0x1234, 1, 0, 0, 0, 0, 0, 0, 0);
        t.data.lock().unwrap().wake = false;
        let guard = KERNEL_LOCK.lock();
        let waker = {
            let t = Arc::clone(&t);
            std::thread::spawn(move || {
                // Takes the lock once the waiter has let it go inside block_thread, keeps it past the
                // waiter's 20 ms deadline, then completes the wait.
                let held = loop {
                    if let Some(g) = KERNEL_LOCK.try_lock() {
                        break g;
                    }
                    std::thread::yield_now();
                };
                std::thread::sleep(Duration::from_millis(100));
                wake_thread(&t);
                drop(held);
            })
        };
        let woken = block_thread(&t, 20_000_000);
        waker.join().unwrap();
        drop(guard);
        assert!(
            woken,
            "a wake that ran before the lock came back was reported as a timeout"
        );
    }

    #[test]
    fn timed_wait_with_no_waker_still_times_out() {
        let t = KThread::new(0x1235, 2, 0, 0, 0, 0, 0, 0, 0);
        let _guard = KERNEL_LOCK.lock();
        assert!(!block_thread(&t, 10_000_000));
    }

    #[test]
    fn guest_thread_context_is_16_byte_aligned() {
        let t = KThread::new(0x1236, 3, 0, 0, 0, 0, 0, 0, 0);
        let addr = {
            let d = t.data.lock().unwrap();
            &d.ctx as *const AcnhCpu as usize
        };
        assert_eq!(
            addr % 16,
            0,
            "guest thread context at {addr:#x} is not 16-byte aligned"
        );
    }

    #[test]
    fn fallback_cpu_is_16_byte_aligned() {
        // The address alone can land aligned by chance, so check the type too: it fails without the fix.
        assert_eq!(std::mem::align_of::<AcnhCpu>(), 16);
        let ptr = acnh_kernel_current_cpu();
        assert_eq!(
            ptr as usize % 16,
            0,
            "fallback CPU at {ptr:p} is not 16-byte aligned"
        );
    }

    #[test]
    fn sync_wait_does_not_lose_notify_before_park() {
        let t = KThread::new(0x1237, 4, 0, 0, 0, 0, 0, 0, 0);
        let seq = t.data.lock().unwrap().sync_seq;
        {
            let _kl = KERNEL_LOCK.lock();
            kstate().lock().unwrap().sync_waiters.push(Arc::clone(&t));
            // Notify happens in the window after releasing KERNEL_LOCK and before cv.wait.
            notify_all_locked();
            remove_thread(&mut kstate().lock().unwrap().sync_waiters, &t);
        }
        let timed_out = wait_sync_park(&t, seq, None);
        assert!(
            !timed_out,
            "a notify before cv.wait must wake wait_sync_park immediately"
        );
    }

    #[test]
    fn sync_wait_wakes_on_cancel_and_times_out_when_idle() {
        let t = KThread::new(0x1238, 5, 0, 0, 0, 0, 0, 0, 0);
        let seq = t.data.lock().unwrap().sync_seq;
        // Timed wait with no notify or cancel must time out.
        assert!(wait_sync_park(
            &t,
            seq,
            Some(Instant::now() + Duration::from_millis(10))
        ));

        // Concurrent cancel + notify wakes an indefinite park promptly.
        let t2 = Arc::clone(&t);
        let waiter = std::thread::spawn(move || wait_sync_park(&t2, seq, None));
        std::thread::sleep(Duration::from_millis(5));
        {
            let _kl = KERNEL_LOCK.lock();
            kstate().lock().unwrap().sync_waiters.push(Arc::clone(&t));
            t.data.lock().unwrap().cancel = true;
            notify_all_locked();
            remove_thread(&mut kstate().lock().unwrap().sync_waiters, &t);
        }
        assert!(!waiter.join().unwrap());
    }
}
