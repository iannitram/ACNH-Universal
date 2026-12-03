//! The SDL3 window, event loop, pickers and Vulkan surface hand-off, moved from
//! `runtime/src/platform_sdl_wrapper.cpp` and the former Linux, macOS and iOS host wrappers (the
//! C++ hooks now in `platform_unix_host.cpp`, iOS's remainder in `platform_mac_wrapper.cpp`).
//!
//! The window and its surface are made on the main thread; the game's threads ask for them with
//! [`run_on_main`] and wait. Input, audio and the settings-screen hooks stay in C++: the loop calls
//! them through the `acnh_platform_host_*` functions the host wrappers define.

use std::ffi::{c_char, c_void, CString};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread::ThreadId;

use crate::sync::LockExt;

mod audio;
mod event_loop;
mod input;
#[cfg(not(target_os = "windows"))]
mod pads;
mod pick;
/// cbindgen:ignore
mod sys;
mod window;

pub use audio::{
    acnh_platform_audio_open, acnh_platform_audio_pause, acnh_platform_audio_queued,
    acnh_platform_audio_submit,
};
pub use event_loop::{
    acnh_platform_sdl_main_loop, acnh_platform_sdl_start, acnh_platform_vulkan_create_surface,
    acnh_platform_vulkan_get_instance_proc_addr, acnh_platform_vulkan_surface_extension,
};
pub use pick::{
    acnh_platform_open_path, acnh_platform_pick_file, acnh_platform_pick_path,
    acnh_platform_pick_result,
};
pub use window::{
    acnh_platform_create_window, acnh_platform_display_changed, acnh_platform_display_generation,
    acnh_platform_picture_shown, acnh_platform_release_window, acnh_platform_sdl_native_window,
    acnh_platform_set_fullscreen, acnh_platform_show_fatal, acnh_platform_window_generation,
    acnh_platform_window_shown_count,
};

// ---- the C++ host callbacks the loop itself uses -----------------------------------------------

/// cbindgen:ignore
#[allow(unused_doc_comments)]
#[cfg(acnh_sdl_host)]
extern "C" {
    /// `nx::ui::ui_event`: the settings screen and its own input.
    fn acnh_platform_host_ui_event(event: *const c_void);
    /// Each turn of the loop: the host's keyboard/gamepad sample into the pad snapshot (Windows).
    #[cfg(target_os = "windows")]
    fn acnh_platform_host_sample_input();
    /// Before the pads are read each turn: the Mac's scripted test gamepad (the Linux host does
    /// nothing).
    #[cfg(not(target_os = "windows"))]
    fn acnh_platform_host_before_input();
    /// Player 1's settings-screen and iOS-touch tail of the sample; returns `ui`.
    #[cfg(not(target_os = "windows"))]
    fn acnh_platform_host_input_tail(
        p1: *mut crate::input::AcnhPadState,
        ui_keys: u64,
        usb: *mut u8,
        mods: *mut u64,
        controls: *mut bool,
    ) -> bool;
    /// `nx::ui::ui_key_buttons`: the buttons the settings screen acts on by itself for a key.
    #[cfg(not(target_os = "windows"))]
    fn acnh_platform_host_ui_key_buttons(key: i32) -> u64;
    /// `nx::ui::ui_text_field`.
    #[cfg(not(target_os = "windows"))]
    fn acnh_platform_host_ui_text_field() -> bool;
    /// A quit request: the island backup and the game clock are written, then the process ends.
    fn acnh_platform_host_on_quit();
    /// The host's own main-thread work (rumble), queued from other threads.
    fn acnh_platform_host_drain_main_work();
    /// The host's input code reads this as its `g_window`.
    fn acnh_platform_host_set_sdl_window(window: *mut c_void);
    /// `nx_game_window_title(nx::game::kInfo.title)`, copied into `out`; the full length is returned.
    fn acnh_platform_host_window_title(out: *mut c_char, cap: usize) -> usize;
    /// `nx::plat::set_window_icon`.
    fn acnh_platform_host_set_window_icon(window: *mut c_void);
    /// `SDL_SetAppMetadata` with the player's `NX_VERSION_STRING`.
    fn acnh_platform_host_set_app_metadata();
    /// `nx::plat::exit_process`, never returning.
    fn acnh_platform_host_exit_process(code: i32) -> !;
    #[cfg(target_os = "ios")]
    fn acnh_platform_host_touch_down(finger: i64, x: f32, y: f32);
    #[cfg(target_os = "ios")]
    fn acnh_platform_host_touch_move(finger: i64, x: f32, y: f32);
    #[cfg(target_os = "ios")]
    fn acnh_platform_host_touch_up(finger: i64);
    #[cfg(target_os = "ios")]
    fn acnh_platform_host_touch_clear();
}

/// Without `--cfg acnh_sdl_host` the host callbacks are not linked: these stand in.
#[cfg(not(acnh_sdl_host))]
#[allow(unused_variables, clippy::missing_safety_doc)]
mod host_stubs {
    use super::*;
    pub unsafe fn acnh_platform_host_ui_event(_event: *const c_void) {}
    #[cfg(target_os = "windows")]
    pub unsafe fn acnh_platform_host_sample_input() {}
    #[cfg(not(target_os = "windows"))]
    pub unsafe fn acnh_platform_host_before_input() {}
    #[cfg(not(target_os = "windows"))]
    pub unsafe fn acnh_platform_host_input_tail(
        _p1: *mut crate::input::AcnhPadState,
        _ui_keys: u64,
        _usb: *mut u8,
        _mods: *mut u64,
        _controls: *mut bool,
    ) -> bool {
        false
    }
    #[cfg(not(target_os = "windows"))]
    pub unsafe fn acnh_platform_host_ui_key_buttons(_key: i32) -> u64 {
        0
    }
    #[cfg(not(target_os = "windows"))]
    pub unsafe fn acnh_platform_host_ui_text_field() -> bool {
        false
    }
    pub unsafe fn acnh_platform_host_on_quit() {}
    pub unsafe fn acnh_platform_host_drain_main_work() {}
    pub unsafe fn acnh_platform_host_set_sdl_window(_window: *mut c_void) {}
    pub unsafe fn acnh_platform_host_window_title(_out: *mut c_char, _cap: usize) -> usize {
        0
    }
    pub unsafe fn acnh_platform_host_set_window_icon(_window: *mut c_void) {}
    pub unsafe fn acnh_platform_host_set_app_metadata() {}
    pub unsafe fn acnh_platform_host_exit_process(_code: i32) -> ! {
        std::process::exit(_code)
    }
    #[cfg(target_os = "ios")]
    pub unsafe fn acnh_platform_host_touch_down(_finger: i64, _x: f32, _y: f32) {}
    #[cfg(target_os = "ios")]
    pub unsafe fn acnh_platform_host_touch_move(_finger: i64, _x: f32, _y: f32) {}
    #[cfg(target_os = "ios")]
    pub unsafe fn acnh_platform_host_touch_up(_finger: i64) {}
    #[cfg(target_os = "ios")]
    pub unsafe fn acnh_platform_host_touch_clear() {}
}
#[cfg(not(acnh_sdl_host))]
use host_stubs::*;

// ---- main-thread work ---------------------------------------------------------------------------

type Job = Box<dyn FnOnce() + Send + 'static>;

static MAIN_THREAD: Mutex<Option<ThreadId>> = Mutex::new(None);
static MAIN_QUEUE: Mutex<Vec<Job>> = Mutex::new(Vec::new());

/// Remembers the thread that runs the event loop (called from `sdl_start` on the main thread).
pub(super) fn set_main_thread() {
    *MAIN_THREAD.lock_or_recover() = Some(std::thread::current().id());
}

fn on_main_thread() -> bool {
    *MAIN_THREAD.lock_or_recover() == Some(std::thread::current().id())
}

/// Queues `f` for the main thread without waiting (shown at the next turn of the loop).
pub(super) fn post(f: Job) {
    MAIN_QUEUE.lock_or_recover().push(f);
}

/// Runs `f` on the main thread and waits for it, returning its result.
pub(super) fn run_on_main<T, F>(f: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    if on_main_thread() {
        return f();
    }
    let slot = std::sync::Arc::new(Mutex::new(None::<T>));
    let done = std::sync::Arc::new((Mutex::new(false), Condvar::new()));
    let slot_thread = slot.clone();
    let done_thread = done.clone();
    post(Box::new(move || {
        let value = f();
        *slot_thread.lock_or_recover() = Some(value);
        let (flag, cv) = &*done_thread;
        *flag.lock_or_recover() = true;
        cv.notify_one();
    }));
    let (flag, cv) = &*done;
    let guard = flag.lock_or_recover();
    let guard = wait_until(cv, guard);
    drop(guard);
    let value = slot.lock_or_recover().take();
    value.expect("main-thread work finished without a result")
}

fn wait_until<'a>(cv: &Condvar, mut guard: MutexGuard<'a, bool>) -> MutexGuard<'a, bool> {
    while !*guard {
        guard = cv.wait(guard).unwrap_or_else(|e| e.into_inner());
    }
    guard
}

/// Runs the jobs queued for the main thread (called each turn of the event loop).
pub(super) fn drain() {
    let jobs: Vec<Job> = {
        let mut queue = MAIN_QUEUE.lock_or_recover();
        std::mem::take(&mut *queue)
    };
    for job in jobs {
        job();
    }
}

fn drain_host_work() {
    // SAFETY: `acnh_platform_host_drain_main_work` only touches the host's own queue.
    unsafe { acnh_platform_host_drain_main_work() };
}

fn sample_input() {
    #[cfg(target_os = "windows")]
    // SAFETY: the host samples its own input state on this (main) thread.
    unsafe {
        acnh_platform_host_sample_input()
    };
    #[cfg(not(target_os = "windows"))]
    {
        // SAFETY: the host's pre-input poll only touches its own input state on this (main) thread.
        unsafe { acnh_platform_host_before_input() };
        pads::sample_input();
    }
}

/// The window title from the host, as a C string SDL can read.
pub(super) fn window_title() -> CString {
    let mut cap = 256usize;
    loop {
        let mut buf = vec![0u8; cap];
        // SAFETY: `buf` is writable for `cap` bytes.
        let n = unsafe { acnh_platform_host_window_title(buf.as_mut_ptr().cast(), cap) };
        if n < cap {
            buf.truncate(n);
            return CString::new(buf).unwrap_or_default();
        }
        cap = n + 1;
    }
}

// ---- state shared by window, pickers and the loop -----------------------------------------------

static WINDOW: AtomicUsize = AtomicUsize::new(0);
#[cfg(any(target_os = "macos", target_os = "ios"))]
static METAL_VIEW: AtomicUsize = AtomicUsize::new(0);
#[cfg(any(target_os = "macos", target_os = "ios"))]
static METAL_LAYER: AtomicUsize = AtomicUsize::new(0);

static HELD_BACK: AtomicBool = AtomicBool::new(false);
static HELD_X: AtomicI32 = AtomicI32::new(0);
static HELD_Y: AtomicI32 = AtomicI32::new(0);
static SHOWN_COUNT: AtomicU64 = AtomicU64::new(0);
static OCCLUDED: AtomicBool = AtomicBool::new(false);
static DISPLAY_GENERATION: AtomicU64 = AtomicU64::new(0);

/// A display and mode the window was last seen on: the decision of `update_refresh_hz`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct DisplayMode {
    pub display: u32,
    pub w: i32,
    pub h: i32,
    pub hz: f32,
}

/// What one reading of the window's display did.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct RefreshUpdate {
    /// The display or its mode is another than the last one.
    pub changed: bool,
    /// ...and it is not the first reading: the display generation moves.
    pub bumped: bool,
}

/// The refresh-rate and display-change decision, with no SDL in it: a mode at or below 20 Hz (or
/// unknown) changes nothing; a display or mode change updates the rate and, after the first
/// reading, bumps the generation.
pub struct RefreshState {
    last: Option<DisplayMode>,
    /// The rate known so far; 60 until a display says otherwise.
    pub hz: i32,
}

impl Default for RefreshState {
    fn default() -> Self {
        Self::new()
    }
}

impl RefreshState {
    pub const fn new() -> Self {
        Self { last: None, hz: 60 }
    }

    // `!(rate > 20.0)` is deliberate: a NaN or unknown rate changes nothing.
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    pub fn update(&mut self, display: u32, w: i32, h: i32, refresh_rate: f32) -> RefreshUpdate {
        if !(refresh_rate > 20.0) {
            return RefreshUpdate::default();
        }
        let mode = DisplayMode {
            display,
            w,
            h,
            hz: refresh_rate,
        };
        if self.last == Some(mode) {
            return RefreshUpdate::default();
        }
        let first = self.last.is_none();
        self.last = Some(mode);
        self.hz = (refresh_rate + 0.5) as i32;
        RefreshUpdate {
            changed: true,
            bumped: !first,
        }
    }
}

static REFRESH: Mutex<RefreshState> = Mutex::new(RefreshState::new());
