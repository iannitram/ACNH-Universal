//! The Windows player's `main`, crash handler and hardware watchpoints, moved from the former
//! `runtime/src/platform_win_wrapper.cpp` (issue #657).
//!
//! Only the player build (the `acnh_sdl_host` SDL host, on Windows) has this module: `cargo test`
//! links its own `main`, and the Linux, macOS and iOS twin is `unix_main.rs`.
//!
//! The C++ the entry point must call (`nx::boot`, the guest dump, config and logging) is in
//! `runtime/src/platform_win_host.cpp`, behind the `acnh_platform_host_*` functions called here.

use std::ffi::{c_char, c_int, c_void, CString};
use std::io::Write;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};

use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, GetThreadContext, RtlCaptureStackBackTrace,
    RtlLookupFunctionEntry, RtlVirtualUnwind, SetThreadContext, SetUnhandledExceptionFilter,
    CONTEXT, CONTEXT_DEBUG_REGISTERS_AMD64, EXCEPTION_CONTINUE_EXECUTION,
    EXCEPTION_CONTINUE_SEARCH, EXCEPTION_EXECUTE_HANDLER, EXCEPTION_POINTERS, UNW_FLAG_NHANDLER,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameA, GetModuleHandleExW, GetModuleHandleW,
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows_sys::Win32::System::Threading::GetCurrentThread;

use super::sdl;
use super::windows;

// The exception codes the C++ compared against (`<winnt.h>` and the MSVC C++ throw code).
const EXCEPTION_SINGLE_STEP: u32 = 0x8000_0004;
const CPP_THROW: u32 = 0xE06D_7363;
// `MAX_PATH` from `<windows.h>`.
const MAX_PATH: usize = 260;

// The C++ hooks (`platform_win_host.cpp`) and the CRT's `fflush`; none of it belongs in the cbindgen
// header (`fflush` would clash with `<stdio.h>`).
/// cbindgen:ignore
#[allow(unused_doc_comments)]
extern "C" {
    fn acnh_platform_host_config_apply() -> bool;
    fn acnh_platform_host_report_mode() -> bool;
    fn acnh_platform_host_load_game() -> bool;
    fn acnh_platform_host_start_memory_guard();
    fn acnh_platform_host_dump_guest();
    fn acnh_platform_host_log_recent_files();
    fn acnh_platform_host_watch_value(addr: u64) -> u64;
    fn acnh_platform_host_game_id(out: *mut c_char, cap: usize) -> usize;
    fn acnh_platform_host_register_app();
    fn acnh_platform_host_log(line: *const c_char);
    // `<stdio.h>`: flushing every open stream at the end of the crash report.
    fn fflush(stream: *mut c_void) -> i32;
}

/// cbindgen:ignore
#[allow(unused_doc_comments)]
extern "C-unwind" {
    // `C-unwind`: a C++ exception the host's `game_thread` does not catch must reach the
    // unhandled-exception filter, which writes the CRASH report (issue #696).
    fn acnh_platform_host_game_thread();
}

thread_local! {
    // `throw_tracer` is running on this thread (its re-entry guard).
    static IN_TRACER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

static WATCH: AtomicU64 = AtomicU64::new(0);
static WATCH_HITS: AtomicI32 = AtomicI32::new(0);

fn log(line: &str) {
    if let Ok(c) = CString::new(line.replace('\0', " ")) {
        // SAFETY: `c` is a NUL-terminated string and the host only reads it.
        unsafe { acnh_platform_host_log(c.as_ptr()) };
    }
}

// Runs an entry point's body so a panic cannot leave it (the function cannot unwind, #682): the panic
// goes to stderr (where `nx::log` writes) and the entry point returns `fallback`.
fn guarded<T>(what: &str, fallback: T, f: impl FnOnce() -> T) -> T {
    match windows::catch_panic(f) {
        Ok(v) => v,
        Err(msg) => {
            let _ = writeln!(std::io::stderr(), "panic in {what}: {msg}");
            fallback
        }
    }
}

fn game_id() -> String {
    let mut cap = 64usize;
    loop {
        let mut buf = vec![0u8; cap];
        // SAFETY: `buf` is writable for `cap` bytes.
        let n = unsafe { acnh_platform_host_game_id(buf.as_mut_ptr().cast(), cap) };
        if n < cap {
            buf.truncate(n);
            return String::from_utf8_lossy(&buf).into_owned();
        }
        cap = n + 1;
    }
}

fn exe_base() -> u64 {
    // SAFETY: a null module name asks for the calling process's own module.
    unsafe { GetModuleHandleW(std::ptr::null()) as u64 }
}

// "<module>+<offset>" for a host code address; our own exe as the linker's VA (tools/symbolize.py
// reads the map).
fn host_where(pc: u64) -> String {
    let mut module = std::ptr::null_mut();
    // SAFETY: `pc` is a code address; FROM_ADDRESS asks for the module that holds it and
    // UNCHANGED_REFCOUNT keeps it alive for the process.
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            pc as *const u16,
            &mut module,
        )
    };
    if ok == 0 {
        return "?".to_string();
    }
    // SAFETY: the same null-name call as `exe_base`.
    if module == unsafe { GetModuleHandleW(std::ptr::null()) } {
        return format!("{}.exe+{:x}", game_id(), windows::exe_va(pc, exe_base()));
    }
    let mut path = [0u8; MAX_PATH];
    // SAFETY: `path` is writable for its whole length and `module` is a live module handle.
    let n = unsafe { GetModuleFileNameA(module, path.as_mut_ptr(), MAX_PATH as u32) } as usize;
    if n == 0 {
        // The C++ kept its "?" default when the call failed.
        path[0] = b'?';
    }
    let path = &path[..n.clamp(1, MAX_PATH)];
    let name = path
        .iter()
        .rposition(|&b| b == b'\\' || b == b'/')
        .map(|i| &path[i + 1..])
        .unwrap_or(path);
    format!("{}+{:x}", String::from_utf8_lossy(name), pc - module as u64)
}

// The host call stack at the fault, unwound from its context with the x64 unwind tables.
fn host_backtrace(at: &CONTEXT) {
    let mut c = *at;
    for k in 0..16 {
        if c.Rip == 0 {
            break;
        }
        log(&format!("  host #{:<2} {}", k, host_where(c.Rip)));
        let mut base = 0u64;
        // SAFETY: `c.Rip` is a code address; a null image base out-pointer and history table are
        // allowed.
        let f = unsafe { RtlLookupFunctionEntry(c.Rip, &mut base, std::ptr::null_mut()) };
        if f.is_null() {
            // A leaf function: the return address is at rsp.
            // SAFETY: the faulting context's rsp points at the live x64 stack.
            c.Rip = unsafe { *(c.Rsp as *const u64) };
            c.Rsp += 8;
            continue;
        }
        let mut handler_data: *mut c_void = std::ptr::null_mut();
        let mut frame = 0u64;
        // SAFETY: `f` is the runtime function entry for `c.Rip`; `c` is the live context to unwind one
        // frame.
        unsafe {
            RtlVirtualUnwind(
                UNW_FLAG_NHANDLER,
                base,
                c.Rip,
                f,
                &mut c,
                &mut handler_data,
                &mut frame,
                std::ptr::null_mut(),
            );
        }
    }
}

fn arm_watch() {
    let watch = WATCH.load(Ordering::Relaxed);
    if watch == 0 {
        return;
    }
    let mut ctx = CONTEXT {
        ContextFlags: CONTEXT_DEBUG_REGISTERS_AMD64,
        ..Default::default()
    };
    // SAFETY: the pseudo-handle names the calling (game) thread and `ctx` is a live CONTEXT.
    unsafe {
        if GetThreadContext(GetCurrentThread(), &mut ctx) == 0 {
            return;
        }
        ctx.Dr0 = watch;
        ctx.Dr7 = (1 << 0) | (1 << 16) | (3 << 18); // L0, R/W0 = write, LEN0 = 8 bytes
        SetThreadContext(GetCurrentThread(), &ctx);
    }
}

// NX_WATCH=<hex address>: hardware write watchpoint (DR0, 8 bytes) on the game's thread; each write
// (up to 30) logs the host module/offset and the guest context.
unsafe extern "system" fn watch_handler(e: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: `e` is the kernel's pointer, passed on unchanged.
    guarded("watch_handler", EXCEPTION_CONTINUE_SEARCH, || unsafe {
        watch_handler_body(e)
    })
}

unsafe fn watch_handler_body(e: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the kernel passes a live EXCEPTION_POINTERS for this exception.
    let r = unsafe { (*e).ExceptionRecord };
    if r.is_null() {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    // SAFETY: `r` is the live exception record for this fault.
    if unsafe { (*r).ExceptionCode as u32 } != EXCEPTION_SINGLE_STEP
        || WATCH.load(Ordering::Relaxed) == 0
    {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let watch = WATCH.load(Ordering::Relaxed);
    // SAFETY: the host reads the watched guest bytes with `nx::ld`.
    let value = unsafe { acnh_platform_host_watch_value(watch) };
    // SAFETY: `r` is the live exception record of this fault.
    let at = unsafe { (*r).ExceptionAddress as u64 };
    log(&windows::watch_line(
        watch,
        value,
        &game_id(),
        windows::exe_va(at, exe_base()),
    ));
    // SAFETY: the host logs the guest registers and backtrace of the current CPU.
    unsafe { acnh_platform_host_dump_guest() };
    let hits = WATCH_HITS.fetch_add(1, Ordering::Relaxed) + 1;
    if hits >= 30 {
        // SAFETY: the context record is the live one the kernel gave for this fault.
        unsafe { (*(*e).ContextRecord).Dr7 = 0 };
    }
    EXCEPTION_CONTINUE_EXECUTION
}

// NX_THROW_TRACE=1: log the host call stack of every C++ throw that is not a guest longjmp (first
// chance).
unsafe extern "system" fn throw_tracer(e: *mut EXCEPTION_POINTERS) -> i32 {
    // The tracer's own work (the log, a panic's unwind) may raise a C++ throw on this thread, which would
    // come back here: one pass per thread at a time.
    if IN_TRACER.replace(true) {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    // SAFETY: `e` is the kernel's pointer, passed on unchanged.
    let r = guarded("throw_tracer", EXCEPTION_CONTINUE_SEARCH, || unsafe {
        throw_tracer_body(e)
    });
    IN_TRACER.set(false);
    r
}

unsafe fn throw_tracer_body(e: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the kernel passes a live EXCEPTION_POINTERS for this exception.
    let r = unsafe { (*e).ExceptionRecord };
    if r.is_null() {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    // SAFETY: `r` is the live exception record for this fault.
    if unsafe { (*r).ExceptionCode as u32 } != CPP_THROW {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let mut frames = [std::ptr::null_mut::<c_void>(); 24];
    // SAFETY: `frames` has room for 24 entries and the hash out-pointer is optional.
    let n = unsafe { RtlCaptureStackBackTrace(0, 24, frames.as_mut_ptr(), std::ptr::null_mut()) }
        as usize;
    let base = exe_base();
    let offsets: Vec<u64> = frames[..n]
        .iter()
        .map(|&f| windows::exe_va(f as u64, base))
        .collect();
    log(&windows::throw_stack_line(&offsets));
    EXCEPTION_CONTINUE_SEARCH
}

unsafe extern "system" fn crash_handler(e: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: `e` is the kernel's pointer, passed on unchanged.
    guarded("crash_handler", EXCEPTION_EXECUTE_HANDLER, || unsafe {
        crash_handler_body(e)
    })
}

unsafe fn crash_handler_body(e: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the kernel passes a live EXCEPTION_POINTERS for this fault.
    let (r, ctx) = unsafe { ((*e).ExceptionRecord, (*e).ContextRecord) };
    // SAFETY: `r` is the live exception record for this fault.
    let (code, at, info) = unsafe {
        (
            (*r).ExceptionCode as u32,
            (*r).ExceptionAddress as u64,
            if (*r).NumberParameters > 1 {
                (*r).ExceptionInformation[1] as u64
            } else {
                0
            },
        )
    };
    log(&windows::crash_line(code, &host_where(at), info));
    // SAFETY: `ctx` is the live fault context.
    host_backtrace(unsafe { &*ctx });
    // SAFETY: the host logs the guest registers and backtrace of the current CPU.
    unsafe { acnh_platform_host_dump_guest() };
    // SAFETY: the host writes the recent-file lines of the report.
    unsafe { acnh_platform_host_log_recent_files() };
    // SAFETY: `fflush(NULL)` flushes every open stream.
    unsafe { fflush(std::ptr::null_mut()) };
    EXCEPTION_EXECUTE_HANDLER
}

fn game_thread() {
    // SAFETY: names the calling (game) thread; the string is NUL-terminated.
    unsafe { windows::acnh_platform_set_thread_name(c"game".as_ptr()) };
    arm_watch();
    // SAFETY: the host boots the game, turning a LongJmp or a host exception into a fatal line.
    unsafe { acnh_platform_host_game_thread() };
}

extern "C-unwind" fn run_game(_arg: *mut c_void) {
    // Not guarded: an escaping foreign exception or panic unwinds out of here to the OS.
    game_thread();
    // SAFETY: after `nx::boot` returns the process ends from this thread, as the C++ lambda did.
    windows::acnh_platform_exit_process(0);
}

/// The player's entry point: in the same order, what the Windows C++ `main` did.
///
/// cbindgen:ignore
#[no_mangle]
pub extern "C" fn main() -> c_int {
    // Stays guarded: #692's NX_HOST_GUARD_CATCH design catches panics at the entry points.
    guarded("main", 1, player_main)
}

fn player_main() -> c_int {
    // SAFETY: config.ini -> NX_* defaults; the host only reads its own config.
    unsafe { acnh_platform_host_config_apply() };
    // SAFETY: reads the report mode set by the config.
    if unsafe { acnh_platform_host_report_mode() } {
        return 0;
    }
    // SAFETY: the handler matches the top-level filter's signature and lives for the process.
    unsafe { SetUnhandledExceptionFilter(Some(crash_handler)) };
    if std::env::var("NX_THROW_TRACE")
        .map(|v| v.starts_with('1'))
        .unwrap_or(false)
    {
        // SAFETY: the tracer matches the vectored handler's signature and lives for the process.
        unsafe { AddVectoredExceptionHandler(1, Some(throw_tracer)) };
    }
    if let Ok(w) = std::env::var("NX_WATCH") {
        let watch = windows::parse_hex(&w);
        WATCH.store(watch, Ordering::Relaxed);
        // SAFETY: the watch handler matches the vectored handler's signature and lives for the process.
        unsafe { AddVectoredExceptionHandler(1, Some(watch_handler)) };
        log(&format!("watching writes to {watch:x}"));
    }
    windows::acnh_platform_tune_process();

    // The window class stays "<game title>Recomp": tools/capture.ps1 finds the window by it.
    // SAFETY: the host registers SDL's own window class with the game's title and process instance.
    unsafe { acnh_platform_host_register_app() };
    if !sdl::acnh_platform_sdl_start() {
        return 1;
    }

    // SAFETY: the host starts the memory guard before anything can grow.
    unsafe { acnh_platform_host_start_memory_guard() };
    // SAFETY: the host loads the game's code or explains why it cannot (with NX_GAME_DYNAMIC).
    if !unsafe { acnh_platform_host_load_game() } {
        return 1;
    }

    // The game on its own thread, with a big stack (recompiled calls nest deeply); the main thread
    // keeps the event loop.
    windows::acnh_platform_start_thread(run_game, std::ptr::null_mut(), 64 << 20);

    sdl::acnh_platform_sdl_main_loop()
}
