//! The Linux and macOS player's `main` and crash handler, moved from the C++ host wrappers.
//!
//! Only the player build (the `acnh_sdl_host` SDL host, on Linux or macOS) has this module: `cargo
//! test` links its own `main`, and iOS keeps its C++ `main` in `platform_mac_wrapper.cpp`.

use std::ffi::{c_char, c_int, c_void};
#[cfg(target_os = "macos")]
use std::ffi::{CStr, CString};

use super::sdl;
use super::unix;

extern "C" {
    fn acnh_platform_host_config_apply() -> bool;
    fn acnh_platform_host_report_mode() -> bool;
    fn acnh_platform_host_load_game() -> bool;
    fn acnh_platform_host_after_sdl_start();
    #[cfg(target_os = "macos")]
    fn acnh_platform_host_main_thread_named();
    fn acnh_platform_host_start_memory_guard();
    fn acnh_platform_host_game_thread();
    fn acnh_platform_host_crash_dump(sig: c_int, pc: u64, data_addr: u64) -> bool;
}

#[cfg(target_os = "macos")]
extern "C" {
    fn SDL_GetBasePath() -> *const c_char;
}

/// The player's entry point: in the same order, what the Linux and macOS C++ `main`s did.
///
/// cbindgen:ignore
#[no_mangle]
pub extern "C" fn main(argc: c_int, argv: *const *const c_char) -> c_int {
    // acnh <game folder>: the prepared game folder (else NX_DATA_ROOT, else the setup's data folder)
    if argc > 1 {
        // SAFETY: the C `main` contract gives `argv` `argc` entries, and `argc > 1`.
        let root = unsafe { *argv.add(1) };
        if !root.is_null() {
            // SAFETY: `root` is the NUL-terminated `argv[1]`; setenv only reads both strings.
            unsafe {
                libc::setenv(c"NX_DATA_ROOT".as_ptr(), root, 1);
            }
        }
    }

    // SAFETY: config.ini -> NX_* defaults; the host only reads its own config.
    unsafe {
        acnh_platform_host_config_apply();
    }
    // SAFETY: reads the report mode set by the config.
    if unsafe { acnh_platform_host_report_mode() } {
        return 0;
    }

    #[cfg(target_os = "linux")]
    {
        // The crash handler runs on its own stack: a guest stack overflow would leave it none.
        let alt = Box::leak(vec![0u8; 1 << 20].into_boxed_slice());
        let ss = libc::stack_t {
            ss_sp: alt.as_mut_ptr().cast(),
            ss_size: alt.len(),
            ss_flags: 0,
        };
        // SAFETY: `ss` describes the leaked 1 MiB buffer, which lives for the process.
        unsafe {
            libc::sigaltstack(&ss, std::ptr::null_mut());
        }
    }

    // SAFETY: zeroed `sigaction` is a valid empty action before the handler and flags are set.
    let mut sa: libc::sigaction = unsafe { std::mem::zeroed() };
    sa.sa_sigaction = crash_handler as *const () as usize;
    sa.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
    for sig in [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE] {
        // SAFETY: `sa` is a valid action and the old action is not wanted.
        unsafe {
            libc::sigaction(sig, &sa, std::ptr::null_mut());
        }
    }

    #[cfg(target_os = "macos")]
    macos_environment();

    // The main thread's SDL_Init (the X11-first hint included on Linux) and its event loop live in Rust.
    if !sdl::acnh_platform_sdl_start() {
        return 1;
    }

    // SAFETY: the host starts the scripted test gamepad on the Mac and does nothing elsewhere.
    unsafe {
        acnh_platform_host_after_sdl_start();
    }

    // SAFETY: the host starts the memory guard before anything can grow.
    unsafe {
        acnh_platform_host_start_memory_guard();
    }

    // SAFETY: the host loads the game's code or explains why it cannot (with NX_GAME_DYNAMIC).
    if !unsafe { acnh_platform_host_load_game() } {
        return 1;
    }

    #[cfg(target_os = "macos")]
    unix::acnh_platform_thread_cpu_watch(); // NX_THREAD_CPU

    // The game on its own thread, with a big stack (recompiled calls nest deeply); the main thread keeps the event
    // loop.
    unix::acnh_platform_start_thread(run_game, std::ptr::null_mut(), 64 << 20);

    #[cfg(target_os = "macos")]
    {
        // SAFETY: names only the calling (main) thread; the string is NUL-terminated.
        unsafe {
            libc::pthread_setname_np(c"events".as_ptr());
        }
        // SAFETY: the host registers the main thread with the CPU profiler (NX_CPU_PROFILE).
        unsafe {
            acnh_platform_host_main_thread_named();
        }
    }

    sdl::acnh_platform_sdl_main_loop()
}

/// The game thread's start: boot, then end the process (as the C++ lambdas did).
extern "C" fn run_game(_arg: *mut c_void) {
    // SAFETY: the host boots the game and, when boot returns, ends the process from this thread.
    unsafe {
        acnh_platform_host_game_thread();
        unix::acnh_platform_exit_process(0);
    }
}

/// The Mac's MoltenVK settings and the release package's Vulkan loader and ICD lookup, before SDL loads them.
#[cfg(target_os = "macos")]
fn macos_environment() {
    // MoltenVK encodes the Metal commands of a vkQueueSubmit inside the call. Its own dispatch queue (=0) took ~2.4 ms
    // of encoding per frame off the replay thread, but crashed MoltenVK 1.4.2 within minutes at 60 fps (signal 11 in
    // MVKAttachmentDescription, the render pass of a vkCmdBeginRendering, on its encoding thread; 5 of 5 runs, none of
    // 2 synchronous; the image views it named were all alive). Set before the Vulkan library loads; an
    // MVK_CONFIG_SYNCHRONOUS_QUEUE_SUBMITS in the environment wins.
    setenv_no_overwrite("MVK_CONFIG_SYNCHRONOUS_QUEUE_SUBMITS", "1");
    // Descriptor sets as Metal argument buffers (MoltenVK's default) cost the replay ~2.5 ms a frame at ~4000 sets a
    // frame: walking about the island's north at 60 fps on an M1 Air, replay 12.5 -> 10.1 ms and 56-59 -> 60 fps,
    // the picture the same (island, inventory, phone, map). Off; an MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS set wins.
    setenv_no_overwrite("MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS", "0");

    // A release package: the Vulkan loader and MoltenVK beside the player, before any installed ones. A
    // VK_DRIVER_FILES or SDL_VULKAN_LIBRARY in the environment wins.
    // SAFETY: SDL_GetBasePath reads SDL's own process state and returns a pointer it owns.
    let base = unsafe { SDL_GetBasePath() };
    if base.is_null() {
        return;
    }
    // SAFETY: SDL_GetBasePath returns a NUL-terminated string.
    let base = unsafe { CStr::from_ptr(base) }.to_string_lossy();
    // Inside ACNHRecomp.app the libraries are in Contents/MacOS with the player, the ICD file in Contents/Resources
    // (SDL's base there); in a plain folder both are beside the player. ACNH-Universal.app (the one contained app,
    // crates/core/src/assemble.rs) keeps them in Contents/Frameworks.
    let (loader, icd) = unix::macos_vulkan_paths(&base, file_readable);
    if file_readable(&loader) && file_readable(&icd) {
        setenv_no_overwrite("SDL_VULKAN_LIBRARY", &loader);
        setenv_no_overwrite("VK_DRIVER_FILES", &icd);
    }
}

#[cfg(target_os = "macos")]
fn file_readable(path: &str) -> bool {
    let Ok(path) = CString::new(path) else {
        return false;
    };
    // SAFETY: `path` is NUL-terminated and R_OK only checks access.
    unsafe { libc::access(path.as_ptr(), libc::R_OK) == 0 }
}

#[cfg(target_os = "macos")]
fn setenv_no_overwrite(key: &str, value: &str) {
    let (Ok(key), Ok(value)) = (CString::new(key), CString::new(value)) else {
        return;
    };
    // SAFETY: both strings are NUL-terminated; setenv only reads them (0 keeps an existing value).
    unsafe {
        libc::setenv(key.as_ptr(), value.as_ptr(), 0);
    }
}

// ---- crash handler -----------------------------------------------------------------------------

extern "C" fn crash_handler(sig: c_int, info: *mut libc::siginfo_t, uc: *mut c_void) {
    // SAFETY: the signal handler gets the ucontext for the faulting thread.
    let pc = unsafe { signal_pc(uc) };
    // SAFETY: `info` is the siginfo_t the kernel passed for this signal.
    let data_addr = unsafe { (*info).si_addr() } as usize as u64;
    // SAFETY: the dump only reads the guest CPU and the host maps; the write-watch path may consume the fault.
    if unsafe { acnh_platform_host_crash_dump(sig, pc, data_addr) } {
        return; // a write-watch fault, handled
    }
    // SAFETY: restore the default action and re-raise so the process dies as the signal intends.
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
unsafe fn signal_pc(uc: *mut c_void) -> u64 {
    // SAFETY: the kernel passes a ucontext_t whose gregs hold REG_RIP.
    let uc = unsafe { &*uc.cast::<libc::ucontext_t>() };
    uc.uc_mcontext.gregs[libc::REG_RIP as usize] as u64
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
unsafe fn signal_pc(uc: *mut c_void) -> u64 {
    // SAFETY: the kernel passes a ucontext_t whose mcontext holds the pc.
    let uc = unsafe { &*uc.cast::<libc::ucontext_t>() };
    uc.uc_mcontext.pc
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
unsafe fn signal_pc(uc: *mut c_void) -> u64 {
    // SAFETY: the kernel passes a Darwin ucontext_t; `uc_mcontext` points at its mcontext.
    let uc = unsafe { &*uc.cast::<MacUContext>() };
    let mcontext = uc.uc_mcontext;
    // SAFETY: `mcontext` is the live mcontext the kernel built for this signal.
    unsafe { (*mcontext).ss.pc }
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
unsafe fn signal_pc(uc: *mut c_void) -> u64 {
    // SAFETY: the kernel passes a Darwin ucontext_t; `uc_mcontext` points at its mcontext.
    let uc = unsafe { &*uc.cast::<MacUContext>() };
    let mcontext = uc.uc_mcontext;
    // SAFETY: `mcontext` is the live mcontext the kernel built for this signal.
    unsafe { (*mcontext).ss.rip }
}

// Darwin's ucontext_t/mcontext_t: libc 0.2.191 does not expose them for Apple, so the fields the
// handler reads are declared here with their C layout.
#[cfg(target_os = "macos")]
#[allow(dead_code)]
#[repr(C)]
struct MacUContext {
    uc_onstack: c_int,
    uc_sigmask: libc::sigset_t,
    uc_stack: libc::stack_t,
    uc_link: *mut c_void,
    uc_mcsize: usize,
    uc_mcontext: *mut MacMContext,
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[allow(dead_code)]
#[repr(C)]
struct MacMContext {
    _es: [u64; 2],
    ss: MacArmThreadState,
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[allow(dead_code)]
#[repr(C)]
struct MacArmThreadState {
    _x: [u64; 29],
    _fp: u64,
    _lr: u64,
    _sp: u64,
    pc: u64,
    _cpsr: u32,
    _pad: u32,
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
#[allow(dead_code)]
#[repr(C)]
struct MacMContext {
    _es: [u64; 2],
    ss: MacX86ThreadState,
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
#[allow(dead_code)]
#[repr(C)]
struct MacX86ThreadState {
    _prefix: [u64; 16],
    rip: u64,
    _rest: [u64; 4],
}
