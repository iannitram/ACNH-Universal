//! The plain OS calls of the Windows host, moved from the former C++ host wrappers: fixed-address
//! memory, Win32 threads, high-resolution sleeps, time, UTF-8 files, the data root, the process
//! tuning and the DXGI vblank wait.
//!
//! The crash handler, the hardware watchpoints, `main` and `game_thread` are in `windows_main.rs`
//! (issue #657); the C++ they must call is in `runtime/src/platform_win_host.cpp`.
//! Everything Windows-only is gated by `#[cfg(windows)]`; the pure rules (time conversion, the
//! sleep split, the vblank look-up rule, the throttling state, the data root, the crash/watch lines
//! and the exe-relative address) are compiled and unit-tested on every host.

// ---- pure rules (no Windows types; tested on the host) -----------------------------------------

/// `QueryPerformanceCounter`/`Frequency` to nanoseconds, with the overflow-safe split the C++ used:
/// `q / f * 1e9 + q % f * 1e9 / f`. Splitting first keeps `q * 1e9` from overflowing for counters
/// whose nanosecond result still fits.
pub fn counter_to_ns(counter: i64, frequency: i64) -> u64 {
    let q = counter as u64;
    let f = frequency as u64;
    q / f * 1_000_000_000 + q % f * 1_000_000_000 / f
}

/// The waitable-timer part of a `sleep_ns` (`None`: below 600 µs, spin only). Above that the timer
/// waits `ns - 500 µs` and the last half millisecond spins.
pub fn sleep_timer_ns(ns: i64) -> Option<i64> {
    if ns > 600_000 {
        Some(ns - 500_000)
    } else {
        None
    }
}

/// Whether the DXGI output lookup must run again: no output yet, older than 2 s, or another display
/// generation. (Whether the factory is still current is asked inside the lookup, as the C++ did.)
pub fn vblank_lookup_needed(
    has_output: bool,
    age_ns: u64,
    generation: u64,
    display_generation: u64,
) -> bool {
    !has_output || age_ns > 2_000_000_000 || generation != display_generation
}

// The process power-throttling values from `<winnt.h>`; the pure rule is tested on every host.
const PROCESS_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
const PROCESS_POWER_THROTTLING_EXECUTION_SPEED: u32 = 1;
const PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION: u32 = 4;

/// The three values `PROCESS_POWER_THROTTLING_STATE` is filled with. Windows started at full speed:
/// no EcoQoS execution-speed throttle and its own timer resolution is not ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerThrottling {
    pub version: u32,
    pub control_mask: u32,
    pub state_mask: u32,
}

pub fn power_throttling_state() -> PowerThrottling {
    PowerThrottling {
        version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        control_mask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED
            | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
        state_mask: 0,
    }
}

/// `NX_DATA_ROOT` when set, else the game's `pc_data_root` (passed from C++, where `nx::game::kInfo`
/// lives).
pub fn data_root_value(env: Option<&str>, default: &str) -> String {
    env.unwrap_or(default).to_string()
}

/// The address of `pc` in the player exe's linker VA space (`0x140000000`), which is what
/// `tools/symbolize.py` reads from the map: `pc - exe_base + 0x140000000`.
pub fn exe_va(pc: u64, exe_base: u64) -> u64 {
    pc.wrapping_sub(exe_base).wrapping_add(0x140000000)
}

/// `strtoull(s, nullptr, 16)`, as `NX_WATCH` was parsed: leading whitespace, an optional `0x`/`0X`,
/// then the leading hex digits (the rest is ignored); 0 for no digits and `u64::MAX` on overflow.
pub fn parse_hex(s: &str) -> u64 {
    let s = s.trim_start();
    let s = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    let end = s.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(s.len());
    if end == 0 {
        return 0;
    }
    u64::from_str_radix(&s[..end], 16).unwrap_or(u64::MAX)
}

/// The `CRASH:` line the top-level filter logs, unchanged from the C++ host.
pub fn crash_line(code: u32, at: &str, data_addr: u64) -> String {
    format!(
        "CRASH: exception {code:08x} at {at} (tools/symbolize.py for the exe), data address {data_addr:x}"
    )
}

/// The `WATCH:` line a hardware write watchpoint logs, unchanged from the C++ host.
pub fn watch_line(watch: u64, value: u64, game_id: &str, exe_off: u64) -> String {
    format!(
        "WATCH: {watch:x} written (now {value:x}) at {game_id}.exe+{exe_off:x} (tools/symbolize.py)"
    )
}

/// The `NX_THROW_TRACE` line: the host stack, as exe-relative addresses.
pub fn throw_stack_line(offsets: &[u64]) -> String {
    let mut s = String::from("C++ throw, host stack:");
    for off in offsets {
        s.push_str(&format!(" {off:x}"));
    }
    s
}

/// Runs `f`, turning a panic into its message. The player's entry points (`main`, the crash and
/// watch handlers, the game thread) are `extern "C"` or `extern "system"`: a panic that left one
/// would abort the process with "panic in a function that cannot unwind" (#682).
pub fn catch_panic<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|p| {
        p.downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| p.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic with no message".to_string())
    })
}

// ---- bindings ----------------------------------------------------------------------------------

#[cfg(windows)]
use std::cell::Cell;
#[cfg(windows)]
use std::ffi::{c_char, c_void};
#[cfg(windows)]
use std::sync::{Mutex, OnceLock};

#[cfg(windows)]
use crate::sync::LockExt;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, POINT};
#[cfg(windows)]
use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_UTF8};
#[cfg(windows)]
use windows_sys::Win32::Graphics::Gdi::{
    MonitorFromPoint, MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTOPRIMARY,
};
#[cfg(windows)]
use windows_sys::Win32::Media::timeBeginPeriod;
#[cfg(windows)]
use windows_sys::Win32::System::Memory::{
    VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_DECOMMIT, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE,
};
#[cfg(windows)]
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    CreateThread, CreateWaitableTimerExW, ExitProcess, ExitThread, GetCurrentProcess,
    GetCurrentThread, GetCurrentThreadId, ProcessPowerThrottling, SetProcessInformation,
    SetThreadDescription, SetWaitableTimerEx, Sleep, SwitchToThread, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE, PROCESS_POWER_THROTTLING_STATE,
    STACK_SIZE_PARAM_IS_A_RESERVATION, TIMER_ALL_ACCESS,
};

// The C runtime functions `<stdio.h>` declares; `windows-sys` has no bindings for them.
#[cfg(windows)]
/// cbindgen:ignore
#[allow(unused_doc_comments)]
extern "C" {
    fn _wfopen(filename: *const u16, mode: *const u16) -> *mut c_void;
    fn _ftelli64(stream: *mut c_void) -> i64;
    fn _fseeki64(stream: *mut c_void, offset: i64, origin: i32) -> i32;
    fn _lock_file(stream: *mut c_void);
    fn _unlock_file(stream: *mut c_void);
    fn _fseeki64_nolock(stream: *mut c_void, offset: i64, origin: i32) -> i32;
    fn _fread_nolock(ptr: *mut c_void, size: usize, count: usize, stream: *mut c_void) -> usize;
    fn fflush(stream: *mut c_void) -> i32;
}

// ---- memory ------------------------------------------------------------------------------------

/// Reserve exactly `[addr, addr + size)` with no access.
#[cfg(windows)]
#[no_mangle]
pub extern "C" fn acnh_platform_reserve(addr: u64, size: u64) -> bool {
    // SAFETY: an anonymous reservation at the caller's address; a failed call returns null.
    !unsafe {
        VirtualAlloc(
            addr as *const c_void,
            size as usize,
            MEM_RESERVE,
            PAGE_NOACCESS,
        )
    }
    .is_null()
}

/// Make `[addr, addr + size)` read/write, rounded out to whole 4 KiB pages.
#[cfg(windows)]
#[no_mangle]
pub extern "C" fn acnh_platform_commit(addr: u64, size: u64) -> bool {
    let a = addr & !0xFFF;
    let e = addr.wrapping_add(size).wrapping_add(0xFFF) & !0xFFF;
    // SAFETY: the range is reserved by the caller; this only commits pages inside it.
    !unsafe {
        VirtualAlloc(
            a as *const c_void,
            (e - a) as usize,
            MEM_COMMIT,
            PAGE_READWRITE,
        )
    }
    .is_null()
}

/// Release `[addr, addr + size)` back to reserved, no-access pages.
#[cfg(windows)]
#[no_mangle]
pub extern "C" fn acnh_platform_decommit(addr: u64, size: u64) {
    // SAFETY: the range is part of the caller's reservation.
    unsafe {
        VirtualFree(addr as *mut c_void, size as usize, MEM_DECOMMIT);
    }
}

// ---- threads and time --------------------------------------------------------------------------

#[cfg(windows)]
struct ThreadStart {
    // `C-unwind`, as on the Unix hosts: a C++ exception the start function lets out passes this frame (to the
    // unhandled-exception filter, which writes the CRASH report) instead of aborting here (issue #682).
    fn_: extern "C-unwind" fn(*mut c_void),
    arg: *mut c_void,
}

#[cfg(windows)]
unsafe extern "system-unwind" fn thread_entry(p: *mut c_void) -> u32 {
    // SAFETY: `p` came from `Box::into_raw` in `start_thread`; this thread takes that one box back and
    // frees it here, before the function runs (which may end the thread with `exit_thread`).
    let ThreadStart { fn_, arg } = *unsafe { Box::from_raw(p.cast::<ThreadStart>()) };
    fn_(arg);
    0
}

/// Start `fn(arg)` on a Win32 thread with `stack_size` bytes of reserved stack.
#[cfg(windows)]
#[no_mangle]
pub extern "C" fn acnh_platform_start_thread(
    fn_: extern "C-unwind" fn(*mut c_void),
    arg: *mut c_void,
    stack_size: usize,
) {
    let raw = Box::into_raw(Box::new(ThreadStart { fn_, arg })).cast::<c_void>();
    // SAFETY: `raw` is the boxed start struct; `thread_entry` matches the thread start routine, differing only in
    // that an unwind may leave it (the calling convention is the same), and an unwind that does leaves for the
    // OS's own thread start (the unhandled-exception filter), not for Rust.
    let h = unsafe {
        CreateThread(
            std::ptr::null(),
            stack_size,
            Some(std::mem::transmute::<
                unsafe extern "system-unwind" fn(*mut c_void) -> u32,
                unsafe extern "system" fn(*mut c_void) -> u32,
            >(thread_entry)),
            raw,
            STACK_SIZE_PARAM_IS_A_RESERVATION,
            std::ptr::null_mut(),
        )
    };
    if !h.is_null() {
        // SAFETY: `h` is the handle CreateThread just returned; the thread is detached.
        unsafe {
            CloseHandle(h);
        }
    } else {
        // SAFETY: the thread never started, so reclaiming the boxed start is sound.
        unsafe {
            drop(Box::from_raw(raw.cast::<ThreadStart>()));
        }
    }
}

#[cfg(windows)]
#[no_mangle]
pub extern "C" fn acnh_platform_exit_thread() -> ! {
    // SAFETY: `ExitThread` ends only the calling thread; 0 is the exit code.
    unsafe { ExitThread(0) }
}

#[cfg(windows)]
#[no_mangle]
pub extern "C" fn acnh_platform_exit_process(code: i32) -> ! {
    // SAFETY: `fflush(NULL)` flushes every open stream and `ExitProcess` ends the process at once.
    unsafe {
        fflush(std::ptr::null_mut());
        ExitProcess(code as u32)
    }
}

#[cfg(windows)]
thread_local! {
    static TIMER: Cell<HANDLE> = const { Cell::new(std::ptr::null_mut()) };
}

/// Sleep `ns`, with a per-thread high-resolution waitable timer above 600 µs and a spin at the end.
#[cfg(windows)]
#[no_mangle]
pub extern "C" fn acnh_platform_sleep_ns(ns: i64) {
    if ns <= 0 {
        return;
    }
    let end = acnh_platform_monotonic_ns().wrapping_add(ns as u64);
    if let Some(timer_ns) = sleep_timer_ns(ns) {
        let timer = TIMER.with(|slot| {
            let mut h = slot.get();
            if h.is_null() {
                // SAFETY: an unnamed, process-local timer; null attributes/name are allowed.
                h = unsafe {
                    CreateWaitableTimerExW(
                        std::ptr::null(),
                        std::ptr::null(),
                        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                        TIMER_ALL_ACCESS,
                    )
                };
                slot.set(h);
            }
            h
        });
        // Relative, in 100 ns units; negative means "from now".
        let due = -(timer_ns / 100);
        let armed = !timer.is_null()
            // SAFETY: `timer` is a live waitable timer and `due` is a valid relative due time.
            && unsafe {
                SetWaitableTimerEx(
                    timer,
                    &due,
                    0,
                    None,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                ) != 0
            };
        if armed {
            // SAFETY: the timer is live and was just armed; wait until it signals.
            unsafe {
                WaitForSingleObject(timer, INFINITE);
            }
        } else {
            // SAFETY: `Sleep` has no preconditions.
            unsafe {
                Sleep((timer_ns / 1_000_000) as u32);
            }
        }
    }
    while acnh_platform_monotonic_ns() < end {
        std::hint::spin_loop();
    }
}

#[cfg(windows)]
#[no_mangle]
pub extern "C" fn acnh_platform_yield() {
    // SAFETY: `SwitchToThread` has no preconditions.
    unsafe {
        SwitchToThread();
    }
}

/// # Safety
/// `name` must be null or point to a NUL-terminated C string.
#[cfg(windows)]
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_set_thread_name(name: *const c_char) {
    if name.is_null() {
        return;
    }
    // SAFETY: `name` is a NUL-terminated UTF-8 string per the caller contract.
    let n = unsafe { MultiByteToWideChar(CP_UTF8, 0, name.cast(), -1, std::ptr::null_mut(), 0) };
    if n <= 0 {
        return;
    }
    let mut wide = vec![0u16; n as usize];
    // SAFETY: `wide` has room for `n` UTF-16 units including the terminator.
    unsafe {
        MultiByteToWideChar(CP_UTF8, 0, name.cast(), -1, wide.as_mut_ptr(), n);
        SetThreadDescription(GetCurrentThread(), wide.as_ptr());
    }
}

#[cfg(windows)]
#[no_mangle]
pub extern "C" fn acnh_platform_current_thread_id() -> i64 {
    // SAFETY: `GetCurrentThreadId` has no preconditions.
    unsafe { GetCurrentThreadId() as i64 }
}

#[cfg(windows)]
#[no_mangle]
pub extern "C" fn acnh_platform_monotonic_ns() -> u64 {
    static FREQUENCY: OnceLock<i64> = OnceLock::new();
    let f = *FREQUENCY.get_or_init(|| {
        let mut f = 0i64;
        // SAFETY: a valid out-pointer; the frequency is fixed for the process.
        unsafe {
            QueryPerformanceFrequency(&mut f);
        }
        f
    });
    let mut counter = 0i64;
    // SAFETY: a valid out-pointer for the current counter value.
    unsafe {
        QueryPerformanceCounter(&mut counter);
    }
    counter_to_ns(counter, f)
}

// ---- files and output --------------------------------------------------------------------------

#[cfg(windows)]
unsafe fn wide_z(s: *const c_char) -> Option<Vec<u16>> {
    if s.is_null() {
        return None;
    }
    // SAFETY: `s` is a NUL-terminated string per the caller contract.
    let n = unsafe { MultiByteToWideChar(CP_UTF8, 0, s.cast(), -1, std::ptr::null_mut(), 0) };
    if n <= 0 {
        return None;
    }
    let mut wide = vec![0u16; n as usize];
    // SAFETY: `wide` has room for `n` UTF-16 units; `s` is NUL-terminated.
    unsafe {
        MultiByteToWideChar(CP_UTF8, 0, s.cast(), -1, wide.as_mut_ptr(), n);
    }
    Some(wide)
}

/// # Safety
/// `path` and `mode` must be null or point to NUL-terminated C strings.
#[cfg(windows)]
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_fopen_utf8(
    path: *const c_char,
    mode: *const c_char,
) -> *mut c_void {
    // SAFETY: both strings are NUL-terminated per the caller contract and become NUL-terminated
    // UTF-16 before `_wfopen` reads them.
    unsafe {
        let (Some(wpath), Some(wmode)) = (wide_z(path), wide_z(mode)) else {
            return std::ptr::null_mut();
        };
        _wfopen(wpath.as_ptr(), wmode.as_ptr())
    }
}

/// # Safety
/// `f` must be an open `FILE*`.
#[cfg(windows)]
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_ftell64(f: *mut c_void) -> i64 {
    // SAFETY: `f` is an open FILE per the caller contract.
    unsafe { _ftelli64(f) }
}

/// # Safety
/// `f` must be an open `FILE*`.
#[cfg(windows)]
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_fseek64(f: *mut c_void, off: i64, origin: i32) -> i32 {
    // SAFETY: `f` is an open FILE per the caller contract.
    unsafe { _fseeki64(f, off, origin) }
}

/// # Safety
/// `f` must be an open `FILE*` and `buf` valid for `size` writable bytes.
#[cfg(windows)]
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_read_at(
    f: *mut c_void,
    off: i64,
    buf: *mut c_void,
    size: u64,
) -> u64 {
    if f.is_null() {
        return 0;
    }
    // SAFETY: `f` is an open FILE and `buf` is valid for `size` bytes per the caller contract; the
    // lock makes the seek + read one step for this FILE.
    unsafe {
        _lock_file(f);
        _fseeki64_nolock(f, off, 0);
        let n = _fread_nolock(buf, 1, size as usize, f);
        _unlock_file(f);
        n as u64
    }
}

#[cfg(windows)]
#[no_mangle]
pub extern "C" fn acnh_platform_data_root(
    default_root: *const c_char,
    out: *mut c_char,
    cap: usize,
) -> usize {
    let default = crate::ffi::cstr_or_empty(default_root);
    let val = data_root_value(std::env::var("NX_DATA_ROOT").ok().as_deref(), default);
    super::copy_str_to_buf(&val, out, cap)
}

// ---- process tuning ----------------------------------------------------------------------------

/// 1 ms timer resolution for the game's own waits, and no EcoQoS power throttling when the window is
/// in the background or the laptop is on battery.
#[cfg(windows)]
#[no_mangle]
pub extern "C" fn acnh_platform_tune_process() {
    let state = power_throttling_state();
    let pt = PROCESS_POWER_THROTTLING_STATE {
        Version: state.version,
        ControlMask: state.control_mask,
        StateMask: state.state_mask,
    };
    // SAFETY: `timeBeginPeriod` takes a millisecond period; `pt` is a valid, correctly sized
    // PROCESS_POWER_THROTTLING_STATE and the pseudo-handle names this process.
    unsafe {
        timeBeginPeriod(1);
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&pt as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
}

// ---- the DXGI vblank wait ----------------------------------------------------------------------

// `windows-sys` has no DXGI bindings: the vtables below are declared by hand from `<dxgi.h>`.

/// `GUID`/`IID` from `<guiddef.h>`.
#[cfg(windows)]
/// cbindgen:ignore
#[repr(C)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

// `IID_IDXGIFactory1`: {770aae78-f26f-4dba-a829-253c83d1b387} (`<dxgi.h>`).
#[cfg(windows)]
const IID_IDXGIFACTORY1: Guid = Guid {
    data1: 0x770a_ae78,
    data2: 0xf26f,
    data3: 0x4dba,
    data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
};

/// `DXGI_ERROR_NOT_FOUND` from `<dxgi.h>` (an `HRESULT`).
#[cfg(windows)]
const DXGI_ERROR_NOT_FOUND: i32 = 0x887A_0002u32 as i32;

/// `DXGI_OUTPUT_DESC` from `<dxgi.h>`: `WCHAR DeviceName[32]`, `RECT DesktopCoordinates`,
/// `BOOL AttachedToDesktop`, `DXGI_MODE_ROTATION Rotation`, `HMONITOR Monitor`.
#[cfg(windows)]
/// cbindgen:ignore
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DxgiOutputDesc {
    pub device_name: [u16; 32],
    pub desktop_left: i32,
    pub desktop_top: i32,
    pub desktop_right: i32,
    pub desktop_bottom: i32,
    pub attached_to_desktop: i32,
    pub rotation: u32,
    pub monitor: HMONITOR,
}

// IDXGIFactory1Vtbl (`<dxgi.h>`), slots in vtable order:
// IUnknown: QueryInterface, AddRef, Release;
// IDXGIObject: SetPrivateData, SetPrivateDataInterface, GetPrivateData, GetParent;
// IDXGIFactory: EnumAdapters, MakeWindowAssociation, GetWindowAssociation, CreateSwapChain,
//               CreateSoftwareAdapter;
// IDXGIFactory1: EnumAdapters1, IsCurrent.
#[cfg(windows)]
/// cbindgen:ignore
#[repr(C)]
pub struct IDXGIFactory1Vtbl {
    pub query_interface:
        unsafe extern "system" fn(*mut IDXGIFactory1, *const Guid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "system" fn(*mut IDXGIFactory1) -> u32,
    pub release: unsafe extern "system" fn(*mut IDXGIFactory1) -> u32,
    pub set_private_data:
        unsafe extern "system" fn(*mut IDXGIFactory1, *const Guid, u32, *const c_void) -> i32,
    pub set_private_data_interface:
        unsafe extern "system" fn(*mut IDXGIFactory1, *const Guid, *const c_void) -> i32,
    pub get_private_data:
        unsafe extern "system" fn(*mut IDXGIFactory1, *const Guid, *mut u32, *mut c_void) -> i32,
    pub get_parent:
        unsafe extern "system" fn(*mut IDXGIFactory1, *const Guid, *mut *mut c_void) -> i32,
    pub enum_adapters: unsafe extern "system" fn(*mut IDXGIFactory1, u32, *mut *mut c_void) -> i32,
    pub make_window_association:
        unsafe extern "system" fn(*mut IDXGIFactory1, *mut c_void, u32) -> i32,
    pub get_window_association:
        unsafe extern "system" fn(*mut IDXGIFactory1, *mut *mut c_void) -> i32,
    pub create_swap_chain: unsafe extern "system" fn(
        *mut IDXGIFactory1,
        *mut c_void,
        *const c_void,
        *mut *mut c_void,
    ) -> i32,
    pub create_software_adapter:
        unsafe extern "system" fn(*mut IDXGIFactory1, *mut c_void, *mut *mut c_void) -> i32,
    enum_adapters1:
        unsafe extern "system" fn(*mut IDXGIFactory1, u32, *mut *mut IDXGIAdapter1) -> i32,
    pub is_current: unsafe extern "system" fn(*mut IDXGIFactory1) -> i32,
}

/// `IDXGIFactory1` from `<dxgi.h>` (an interface whose only layout is its vtable pointer).
#[cfg(windows)]
/// cbindgen:ignore
#[repr(C)]
pub struct IDXGIFactory1 {
    pub vtbl: *const IDXGIFactory1Vtbl,
}

// IDXGIAdapter1Vtbl (`<dxgi.h>`), slots in vtable order:
// IUnknown: QueryInterface, AddRef, Release;
// IDXGIObject: SetPrivateData, SetPrivateDataInterface, GetPrivateData, GetParent;
// IDXGIAdapter: EnumOutputs, GetDesc, CheckInterfaceSupport;
// IDXGIAdapter1: GetDesc1.
#[cfg(windows)]
/// cbindgen:ignore
#[repr(C)]
pub struct IDXGIAdapter1Vtbl {
    pub query_interface:
        unsafe extern "system" fn(*mut IDXGIAdapter1, *const Guid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "system" fn(*mut IDXGIAdapter1) -> u32,
    pub release: unsafe extern "system" fn(*mut IDXGIAdapter1) -> u32,
    pub set_private_data:
        unsafe extern "system" fn(*mut IDXGIAdapter1, *const Guid, u32, *const c_void) -> i32,
    pub set_private_data_interface:
        unsafe extern "system" fn(*mut IDXGIAdapter1, *const Guid, *const c_void) -> i32,
    pub get_private_data:
        unsafe extern "system" fn(*mut IDXGIAdapter1, *const Guid, *mut u32, *mut c_void) -> i32,
    pub get_parent:
        unsafe extern "system" fn(*mut IDXGIAdapter1, *const Guid, *mut *mut c_void) -> i32,
    pub enum_outputs:
        unsafe extern "system" fn(*mut IDXGIAdapter1, u32, *mut *mut IDXGIOutput) -> i32,
    pub get_desc: unsafe extern "system" fn(*mut IDXGIAdapter1, *mut c_void) -> i32,
    pub check_interface_support:
        unsafe extern "system" fn(*mut IDXGIAdapter1, *const u16, *mut i64) -> i32,
    get_desc1: unsafe extern "system" fn(*mut IDXGIAdapter1, *mut c_void) -> i32,
}

/// `IDXGIAdapter1` from `<dxgi.h>` (an interface whose only layout is its vtable pointer).
#[cfg(windows)]
/// cbindgen:ignore
#[repr(C)]
pub struct IDXGIAdapter1 {
    pub vtbl: *const IDXGIAdapter1Vtbl,
}

// IDXGIOutputVtbl (`<dxgi.h>`), slots in vtable order:
// IUnknown: QueryInterface, AddRef, Release;
// IDXGIObject: SetPrivateData, SetPrivateDataInterface, GetPrivateData, GetParent;
// IDXGIOutput: GetDesc, GetDisplayModeList, FindClosestMatchingMode, WaitForVBlank,
//              TakeOwnership, ReleaseOwnership, GetGammaControlCapabilities, SetGammaControl,
//              GetGammaControl, SetDisplaySurface, GetDisplaySurfaceData, GetFrameStatistics.
#[cfg(windows)]
/// cbindgen:ignore
#[repr(C)]
pub struct IDXGIOutputVtbl {
    pub query_interface:
        unsafe extern "system" fn(*mut IDXGIOutput, *const Guid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "system" fn(*mut IDXGIOutput) -> u32,
    pub release: unsafe extern "system" fn(*mut IDXGIOutput) -> u32,
    pub set_private_data:
        unsafe extern "system" fn(*mut IDXGIOutput, *const Guid, u32, *const c_void) -> i32,
    pub set_private_data_interface:
        unsafe extern "system" fn(*mut IDXGIOutput, *const Guid, *const c_void) -> i32,
    pub get_private_data:
        unsafe extern "system" fn(*mut IDXGIOutput, *const Guid, *mut u32, *mut c_void) -> i32,
    pub get_parent:
        unsafe extern "system" fn(*mut IDXGIOutput, *const Guid, *mut *mut c_void) -> i32,
    pub get_desc: unsafe extern "system" fn(*mut IDXGIOutput, *mut DxgiOutputDesc) -> i32,
    pub get_display_mode_list:
        unsafe extern "system" fn(*mut IDXGIOutput, u32, u32, *mut u32, *mut c_void) -> i32,
    pub find_closest_matching_mode:
        unsafe extern "system" fn(*mut IDXGIOutput, *const c_void, *mut c_void, *mut c_void) -> i32,
    pub wait_for_vblank: unsafe extern "system" fn(*mut IDXGIOutput) -> i32,
    pub take_ownership: unsafe extern "system" fn(*mut IDXGIOutput, *mut c_void, i32) -> i32,
    pub release_ownership: unsafe extern "system" fn(*mut IDXGIOutput),
    pub get_gamma_control_capabilities:
        unsafe extern "system" fn(*mut IDXGIOutput, *mut c_void) -> i32,
    pub set_gamma_control: unsafe extern "system" fn(*mut IDXGIOutput, *const c_void) -> i32,
    pub get_gamma_control: unsafe extern "system" fn(*mut IDXGIOutput, *mut c_void) -> i32,
    pub set_display_surface: unsafe extern "system" fn(*mut IDXGIOutput, *mut c_void) -> i32,
    pub get_display_surface_data: unsafe extern "system" fn(*mut IDXGIOutput, *mut c_void) -> i32,
    pub get_frame_statistics: unsafe extern "system" fn(*mut IDXGIOutput, *mut c_void) -> i32,
}

/// `IDXGIOutput` from `<dxgi.h>` (an interface whose only layout is its vtable pointer).
#[cfg(windows)]
/// cbindgen:ignore
#[repr(C)]
pub struct IDXGIOutput {
    vtbl: *const IDXGIOutputVtbl,
}

// `<dxgi.h>`: `HRESULT CreateDXGIFactory1(REFIID riid, void **ppFactory)`, in `dxgi.dll`.
#[cfg(windows)]
/// cbindgen:ignore
#[allow(unused_doc_comments)]
#[link(name = "dxgi")]
extern "system" {
    fn CreateDXGIFactory1(riid: *const Guid, factory: *mut *mut c_void) -> i32;
}

#[cfg(windows)]
#[derive(Clone, Copy)]
struct VblankState {
    factory: *mut IDXGIFactory1,
    output: *mut IDXGIOutput,
    monitor: HMONITOR,
    checked: u64,
    generation: u64,
}

// SAFETY: the raw COM pointers are only touched while `VBLANK`'s mutex is held; the wait is one
// render thread's and the pointers are not used from another thread.
#[cfg(windows)]
unsafe impl Send for VblankState {}

#[cfg(windows)]
static VBLANK: Mutex<VblankState> = Mutex::new(VblankState {
    factory: std::ptr::null_mut(),
    output: std::ptr::null_mut(),
    monitor: std::ptr::null_mut(),
    checked: 0,
    generation: 0,
});

/// Wait for the next vertical blank of the display that shows the window, through DXGI. Returns its
/// time (`monotonic_ns`), or 0 when there is no output to wait on.
#[cfg(windows)]
#[no_mangle]
pub extern "C" fn acnh_platform_wait_vblank() -> u64 {
    let mut state = VBLANK.lock_or_recover();
    let now = acnh_platform_monotonic_ns();
    let display_generation = crate::platform::sdl::acnh_platform_display_generation();
    if vblank_lookup_needed(
        !state.output.is_null(),
        now.wrapping_sub(state.checked),
        state.generation,
        display_generation,
    ) {
        state.checked = now;
        state.generation = display_generation;
        // SAFETY: every pointer is a live COM interface obtained below; each Release matches one
        // AddRef from the factory/adapter enumeration. The interfaces are used only under this mutex.
        unsafe {
            // SAFETY (`is_current`): `factory` is null or a live IDXGIFactory1 from CreateDXGIFactory1.
            let factory_current = if state.factory.is_null() {
                true
            } else if let Some(vtbl) = (*state.factory).vtbl.as_ref() {
                (vtbl.is_current)(state.factory) != 0
            } else {
                false
            };
            if !state.factory.is_null() && !factory_current {
                // Monitors changed: this factory still lists the earlier ones.
                if let Some(vtbl) = (*state.factory).vtbl.as_ref() {
                    (vtbl.release)(state.factory);
                }
                state.factory = std::ptr::null_mut();
                state.monitor = std::ptr::null_mut();
            }
            if state.factory.is_null() {
                let mut factory: *mut c_void = std::ptr::null_mut();
                if CreateDXGIFactory1(&IID_IDXGIFACTORY1, &mut factory) < 0 || factory.is_null() {
                    state.factory = std::ptr::null_mut();
                    return 0;
                }
                state.factory = factory.cast::<IDXGIFactory1>();
            }
            let Some(factory_vtbl) = (*state.factory).vtbl.as_ref() else {
                state.factory = std::ptr::null_mut();
                return 0;
            };
            let hwnd: HWND = crate::platform::sdl::acnh_platform_sdl_native_window();
            let monitor = if !hwnd.is_null() {
                MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY)
            } else {
                MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
            };
            if monitor != state.monitor || state.output.is_null() {
                let mut found: *mut IDXGIOutput = std::ptr::null_mut();
                let mut a = 0u32;
                while found.is_null() {
                    let mut adapter: *mut IDXGIAdapter1 = std::ptr::null_mut();
                    if (factory_vtbl.enum_adapters1)(state.factory, a, &mut adapter)
                        == DXGI_ERROR_NOT_FOUND
                        || adapter.is_null()
                    {
                        break;
                    }
                    if let Some(adapter_vtbl) = (*adapter).vtbl.as_ref() {
                        let mut k = 0u32;
                        while found.is_null() {
                            let mut output: *mut IDXGIOutput = std::ptr::null_mut();
                            if (adapter_vtbl.enum_outputs)(adapter, k, &mut output)
                                == DXGI_ERROR_NOT_FOUND
                                || output.is_null()
                            {
                                break;
                            }
                            if let Some(out_vtbl) = (*output).vtbl.as_ref() {
                                let mut desc = DxgiOutputDesc::default();
                                if (out_vtbl.get_desc)(output, &mut desc) >= 0
                                    && desc.monitor == monitor
                                {
                                    found = output;
                                } else {
                                    (out_vtbl.release)(output);
                                }
                            }
                            k += 1;
                        }
                        (adapter_vtbl.release)(adapter);
                    }
                    a += 1;
                }
                if !found.is_null() {
                    if !state.output.is_null() {
                        if let Some(old_vtbl) = (*state.output).vtbl.as_ref() {
                            (old_vtbl.release)(state.output);
                        }
                        // Seen here first: what was measured is another monitor's (services/fonts_vi.rs).
                        crate::platform::sdl::acnh_platform_display_changed();
                        state.generation = crate::platform::sdl::acnh_platform_display_generation();
                    }
                    state.output = found;
                    state.monitor = monitor;
                }
            }
            if state.output.is_null() {
                return 0;
            }
        }
    }
    // SAFETY: `output` is a live IDXGIOutput (the lookup above returns 0 when it is not).
    let wait_rc = unsafe {
        (*state.output)
            .vtbl
            .as_ref()
            .map_or(-1, |vtbl| (vtbl.wait_for_vblank)(state.output))
    };
    if wait_rc < 0 {
        // Gone: looked up again at the next call.
        // SAFETY: `output` is the live interface this call failed on.
        unsafe {
            if let Some(vtbl) = (*state.output).vtbl.as_ref() {
                (vtbl.release)(state.output);
            }
        }
        state.output = std::ptr::null_mut();
        return 0;
    }
    acnh_platform_monotonic_ns()
}

// ---- tests -------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_conversion_is_exact_and_overflow_safe() {
        assert_eq!(counter_to_ns(10_000_000, 10_000_000), 1_000_000_000);
        assert_eq!(counter_to_ns(0, 10_000_000), 0);
        assert_eq!(counter_to_ns(10_000_000, 10_000_000), 1_000_000_000);
        // A whole second later is exactly one second more: monotonic and exact.
        assert_eq!(
            counter_to_ns(20_000_000, 10_000_000),
            2 * counter_to_ns(10_000_000, 10_000_000)
        );
        // 10^16 counts at 10 MHz is 10^18 ns; the split keeps `counter * 1e9` from overflowing.
        assert_eq!(
            counter_to_ns(10_000_000_000_000_000, 10_000_000),
            1_000_000_000_000_000_000
        );
    }

    #[test]
    fn sleep_waits_with_the_timer_only_above_600_microseconds() {
        assert_eq!(sleep_timer_ns(1_000_000), Some(500_000));
        assert_eq!(sleep_timer_ns(600_001), Some(100_001));
        assert_eq!(sleep_timer_ns(600_000), None);
        assert_eq!(sleep_timer_ns(1), None);
        assert_eq!(sleep_timer_ns(0), None);
    }

    #[test]
    fn vblank_lookup_follows_time_generation_and_factory() {
        // Fresh output, same generation, under 2 s: no look-up.
        assert!(!vblank_lookup_needed(true, 0, 1, 1));
        assert!(!vblank_lookup_needed(true, 2_000_000_000, 1, 1));
        // Older than 2 s.
        assert!(vblank_lookup_needed(true, 2_000_000_001, 1, 1));
        // The window moved to another display, or its mode changed.
        assert!(vblank_lookup_needed(true, 0, 1, 2));
        // No output yet.
        assert!(vblank_lookup_needed(false, 0, 1, 1));
    }

    #[test]
    fn tune_process_asks_for_full_speed() {
        let state = power_throttling_state();
        assert_eq!(state.version, 1);
        assert_eq!(state.control_mask, 1 | 4);
        assert_eq!(state.state_mask, 0);
    }

    #[test]
    fn data_root_prefers_the_environment() {
        assert_eq!(data_root_value(Some("/srv/data"), "default"), "/srv/data");
        assert_eq!(data_root_value(None, "default"), "default");
        assert_eq!(data_root_value(Some(""), "default"), "");
    }

    #[test]
    fn a_panic_is_caught_with_its_message() {
        assert_eq!(catch_panic(|| 5), Ok(5));
        let r = std::panic::catch_unwind(|| {
            // The default hook would print to the test's stderr; the message is what matters.
            catch_panic(|| -> i32 { panic!("boom {}", 1) })
        });
        assert_eq!(r.unwrap(), Err("boom 1".to_string()));
        assert_eq!(
            catch_panic(|| -> i32 { panic!("plain") }),
            Err("plain".to_string())
        );
    }

    #[test]
    fn exe_va_moves_an_address_into_the_linker_space() {
        let base = 0x7FF6_0000_0000u64;
        assert_eq!(exe_va(base, base), 0x140000000);
        assert_eq!(exe_va(base + 0x1234, base), 0x140001234);
        // An address below the exe's base wraps, as the C++ unsigned subtraction did.
        assert_eq!(exe_va(base - 16, base), 0x140000000 - 16);
    }

    #[test]
    fn watch_hex_parses_like_strtoull() {
        assert_eq!(parse_hex("1f"), 0x1f);
        assert_eq!(parse_hex("0x1F"), 0x1f);
        assert_eq!(parse_hex("  0X2a  "), 0x2a);
        assert_eq!(parse_hex(""), 0);
        assert_eq!(parse_hex("nonsense"), 0);
        assert_eq!(parse_hex("1fzz"), 0x1f);
        assert_eq!(parse_hex("fffffffffffffffff"), u64::MAX);
    }

    #[test]
    fn crash_watch_and_throw_lines_keep_the_cpp_text() {
        assert_eq!(
            crash_line(0xC0000005, "acnh.exe+1234", 0xdead),
            "CRASH: exception c0000005 at acnh.exe+1234 (tools/symbolize.py for the exe), data address dead"
        );
        assert_eq!(
            watch_line(0x4000, 0x12345678, "acnh", 0x5678),
            "WATCH: 4000 written (now 12345678) at acnh.exe+5678 (tools/symbolize.py)"
        );
        assert_eq!(
            throw_stack_line(&[0x140001000, 0x140002000]),
            "C++ throw, host stack: 140001000 140002000"
        );
        assert_eq!(throw_stack_line(&[]), "C++ throw, host stack:");
    }
}
