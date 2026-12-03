//! The Linux, macOS and iOS player's entry point and crash handler, moved from the C++ host
//! wrappers.
//!
//! Only the player build (the `acnh_sdl_host` SDL host, on Linux, macOS or iOS) has this module:
//! `cargo test` links its own `main`. On the iPad SDL's UIKit `main` (`SDL_main.h` in
//! `platform_unix_host.cpp`) runs the player as `SDL_main`.

#[cfg(any(target_os = "macos", target_os = "ios"))]
use std::ffi::CStr;
#[cfg(any(target_os = "macos", target_os = "ios"))]
use std::ffi::CString;
use std::ffi::{c_char, c_int, c_void};

use super::sdl;
use super::unix;

extern "C" {
    fn acnh_platform_host_config_apply() -> bool;
    fn acnh_platform_host_report_mode() -> bool;
    fn acnh_platform_host_load_game() -> bool;
    fn acnh_platform_host_after_sdl_start();
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn acnh_platform_host_main_thread_named();
    fn acnh_platform_host_start_memory_guard();
    fn acnh_platform_host_crash_dump(sig: c_int, pc: u64, data_addr: u64) -> bool;
}

extern "C-unwind" {
    // `C-unwind`: on glibc a guest ExitThread on the game thread is a forced unwind (`pthread_exit`) out of this
    // call into `run_game` (issue #682). The C++ catches every exception it throws itself.
    fn acnh_platform_host_game_thread();
}

#[cfg(target_os = "ios")]
extern "C" {
    fn acnh_platform_host_fatal(text: *const c_char) -> !;
    fn acnh_platform_host_game_root(out: *mut c_char, cap: usize) -> usize;
    fn nx_appgame_first_start() -> bool;
    fn nx_appgame_game_matches() -> bool;
    fn nx_appgame_game_dir() -> *const c_char;
}

#[cfg(target_os = "macos")]
extern "C" {
    fn SDL_GetBasePath() -> *const c_char;
}

/// Linux and macOS: the process entry point.
///
/// cbindgen:ignore
#[cfg(not(target_os = "ios"))]
#[no_mangle]
pub extern "C" fn main(argc: c_int, argv: *const *const c_char) -> c_int {
    player_main(argc, argv)
}

/// iOS: SDL's UIKit `main` (`SDL_main.h`) calls this.
///
/// cbindgen:ignore
#[cfg(target_os = "ios")]
#[no_mangle]
pub extern "C" fn SDL_main(argc: c_int, argv: *const *const c_char) -> c_int {
    player_main(argc, argv)
}

/// The player's entry point: in the same order, what the C++ `main`s did.
fn player_main(argc: c_int, argv: *const *const c_char) -> c_int {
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

    // SideStore starts the iPad app with no environment and no arguments: the writable data root is
    // the app's Documents folder, and the log goes with the saves (visible in the Files app).
    #[cfg(target_os = "ios")]
    ios_environment();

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

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    unix::acnh_platform_thread_cpu_watch(); // NX_THREAD_CPU

    // The iPad's lifecycle: the watch runs on the main thread and pushes the island when the app
    // leaves the screen, marks it playing again when it returns, and pushes on termination. Added
    // before the game's thread starts, as the C++ did.
    #[cfg(target_os = "ios")]
    // SAFETY: SDL keeps the filter and its userdata for the process; the watch only reads the
    // environment and calls the relay.
    unsafe {
        sdl::sys::SDL_AddEventWatch(background_watch, std::ptr::null_mut());
    }

    // The game on its own thread, with a big stack (recompiled calls nest deeply); the main thread keeps the event
    // loop.
    unix::acnh_platform_start_thread(run_game, std::ptr::null_mut(), 64 << 20);

    #[cfg(any(target_os = "macos", target_os = "ios"))]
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
extern "C-unwind" fn run_game(_arg: *mut c_void) {
    #[cfg(target_os = "ios")]
    {
        // The iPad's pre-boot steps are Rust (the download check and the relay's pull); the boot
        // itself stays C++ for its try/catch.
        ios_open_game();
        // SAFETY: the host boots the game inside its C++ try/catch.
        unsafe {
            acnh_platform_host_game_thread();
        }
        // The final push, on the game's thread, before the process ends.
        if let Ok(root) = std::env::var("NX_DATA_ROOT") {
            if let Ok(root) = CString::new(root) {
                crate::relay::ios::acnh_relay_after_game(root.as_ptr());
            }
        }
        unix::acnh_platform_exit_process(0);
    }
    #[cfg(not(target_os = "ios"))]
    {
        // SAFETY: the host boots the game and, when boot returns, ends the process from this thread.
        unsafe {
            acnh_platform_host_game_thread();
            unix::acnh_platform_exit_process(0);
        }
    }
}

/// The iPad's `NX_DATA_ROOT` and `NX_LOG`, set before the config is read. `mkdir` is the C one: the
/// folder must exist for the player's `fopen` log.
#[cfg(target_os = "ios")]
fn ios_environment() {
    let unix::IosEnv {
        data_root,
        log,
        logs_dir,
    } = unix::ios_environment_plan(
        std::env::var("NX_DATA_ROOT").ok().as_deref(),
        std::env::var("NX_LOG").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    );
    if let Some(root) = data_root {
        setenv_no_overwrite("NX_DATA_ROOT", &root);
    }
    if let Some(dir) = logs_dir {
        if let Ok(dir) = CString::new(dir) {
            // SAFETY: `dir` is a NUL-terminated path; 0755 is the mode. A failure (the folder
            // existing) is left for the log open to report.
            unsafe {
                libc::mkdir(dir.as_ptr(), 0o755);
            }
        }
    }
    if let Some(log) = log {
        setenv_no_overwrite("NX_LOG", &log);
    }
}

/// The iPad's game was missing, or the downloaded game is of another build or runtime than this
/// app's (the app was updated; `Library/Application Support/game` outlives that): offer the
/// download, then the relay's pull, before the boot.
#[cfg(target_os = "ios")]
fn ios_open_game() {
    let root = host_game_root();
    let missing = !std::path::Path::new(&format!("{root}/analysis/main.bin")).is_file();
    let mismatched = if missing {
        false
    } else {
        // SAFETY: `nx_appgame_game_dir` returns a NUL-terminated path it owns.
        let downloaded = unsafe { CStr::from_ptr(nx_appgame_game_dir()) }.to_string_lossy();
        // SAFETY: plain calls; the download state is the app's own.
        root == downloaded && !unsafe { nx_appgame_game_matches() }
    };
    if missing || mismatched {
        // SAFETY: `nx_appgame_first_start` blocks until the game is installed or the person said
        // Not now.
        let installed = unsafe { nx_appgame_first_start() };
        // Not now, or the download failed: say so in plain words here, before the save-sync prompts
        // and the loader's developer message (it names a tool). The next launch offers again.
        if !installed {
            let message = if mismatched {
                c"the downloaded game is for another version of this app: open the app again to download the matching one"
            } else {
                c"the game is not downloaded yet: open the app again to download it"
            };
            // SAFETY: a fixed NUL-terminated message; the host's fatal ends the process.
            unsafe {
                acnh_platform_host_fatal(message.as_ptr());
            }
        }
    }
    // On this thread, so the main thread keeps the run loop the prompts need. Returns when the
    // game may boot.
    if let Ok(root) = std::env::var("NX_DATA_ROOT") {
        if let Ok(root) = CString::new(root) {
            crate::relay::ios::acnh_relay_before_game(root.as_ptr());
        }
    }
}

/// The iPad's `game_root()`, from the shared C++ (`choose_game_root`, with the downloaded game).
#[cfg(target_os = "ios")]
fn host_game_root() -> String {
    let mut buf = vec![0u8; 512];
    // SAFETY: the host writes at most `cap` bytes and returns the full length.
    let n = unsafe { acnh_platform_host_game_root(buf.as_mut_ptr().cast(), buf.len()) };
    if n >= buf.len() {
        buf.resize(n + 1, 0);
        // SAFETY: as above, with the buffer now large enough.
        let n = unsafe { acnh_platform_host_game_root(buf.as_mut_ptr().cast(), buf.len()) };
        let n = n.min(buf.len().saturating_sub(1));
        return String::from_utf8_lossy(&buf[..n]).into_owned();
    }
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

/// The iPad's lifecycle watch (`SDL_AddEventWatch`): push on the background, mark playing again on
/// the return, push on termination. Runs on the main thread, which keeps its run loop.
#[cfg(target_os = "ios")]
extern "C" fn background_watch(_userdata: *mut c_void, event: *mut sdl::sys::SdlEvent) -> bool {
    // SAFETY: SDL passes a valid event to an event watch.
    let kind = unsafe { (*event).type_ };
    if let Ok(root) = std::env::var("NX_DATA_ROOT") {
        if let Ok(root) = CString::new(root) {
            match kind {
                sdl::sys::SDL_EVENT_DID_ENTER_BACKGROUND => {
                    crate::relay::ios::acnh_relay_background(root.as_ptr())
                }
                sdl::sys::SDL_EVENT_WILL_ENTER_FOREGROUND => {
                    crate::relay::ios::acnh_relay_foreground(root.as_ptr())
                }
                sdl::sys::SDL_EVENT_TERMINATING => {
                    crate::relay::ios::acnh_relay_terminate(root.as_ptr())
                }
                _ => {}
            }
        }
    }
    true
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

#[cfg(any(target_os = "macos", target_os = "ios"))]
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

#[cfg(all(any(target_os = "macos", target_os = "ios"), target_arch = "aarch64"))]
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
#[cfg(any(target_os = "macos", target_os = "ios"))]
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

#[cfg(all(any(target_os = "macos", target_os = "ios"), target_arch = "aarch64"))]
#[allow(dead_code)]
#[repr(C)]
struct MacMContext {
    _es: [u64; 2],
    ss: MacArmThreadState,
}

#[cfg(all(any(target_os = "macos", target_os = "ios"), target_arch = "aarch64"))]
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
