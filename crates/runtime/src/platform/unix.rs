//! The plain OS calls of the Linux, macOS and iOS hosts, moved from the former C++ host wrappers
//! (the shared leftovers now live in `platform_unix_host.cpp`): fixed-address memory,
//! whole-host-page commit/decommit, pthreads, time, positional reads, the data root, and the
//! per-thread CPU watch.
//!
//! Android has its own host (`platform_android_wrapper.cpp`) and is not built here. The iPad keeps
//! `game_root` in C++ (it uses `choose_game_root`); everything else here is the same POSIX/Mach
//! code the Mac runs and is correct on the iPad too.

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
use std::ffi::CStr;
use std::ffi::{c_char, c_void};
#[cfg(any(target_os = "macos", target_os = "ios"))]
use std::sync::OnceLock;

use libc::{c_int, c_long, size_t};

#[cfg(any(target_os = "macos", target_os = "ios"))]
use crate::ffi::host_log;

// ---- bindings libc 0.2.191 does not expose -----------------------------------------------------

// <unistd.h>: the host page size (Apple silicon uses 16 KiB pages, the guest still frees 4 KiB ones).
/// cbindgen:ignore
#[allow(unused_doc_comments)]
extern "C" {
    fn getpagesize() -> c_int;
}

// <time.h>: a relative, monotonic sleep; after a signal the loop in `sleep_ns` sleeps what is left.
/// cbindgen:ignore
#[allow(unused_doc_comments)]
#[cfg(target_os = "linux")]
extern "C" {
    fn clock_nanosleep(
        clock_id: libc::clockid_t,
        flags: c_int,
        request: *const libc::timespec,
        remain: *mut libc::timespec,
    ) -> c_int;
}

// <pthread.h>: `pthread_exit`, declared as a function that unwinds. glibc ends the thread with a forced unwind
// (issue #682), and libc declares it plain `"C"`, through which an unwind is undefined.
/// cbindgen:ignore
#[allow(unused_doc_comments)]
extern "C-unwind" {
    fn pthread_exit(value: *mut c_void) -> !;
}

// <sys/mman.h>: only in newer kernels, and not exported by libc for Linux. On x86-64 and AArch64
// Linux it is 0x100000 (the generic value; the flag arrived in Linux 4.17).
#[cfg(target_os = "linux")]
const MAP_FIXED_NOREPLACE: c_int = 0x100000;

// <mach/mach_vm.h>: the Mach VM calls on the Mac (the iPad refuses `mach_vm.h` and uses the
// `vm_*` family below).
/// cbindgen:ignore
#[allow(unused_doc_comments)]
#[cfg(target_os = "macos")]
extern "C" {
    fn mach_vm_allocate(target: u32, address: *mut u64, size: u64, flags: c_int) -> c_int;
    fn mach_vm_deallocate(target: u32, address: u64, size: u64) -> c_int;
    fn mach_vm_region(
        target: u32,
        address: *mut u64,
        size: *mut u64,
        flavor: c_int,
        info: *mut c_int,
        info_count: *mut u32,
        object_name: *mut u32,
    ) -> c_int;
    // <mach/mach_init.h>: the task's own port, a variable the C macro `mach_task_self()` names.
    static mut mach_task_self_: u32;
}

// <mach/vm_map.h>: the iPad's VM calls (`vm_address_t` and `vm_size_t` are `uintptr_t` on arm64).
/// cbindgen:ignore
#[allow(unused_doc_comments)]
#[cfg(target_os = "ios")]
extern "C" {
    fn vm_allocate(target: u32, address: *mut u64, size: u64, flags: c_int) -> c_int;
    fn vm_deallocate(target: u32, address: u64, size: u64) -> c_int;
    fn vm_region_64(
        target: u32,
        address: *mut u64,
        size: *mut u64,
        flavor: c_int,
        info: *mut c_int,
        info_count: *mut u32,
        object_name: *mut u32,
    ) -> c_int;
    // <mach/mach_init.h>: the task's own port, a variable the C macro `mach_task_self()` names.
    static mut mach_task_self_: u32;
}

// <mach/thread_switch.h>: give the core to another ready thread without the priority penalty of
// sched_yield (the Mac's yield; thread_switch exists on iOS too).
/// cbindgen:ignore
#[allow(unused_doc_comments)]
#[cfg(any(target_os = "macos", target_os = "ios"))]
extern "C" {
    fn thread_switch(thread_name: u32, option: c_int, option_time: u32) -> c_int;
}

// <mach/mach_port.h>: release the send right task_threads gave us for each thread.
/// cbindgen:ignore
#[allow(unused_doc_comments)]
#[cfg(any(target_os = "macos", target_os = "ios"))]
extern "C" {
    fn mach_port_deallocate(task: u32, name: u32) -> c_int;
}

// <mach/vm_region.h>: the region description the overlap log prints (constants and layout below).
#[cfg(any(target_os = "macos", target_os = "ios"))]
const VM_REGION_BASIC_INFO_64: c_int = 9;
#[cfg(any(target_os = "macos", target_os = "ios"))]
const VM_FLAGS_FIXED: c_int = 0;

/// `struct vm_region_basic_info_64` from `<mach/vm_region.h>` (the 64-bit variant: `mach_vm_region`
/// or `vm_region_64` with `VM_REGION_BASIC_INFO_64`). The header packs it to 4 bytes (36 bytes,
/// count 9).
#[cfg(any(target_os = "macos", target_os = "ios"))]
#[repr(C, packed(4))]
#[derive(Default)]
struct VmRegionBasicInfo64 {
    protection: libc::vm_prot_t,
    max_protection: libc::vm_prot_t,
    inheritance: libc::vm_inherit_t,
    shared: libc::boolean_t,
    reserved: libc::boolean_t,
    offset: libc::memory_object_offset_t,
    behavior: c_int,
    user_wired_count: u16,
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn vm_region_basic_info_count_64() -> u32 {
    (std::mem::size_of::<VmRegionBasicInfo64>() / std::mem::size_of::<c_int>()) as u32
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn mach_task_self() -> u32 {
    // SAFETY: `mach_task_self_` is a process-wide send right the kernel sets at startup; reading the
    // copy is all this does.
    unsafe { mach_task_self_ }
}

// <time.h>: CLOCK_UPTIME_RAW in nanoseconds (macOS/iOS; libc does not name it).
/// cbindgen:ignore
#[allow(unused_doc_comments)]
#[cfg(any(target_os = "macos", target_os = "ios"))]
extern "C" {
    fn clock_gettime_nsec_np(clock_id: libc::clockid_t) -> u64;
}

// <pthread/qos.h>: keep the game's latency-critical threads off the efficiency cores. libc 0.2.191
// keeps this in a private module, so it is declared here.
/// cbindgen:ignore
#[allow(unused_doc_comments)]
#[cfg(any(target_os = "macos", target_os = "ios"))]
extern "C" {
    fn pthread_set_qos_class_self_np(class: u32, priority: c_int) -> c_int;
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;

// ---- page math ---------------------------------------------------------------------------------

fn page_size() -> u64 {
    // SAFETY: `getpagesize` has no preconditions and only returns the host's page size.
    (unsafe { getpagesize() }) as u64
}

/// The host pages `commit` protects: `[a, e)` covering `[addr, addr + size)` and whole pages.
fn commit_span(addr: u64, size: u64, page: u64) -> (u64, u64) {
    let mask = page - 1;
    (
        addr & !mask,
        addr.wrapping_add(size).wrapping_add(mask) & !mask,
    )
}

/// The whole host pages `decommit` can release: `[lo, hi)` inside `[addr, addr + size)`.
fn decommit_span(addr: u64, size: u64, page: u64) -> (u64, u64) {
    let mask = page - 1;
    (
        addr.wrapping_add(page - 1) & !mask,
        addr.wrapping_add(size) & !mask,
    )
}

// ---- memory ------------------------------------------------------------------------------------

/// Reserve exactly `[addr, addr + size)` with no access.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
#[no_mangle]
pub extern "C" fn acnh_platform_reserve(addr: u64, size: u64) -> bool {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: mmap gets a fixed, page-aligned address and an anonymous private mapping; a failed
        // call returns MAP_FAILED and is checked below.
        let p = unsafe {
            libc::mmap(
                addr as *mut c_void,
                size as size_t,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | MAP_FIXED_NOREPLACE,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return false;
        }
        if p as u64 != addr {
            // Kernels before 4.17 take MAP_FIXED_NOREPLACE as a hint: give the other mapping back.
            // SAFETY: `p` and `size` are the mapping mmap just made.
            unsafe {
                libc::munmap(p, size as size_t);
            }
            return false;
        }
        true
    }
    #[cfg(target_os = "macos")]
    {
        let mut a: u64 = addr;
        // SAFETY: `a` is a valid address variable; VM_FLAGS_FIXED takes the exact range or fails.
        if unsafe { mach_vm_allocate(mach_task_self(), &mut a, size, VM_FLAGS_FIXED) }
            != libc::KERN_SUCCESS
        {
            let mut r = addr;
            let mut rs = 0u64;
            let mut info = VmRegionBasicInfo64::default();
            let mut n = vm_region_basic_info_count_64();
            let mut object = 0u32;
            // SAFETY: every out-pointer is a valid stack variable and `info` is sized for the flavor.
            if unsafe {
                mach_vm_region(
                    mach_task_self(),
                    &mut r,
                    &mut rs,
                    VM_REGION_BASIC_INFO_64,
                    (&mut info as *mut VmRegionBasicInfo64).cast(),
                    &mut n,
                    &mut object,
                )
            } == libc::KERN_SUCCESS
            {
                host_log(&format!(
                    "memory: {:x} (+{:x}) overlaps a mapping at {:x} (+{:x})",
                    addr, size, r, rs
                ));
            }
            return false;
        }
        // SAFETY: the range is now owned by this task; mprotect only touches it.
        if unsafe { libc::mprotect(addr as *mut c_void, size as size_t, libc::PROT_NONE) } != 0 {
            // SAFETY: `a` was allocated just above and is the range to give back.
            unsafe {
                mach_vm_deallocate(mach_task_self(), addr, size);
            }
            return false;
        }
        true
    }
    #[cfg(target_os = "ios")]
    {
        let mut a: u64 = addr;
        // SAFETY: `a` is a valid address variable; VM_FLAGS_FIXED takes the exact range or fails.
        if unsafe { vm_allocate(mach_task_self(), &mut a, size, VM_FLAGS_FIXED) }
            != libc::KERN_SUCCESS
        {
            let mut r = addr;
            let mut rs = 0u64;
            let mut info = VmRegionBasicInfo64::default();
            let mut n = vm_region_basic_info_count_64();
            let mut object = 0u32;
            // SAFETY: every out-pointer is a valid stack variable and `info` is sized for the flavor.
            if unsafe {
                vm_region_64(
                    mach_task_self(),
                    &mut r,
                    &mut rs,
                    VM_REGION_BASIC_INFO_64,
                    (&mut info as *mut VmRegionBasicInfo64).cast(),
                    &mut n,
                    &mut object,
                )
            } == libc::KERN_SUCCESS
            {
                host_log(&format!(
                    "memory: {:x} (+{:x}) overlaps a mapping at {:x} (+{:x})",
                    addr, size, r, rs
                ));
            }
            return false;
        }
        // SAFETY: the range is now owned by this task; mprotect only touches it.
        if unsafe { libc::mprotect(addr as *mut c_void, size as size_t, libc::PROT_NONE) } != 0 {
            // SAFETY: `a` was allocated just above and is the range to give back.
            unsafe {
                vm_deallocate(mach_task_self(), addr, size);
            }
            return false;
        }
        true
    }
}

/// Make `[addr, addr + size)` read/write over whole host pages.
#[no_mangle]
pub extern "C" fn acnh_platform_commit(addr: u64, size: u64) -> bool {
    let (a, e) = commit_span(addr, size, page_size());
    // SAFETY: the range is reserved by the caller; mprotect changes its protection only.
    (unsafe {
        libc::mprotect(
            a as *mut c_void,
            (e - a) as size_t,
            libc::PROT_READ | libc::PROT_WRITE,
        )
    }) == 0
}

/// Release `[addr, addr + size)` in whole host pages, zeroing the parts of pages shared with live data.
#[no_mangle]
pub extern "C" fn acnh_platform_decommit(addr: u64, size: u64) {
    let page = page_size();
    let (lo, hi) = decommit_span(addr, size, page);
    let end = addr.wrapping_add(size);
    if lo >= hi {
        // SAFETY: the range is part of a live reservation; writing zeros is the guest's decommit.
        unsafe {
            std::ptr::write_bytes(addr as *mut u8, 0, size as usize);
        }
        return;
    }
    if addr < lo {
        // SAFETY: `[addr, lo)` is the part of a live page the guest freed.
        unsafe {
            std::ptr::write_bytes(addr as *mut u8, 0, (lo - addr) as usize);
        }
    }
    if hi < end {
        // SAFETY: `[hi, end)` is the part of a live page the guest freed.
        unsafe {
            std::ptr::write_bytes(hi as *mut u8, 0, (end - hi) as usize);
        }
    }
    // Apple silicon's 16 KiB pages hold four guest 4 KiB pages: only whole host pages are released,
    // or mprotect would take the neighbours of a partly freed page with it (SIGBUS in Wonder when
    // nn::os's VAMM unmapped single pages). MADV_DONTNEED (Linux) gives zero pages back on the next
    // touch; MADV_FREE (macOS) does the same after the range is made inaccessible below.
    #[cfg(target_os = "linux")]
    let advice = libc::MADV_DONTNEED;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let advice = libc::MADV_FREE;
    // SAFETY: `[lo, hi)` are whole pages of the live reservation.
    unsafe {
        libc::madvise(lo as *mut c_void, (hi - lo) as size_t, advice);
        libc::mprotect(lo as *mut c_void, (hi - lo) as size_t, libc::PROT_NONE);
    }
}

// ---- threads and time --------------------------------------------------------------------------

struct ThreadStart {
    // `C-unwind`: glibc's `pthread_exit` (the guest's ExitThread) unwinds the thread's stack through this call.
    fn_: extern "C-unwind" fn(*mut c_void),
    arg: *mut c_void,
}

#[cfg(target_os = "linux")]
extern "C-unwind" fn thread_entry(p: *mut c_void) -> *mut c_void {
    // SAFETY: `p` came from `Box::into_raw` in `start_thread`; this thread takes that one box back and
    // frees it here, before the function runs (which may end the thread with `exit_thread`).
    let ThreadStart { fn_, arg } = *unsafe { Box::from_raw(p.cast::<ThreadStart>()) };
    fn_(arg);
    std::ptr::null_mut()
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
extern "C-unwind" fn thread_entry(p: *mut c_void) -> *mut c_void {
    // SAFETY: `p` came from `Box::into_raw` in `start_thread`; this thread takes that one box back and
    // frees it here, before the function runs (which may end the thread with `exit_thread`).
    let ThreadStart { fn_, arg } = *unsafe { Box::from_raw(p.cast::<ThreadStart>()) };
    // The game's threads (render, jobs, audio) are latency critical: default QoS lets macOS run them
    // on the M1's efficiency cores and stretch their sleeps and wakeups.
    // SAFETY: this only sets the calling thread's own QoS class; it has no other preconditions.
    unsafe {
        pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
    }
    fn_(arg);
    std::ptr::null_mut()
}

/// Start `fn(arg)` on a detached pthread with `stack_size` bytes of stack (rounded as the host had).
#[no_mangle]
pub extern "C" fn acnh_platform_start_thread(
    fn_: extern "C-unwind" fn(*mut c_void),
    arg: *mut c_void,
    stack_size: usize,
) {
    #[cfg(target_os = "linux")]
    let stack = {
        let page = page_size() as usize - 1;
        std::cmp::max(
            (stack_size.wrapping_add(page)) & !page,
            libc::PTHREAD_STACK_MIN,
        )
    };
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let stack = stack_size.wrapping_add(0x3FFF) & !0x3FFF;

    // SAFETY: `MaybeUninit` needs no initialization; `pthread_attr_init` writes the attribute.
    let mut attr = unsafe {
        let mut a = std::mem::MaybeUninit::<libc::pthread_attr_t>::uninit();
        libc::pthread_attr_init(a.as_mut_ptr());
        a.assume_init()
    };
    // SAFETY: `attr` is initialized above; these only set fields of it.
    unsafe {
        libc::pthread_attr_setstacksize(&mut attr, stack as size_t);
        libc::pthread_attr_setdetachstate(&mut attr, libc::PTHREAD_CREATE_DETACHED);
    }

    let raw = Box::into_raw(Box::new(ThreadStart { fn_, arg })).cast::<c_void>();
    // SAFETY: the two types differ only in whether an unwind may leave the function (the calling convention is
    // the same); `pthread_create` is declared with the plain one, and the unwind that can reach this frame is
    // glibc's forced one from `pthread_exit`, which ends in glibc's own thread start, not in Rust.
    let entry: extern "C" fn(*mut c_void) -> *mut c_void = unsafe {
        std::mem::transmute::<
            extern "C-unwind" fn(*mut c_void) -> *mut c_void,
            extern "C" fn(*mut c_void) -> *mut c_void,
        >(thread_entry)
    };

    let mut thread: libc::pthread_t = 0;
    // SAFETY: `attr` and `raw` are valid for the call; `entry` matches the pthread start routine.
    let rc = unsafe { libc::pthread_create(&mut thread, &attr, entry, raw) };
    // SAFETY: `attr` was initialized above and is not used again.
    unsafe {
        libc::pthread_attr_destroy(&mut attr);
    }
    if rc != 0 {
        // SAFETY: the thread never started, so reclaiming the boxed start is sound.
        unsafe {
            drop(Box::from_raw(raw.cast::<ThreadStart>()));
        }
    }
}

#[no_mangle]
pub extern "C-unwind" fn acnh_platform_exit_thread() -> ! {
    // SAFETY: `pthread_exit` ends only the calling thread; null is the allowed "no value" argument.
    unsafe { pthread_exit(std::ptr::null_mut()) }
}

#[no_mangle]
pub extern "C" fn acnh_platform_exit_process(code: c_int) -> ! {
    #[cfg(target_os = "linux")]
    // SAFETY: `fflush(nullptr)` flushes every open stream; it has no other preconditions.
    unsafe {
        libc::fflush(std::ptr::null_mut());
    }
    // SAFETY: `_exit` ends the process at once; it has no other preconditions.
    unsafe { libc::_exit(code) }
}

#[no_mangle]
pub extern "C" fn acnh_platform_sleep_ns(ns: i64) {
    let ts = libc::timespec {
        tv_sec: (ns / 1_000_000_000) as libc::time_t,
        tv_nsec: (ns % 1_000_000_000) as c_long,
    };
    #[cfg(target_os = "linux")]
    {
        let mut req = ts;
        let mut remain = ts;
        loop {
            // SAFETY: `req` is a valid relative timespec; the call only reads it and fills `remain`.
            let r = unsafe { clock_nanosleep(libc::CLOCK_MONOTONIC, 0, &req, &mut remain) };
            if r != libc::EINTR {
                break;
            }
            req = remain; // interrupted: sleep the time left, not the whole span again
        }
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    // SAFETY: `ts` is a valid timespec; nanosleep only reads it.
    unsafe {
        libc::nanosleep(&ts, std::ptr::null_mut());
    }
}

#[no_mangle]
pub extern "C" fn acnh_platform_yield() {
    #[cfg(target_os = "linux")]
    // SAFETY: sched_yield has no preconditions.
    unsafe {
        libc::sched_yield();
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        // macOS sched_yield drops the caller to priority 0 for a while: measured 20-180 us per call
        // on the M1, and Wonder's job system yields after every job item and in its barriers, so the
        // main thread spent ~60% of its frame there and the game's governor fell to 30 fps
        // (docs/nvn/DEBUG.md #44). thread_switch with no hint (2-4 us) gives the core to another
        // ready thread without that penalty. NX_YIELD=sched: the old call.
        static SCHED: OnceLock<bool> = OnceLock::new();
        let sched = *SCHED.get_or_init(|| {
            std::env::var("NX_YIELD")
                .map(|v| v == "sched")
                .unwrap_or(false)
        });
        if sched {
            // SAFETY: sched_yield has no preconditions.
            unsafe {
                libc::sched_yield();
            }
        } else {
            // SAFETY: thread_switch with MACH_PORT_NULL and SWITCH_OPTION_NONE just yields the CPU.
            unsafe {
                thread_switch(0, 0, 0);
            }
        }
    }
}

/// # Safety
/// `name` must be null or point to a NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_set_thread_name(name: *const c_char) {
    #[cfg(target_os = "linux")]
    {
        let mut n = [0 as c_char; 16]; // the kernel keeps 15 characters
        if !name.is_null() {
            // SAFETY: the caller guarantees a NUL-terminated string.
            let bytes = unsafe { CStr::from_ptr(name) }.to_bytes();
            let len = bytes.len().min(n.len() - 1);
            for (dst, src) in n.iter_mut().zip(bytes.iter().take(len)) {
                *dst = *src as c_char;
            }
        }
        // SAFETY: `n` is a NUL-terminated 16-byte buffer and pthread_self names the caller.
        unsafe {
            libc::pthread_setname_np(libc::pthread_self(), n.as_ptr());
        }
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    // SAFETY: Darwin names only the calling thread; `name` is a C string per the caller contract.
    unsafe {
        libc::pthread_setname_np(name);
    }
}

#[no_mangle]
pub extern "C" fn acnh_platform_current_thread_id() -> i64 {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: SYS_gettid is a parameterless syscall returning the caller's kernel thread id.
        unsafe { libc::syscall(libc::SYS_gettid) as i64 }
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let mut tid = 0u64;
        // SAFETY: a null pthread means the calling thread and `tid` is a valid out-pointer.
        unsafe {
            libc::pthread_threadid_np(0, &mut tid);
        }
        tid as i64
    }
}

#[no_mangle]
pub extern "C" fn acnh_platform_monotonic_ns() -> u64 {
    #[cfg(target_os = "linux")]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: CLOCK_MONOTONIC and a valid timespec out-pointer.
        unsafe {
            libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
        }
        (ts.tv_sec as u64) * 1_000_000_000 + (ts.tv_nsec as u64)
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    // SAFETY: CLOCK_UPTIME_RAW is a valid clock id and the call has no other preconditions.
    unsafe {
        clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW)
    }
}

// ---- files and output --------------------------------------------------------------------------

/// # Safety
/// `f` must be an open `FILE*` (opaque here, so the generated header needs no `<stdio.h>`) and `buf`
/// must be valid for `size` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_read_at(
    f: *mut c_void,
    off: i64,
    buf: *mut c_void,
    size: u64,
) -> u64 {
    if size > isize::MAX as u64 {
        // The game passes -1 as "everything": fread read nothing.
        return 0;
    }
    // SAFETY: `f` is an open FILE per the caller contract; fileno only reads it.
    let fd = unsafe { libc::fileno(f.cast()) };
    let mut done = 0u64;
    while done < size {
        // SAFETY: `buf` is valid for `size` bytes and `done < size`; the slice stays inside it.
        let n = unsafe {
            libc::pread(
                fd,
                (buf as *mut u8).add(done as usize).cast(),
                (size - done) as size_t,
                off.wrapping_add(done as i64),
            )
        };
        if n < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break;
        }
        if n == 0 {
            break;
        }
        done += n as u64;
    }
    done
}

/// Resolve the data root: `NX_DATA_ROOT` if set, else the game's `pc_data_root` (passed from C++,
/// which is where `nx::game::kInfo` lives).
#[no_mangle]
pub extern "C" fn acnh_platform_data_root(
    default_root: *const c_char,
    out: *mut c_char,
    cap: usize,
) -> usize {
    let val = std::env::var("NX_DATA_ROOT")
        .unwrap_or_else(|_| crate::ffi::cstr_or_empty(default_root).to_string());
    super::copy_str_to_buf(&val, out, cap)
}

// ---- the iPad's data root and log path (platform/unix_main.rs) ---------------------------------

/// What `main` sets before the config is read on the iPad. `None` leaves a variable as it is.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct IosEnv {
    pub data_root: Option<String>,
    pub log: Option<String>,
    pub logs_dir: Option<String>,
}

/// The iPad's steps: with `NX_DATA_ROOT` unset it is `$HOME/Documents` (visible in the Files app);
/// with `NX_LOG` unset it is `<root>/logs/nx.log`, and the folder is made first. Takes the current
/// environment values in, so the rule is pure and tested on the Mac.
pub fn ios_environment_plan(
    data_root: Option<&str>,
    log: Option<&str>,
    home: Option<&str>,
) -> IosEnv {
    let mut root = data_root.map(str::to_string);
    let mut plan = IosEnv::default();
    if root.is_none() {
        if let Some(home) = home.filter(|home| !home.is_empty()) {
            let docs = format!("{home}/Documents");
            root = Some(docs.clone());
            plan.data_root = Some(docs);
        }
    }
    if log.is_none() {
        if let Some(root) = &root {
            let dir = format!("{root}/logs");
            plan.log = Some(format!("{dir}/nx.log"));
            plan.logs_dir = Some(dir);
        }
    }
    plan
}

// ---- the Mac's Vulkan loader and ICD lookup (platform/unix_main.rs) -----------------------------

/// For an `SDL_GetBasePath()` base, the Vulkan loader and MoltenVK ICD paths to try. Inside a
/// bundle whose base ends in `Contents/Resources/`, the loader sits in `Contents/Frameworks/`
/// when it is there, else `Contents/MacOS/`; the ICD stays in the base. In a plain folder both are
/// beside the player.
#[cfg(target_os = "macos")]
pub fn macos_vulkan_paths(base: &str, loader_exists: impl Fn(&str) -> bool) -> (String, String) {
    let mut dir = base.to_string();
    match dir.rfind("/Contents/Resources/") {
        Some(r) if r + 20 == dir.len() => {
            let root = dir[..r].to_string();
            let frameworks = format!("{root}/Contents/Frameworks/");
            dir = if loader_exists(&format!("{frameworks}libvulkan.1.dylib")) {
                frameworks
            } else {
                format!("{root}/Contents/MacOS/")
            };
        }
        _ => {}
    }
    (
        format!("{dir}libvulkan.1.dylib"),
        format!("{base}MoltenVK_icd.json"),
    )
}

// ---- the per-thread CPU watch (NX_THREAD_CPU=<seconds>) ----------------------------------------

/// Every `NX_THREAD_CPU` seconds, log the threads that used the most CPU over the interval, by name,
/// as a share of one core: what the process spends, where (the replay, the game's threads, Metal's,
/// the audio...), to cut its heat. The Mach calls it uses exist on iOS too.
#[cfg(any(target_os = "macos", target_os = "ios"))]
#[no_mangle]
pub extern "C" fn acnh_platform_thread_cpu_watch() {
    let every = std::env::var("NX_THREAD_CPU")
        .ok()
        .map(|e| atoi(&e))
        .unwrap_or(0);
    if every <= 0 {
        return;
    }
    std::thread::Builder::new()
        .name("thread cpu".to_string())
        .spawn(move || thread_cpu_loop(every))
        .ok();
}

/// C `atoi` for the seconds: optional blanks and sign, then the leading digits ("5s" is 5, garbage is 0).
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn atoi(s: &str) -> i32 {
    let s = s.trim_start();
    let (neg, digits) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let n = digits
        .bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0i32, |n, d| {
            n.saturating_mul(10).saturating_add((d - b'0') as i32)
        });
    if neg {
        -n
    } else {
        n
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn thread_cpu_loop(every: i32) {
    use std::collections::HashMap;

    let mut last: HashMap<u64, f64> = HashMap::new();
    loop {
        std::thread::sleep(std::time::Duration::from_secs(every as u64));
        let mut threads: libc::thread_act_array_t = std::ptr::null_mut();
        let mut count: libc::mach_msg_type_number_t = 0;
        // SAFETY: both out-pointers are valid; the kernel fills the thread array that is freed below.
        if unsafe { libc::task_threads(mach_task_self(), &mut threads, &mut count) }
            != libc::KERN_SUCCESS
        {
            continue;
        }
        let mut rows: Vec<(f64, String)> = Vec::new();
        let mut now: HashMap<u64, f64> = HashMap::new();
        let mut total = 0.0;
        for k in 0..count as usize {
            // SAFETY: `k < count` and `task_threads` filled `threads` with `count` thread ports.
            let thread = unsafe { *threads.add(k) };
            let mut basic = libc::thread_basic_info_data_t {
                user_time: libc::time_value_t {
                    seconds: 0,
                    microseconds: 0,
                },
                system_time: libc::time_value_t {
                    seconds: 0,
                    microseconds: 0,
                },
                cpu_usage: 0,
                policy: 0,
                run_state: 0,
                flags: 0,
                suspend_count: 0,
                sleep_time: 0,
            };
            let mut c = libc::THREAD_BASIC_INFO_COUNT;
            let mut ident = libc::thread_identifier_info_data_t {
                thread_id: 0,
                thread_handle: 0,
                dispatch_qaddr: 0,
            };
            let mut ic = libc::THREAD_IDENTIFIER_INFO_COUNT;
            // SAFETY: `basic`/`ident` are sized for their flavors and both count pointers are valid.
            let basic_ok = unsafe {
                libc::thread_info(
                    thread,
                    libc::THREAD_BASIC_INFO as u32,
                    (&mut basic as *mut libc::thread_basic_info_data_t).cast(),
                    &mut c,
                )
            } == libc::KERN_SUCCESS;
            // SAFETY: as above, for the identifier flavor.
            let ident_ok = unsafe {
                libc::thread_info(
                    thread,
                    libc::THREAD_IDENTIFIER_INFO as u32,
                    (&mut ident as *mut libc::thread_identifier_info_data_t).cast(),
                    &mut ic,
                )
            } == libc::KERN_SUCCESS;
            if basic_ok && ident_ok {
                let t = basic.user_time.seconds as f64
                    + basic.user_time.microseconds as f64 / 1e6
                    + basic.system_time.seconds as f64
                    + basic.system_time.microseconds as f64 / 1e6;
                now.insert(ident.thread_id, t);
                let d = last
                    .get(&ident.thread_id)
                    .map(|prev| t - prev)
                    .unwrap_or(0.0);
                let mut name = [0 as c_char; 64];
                // SAFETY: `pthread_from_mach_thread_np` maps the port to the pthread; the buffer is 64 bytes.
                let pt = unsafe { libc::pthread_from_mach_thread_np(thread) };
                if pt != 0 {
                    // SAFETY: `pt` is a live pthread and `name` is a 64-byte writable buffer.
                    unsafe {
                        libc::pthread_getname_np(pt, name.as_mut_ptr(), name.len());
                    }
                }
                let name = if name[0] == 0 {
                    format!("tid {}", ident.thread_id)
                } else {
                    // SAFETY: pthread_getname_np NUL-terminates the buffer.
                    unsafe { CStr::from_ptr(name.as_ptr()) }
                        .to_string_lossy()
                        .into_owned()
                };
                rows.push((d, name));
                total += d;
            }
            // SAFETY: each entry is a send right from task_threads; releasing it is required.
            unsafe {
                mach_port_deallocate(mach_task_self(), thread);
            }
        }
        // SAFETY: `threads` is the array task_threads allocated; its byte length is count * port size.
        unsafe {
            libc::vm_deallocate(
                mach_task_self(),
                threads as libc::vm_address_t,
                (count as usize) * std::mem::size_of::<libc::thread_act_t>(),
            );
        }
        last = now;
        rows.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut out = String::new();
        for (k, (share, name)) in rows.iter().take(12).enumerate() {
            if k > 0 {
                out.push_str(", ");
            }
            out.push_str(&format!("{} {:.0}%", name, 100.0 * share / every as f64));
        }
        host_log(&format!(
            "thread cpu: {:.0}% of a core over {} s: {}",
            100.0 * total / every as f64,
            every,
            out
        ));
    }
}

// ---- tests -------------------------------------------------------------------------------------

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn an_unwind_from_a_thread_start_function_passes_thread_entry() {
        // The guest's ExitThread unwinds (glibc) through the thread's start frames; a Rust panic stands
        // in for that unwind here.
        extern "C-unwind" fn boom(_arg: *mut c_void) {
            panic!("from a thread start function");
        }
        let raw = Box::into_raw(Box::new(ThreadStart {
            fn_: boom,
            arg: std::ptr::null_mut(),
        }))
        .cast::<c_void>();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| thread_entry(raw)));
        assert!(result.is_err());
    }

    #[test]
    fn page_math_covers_whole_pages() {
        let page = 16 * 1024u64;
        assert_eq!(commit_span(0, 1, page), (0, page));
        assert_eq!(commit_span(1, 1, page), (0, page));
        assert_eq!(commit_span(page, 1, page), (page, 2 * page));
        assert_eq!(commit_span(page - 1, 2, page), (0, 2 * page));

        assert_eq!(decommit_span(0, page, page), (0, page));
        assert_eq!(decommit_span(1, page, page), (page, page));
        assert_eq!(decommit_span(page + 1, 1, page), (2 * page, page));
        assert_eq!(decommit_span(page / 2, 2 * page, page), (page, 2 * page));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn vm_region_info_matches_the_darwin_header() {
        assert_eq!(std::mem::size_of::<VmRegionBasicInfo64>(), 36);
        assert_eq!(vm_region_basic_info_count_64(), 9);
        assert_eq!(atoi("5s"), 5);
        assert_eq!(atoi(" 12"), 12);
        assert_eq!(atoi("x"), 0);
        assert_eq!(atoi(""), 0);
        assert_eq!(atoi("-3"), -3);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_vulkan_paths_follow_the_bundle_layout() {
        let base = "/Applications/ACNH.app/Contents/Resources/";
        let (loader, icd) = macos_vulkan_paths(base, |_| true);
        assert_eq!(
            loader,
            "/Applications/ACNH.app/Contents/Frameworks/libvulkan.1.dylib"
        );
        assert_eq!(
            icd,
            "/Applications/ACNH.app/Contents/Resources/MoltenVK_icd.json"
        );

        let (loader, _) = macos_vulkan_paths(base, |_| false);
        assert_eq!(
            loader,
            "/Applications/ACNH.app/Contents/MacOS/libvulkan.1.dylib"
        );

        let (loader, icd) = macos_vulkan_paths("/opt/acnh/", |_| false);
        assert_eq!(loader, "/opt/acnh/libvulkan.1.dylib");
        assert_eq!(icd, "/opt/acnh/MoltenVK_icd.json");
    }

    /// Unmaps the test reservation when dropped, even if an assert fails.
    struct Unmap(u64, u64);
    impl Drop for Unmap {
        fn drop(&mut self) {
            // SAFETY: the two values are the reservation the test made.
            unsafe {
                libc::munmap(self.0 as *mut c_void, self.1 as size_t);
            }
        }
    }

    #[test]
    fn reserve_commit_decommit_round_trip_at_a_fixed_address() {
        const BASE: u64 = 0x5000_0000_0000; // 80 TiB: high, and inside a 47-bit user space
        const SIZE: u64 = 1 << 20;
        if !acnh_platform_reserve(BASE, SIZE) {
            eprintln!(
                "reserve at {BASE:#x} failed (something is mapped there): skipping the round trip"
            );
            return;
        }
        let _unmap = Unmap(BASE, SIZE);
        assert!(acnh_platform_commit(BASE, SIZE));

        let page = page_size() as usize;
        let pattern = |i: usize| ((i % 251) as u8) + 1;
        // Fill the first three host pages so the freed and untouched parts can be told apart.
        // SAFETY: the range is reserved and committed for SIZE bytes.
        let mem = unsafe { std::slice::from_raw_parts_mut(BASE as *mut u8, SIZE as usize) };
        for (i, b) in mem[..3 * page].iter_mut().enumerate() {
            *b = pattern(i);
        }

        // Free from the middle of the first page through the middle of the third: the whole second
        // page is released, and the freed halves of the first and third are zeroed.
        acnh_platform_decommit(BASE + page as u64 / 2, 2 * page as u64);
        assert!(acnh_platform_commit(BASE, SIZE));

        // The freed halves of the first and third pages are zeroed by `acnh_platform_decommit`
        // itself, so they always read as zero. The whole second page was released with `madvise`:
        // Linux's MADV_DONTNEED gives zero pages back on the next touch, but macOS's MADV_FREE
        // promises nothing after a re-commit (the C++ has always behaved this way), so there only
        // check that the page can be committed and written again. The untouched parts must keep
        // their data.
        let freed_lo = page / 2;
        let whole_lo = page;
        let whole_hi = 2 * page;
        let freed_hi = 2 * page + page / 2;
        for (i, b) in mem[..3 * page].iter_mut().enumerate() {
            if (freed_lo..whole_lo).contains(&i) || (whole_hi..freed_hi).contains(&i) {
                assert_eq!(*b, 0, "freed byte {i} did not read as zero");
            } else if (whole_lo..whole_hi).contains(&i) {
                #[cfg(target_os = "linux")]
                assert_eq!(*b, 0, "MADV_DONTNEED byte {i} did not read as zero");
                #[cfg(target_os = "macos")]
                {
                    let written = pattern(i).wrapping_add(1);
                    *b = written;
                    assert_eq!(*b, written, "released byte {i} could not be written again");
                }
            } else {
                assert_eq!(*b, pattern(i), "untouched byte {i} lost its data");
            }
        }
    }

    #[test]
    fn ios_environment_plan_fills_only_what_is_unset() {
        let plan = ios_environment_plan(None, None, Some("/var/mobile"));
        assert_eq!(
            plan,
            IosEnv {
                data_root: Some("/var/mobile/Documents".into()),
                log: Some("/var/mobile/Documents/logs/nx.log".into()),
                logs_dir: Some("/var/mobile/Documents/logs".into()),
            }
        );

        // An existing data root is kept; only the log path is filled.
        let plan = ios_environment_plan(Some("/data"), None, Some("/var/mobile"));
        assert_eq!(
            plan,
            IosEnv {
                data_root: None,
                log: Some("/data/logs/nx.log".into()),
                logs_dir: Some("/data/logs".into()),
            }
        );

        // Both set: nothing to do. No HOME and no root: nothing can be filled.
        assert_eq!(
            ios_environment_plan(Some("/data"), Some("/log"), Some("/var/mobile")),
            IosEnv::default()
        );
        assert_eq!(ios_environment_plan(None, None, None), IosEnv::default());
        assert_eq!(
            ios_environment_plan(None, None, Some("")),
            IosEnv::default()
        );
    }

    #[test]
    fn start_thread_runs_its_function() {
        static DONE: AtomicBool = AtomicBool::new(false);
        extern "C-unwind" fn entry(_arg: *mut c_void) {
            DONE.store(true, Ordering::Release);
        }
        DONE.store(false, Ordering::Relaxed);
        acnh_platform_start_thread(entry, std::ptr::null_mut(), 1 << 20);
        let start = std::time::Instant::now();
        while !DONE.load(Ordering::Acquire) {
            assert!(
                start.elapsed() < std::time::Duration::from_secs(2),
                "the started thread did not run"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn sleep_and_monotonic_move_forward() {
        let t0 = acnh_platform_monotonic_ns();
        acnh_platform_sleep_ns(10_000_000);
        let t1 = acnh_platform_monotonic_ns();
        assert!(t1 >= t0);
        assert!(t1 - t0 >= 5_000_000, "slept only {} ns", t1 - t0);
    }

    #[test]
    fn read_at_reads_a_temp_file_at_an_offset() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "acnh_read_at_{}_{}.bin",
            std::process::id(),
            unique
        ));
        std::fs::write(&path, b"0123456789abcdef").unwrap();
        let cpath = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        let mode = std::ffi::CString::new("rb").unwrap();
        // SAFETY: `cpath` is a valid path and `mode` a valid mode.
        let f = unsafe { libc::fopen(cpath.as_ptr(), mode.as_ptr()) };
        assert!(!f.is_null());
        let mut buf = [0u8; 4];
        // SAFETY: `f` is open and `buf` is valid for four bytes.
        let n = unsafe { acnh_platform_read_at(f.cast(), 4, buf.as_mut_ptr().cast(), 4) };
        // SAFETY: `f` came from fopen above and is closed once.
        unsafe {
            libc::fclose(f);
        }
        std::fs::remove_file(&path).ok();
        assert_eq!(n, 4);
        assert_eq!(&buf, b"4567");
    }
}
