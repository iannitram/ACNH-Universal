//! Making the window on the main thread, its size, fullscreen, refresh rate and display changes,
//! the launcher's `NX_WINDOW_RECT` hand-off, the icon and the fatal message box.

use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::atomic::Ordering;

use super::sys::*;
use super::{
    window_title, DISPLAY_GENERATION, HELD_BACK, HELD_X, HELD_Y, OCCLUDED, REFRESH, SHOWN_COUNT,
    WINDOW,
};
use crate::platform::acnh_platform_headless;
use crate::sync::LockExt;

/// `NX_WINDOW_RECT=x,y,w,h[,max]`: where the launcher's window is, and whether it was maximized.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[derive(Clone, Copy, PartialEq, Debug)]
struct WindowRect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    maximized: bool,
}

/// Parse `NX_WINDOW_RECT` as the C++ did with `sscanf("%d,%d,%d,%d,%7s")`: four ints, a positive
/// width and height, and an optional fifth `max`. A missing variable reads as `None`.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn parse_window_rect(text: &str) -> Option<WindowRect> {
    let mut fields = text.split(',');
    let x = fields.next()?.trim().parse::<i32>().ok()?;
    let y = fields.next()?.trim().parse::<i32>().ok()?;
    let w = fields.next()?.trim().parse::<i32>().ok()?;
    let h = fields.next()?.trim().parse::<i32>().ok()?;
    if w <= 0 || h <= 0 {
        return None;
    }
    let maximized = fields.next().map(|s| s.trim() == "max").unwrap_or(false);
    Some(WindowRect {
        x,
        y,
        w,
        h,
        maximized,
    })
}

/// `setting("resolution")` -> `NX_RESOLUTION`, as the C++ `setting` did on the PCs.
fn setting(key: &str) -> String {
    std::env::var(format!("NX_{}", key.to_ascii_uppercase())).unwrap_or_default()
}

/// `NX_FULLSCREEN`, or the computer default when neither config.ini nor the environment sets it
/// (#710). `config_apply` writes the same default into the environment before the window is made.
fn fullscreen_requested() -> bool {
    std::env::var("NX_FULLSCREEN").unwrap_or_else(|_| crate::config::DEFAULT_FULLSCREEN.to_string())
        == "1"
}

fn parse_resolution(text: &str) -> Option<(i32, i32)> {
    let (w, h) = text.split_once('x')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// The SDL window the host's input code and the surface hand-off use.
pub(super) fn window() -> *mut SdlWindow {
    WINDOW.load(Ordering::Relaxed) as *mut SdlWindow
}

fn log_sdl_error() {
    crate::ffi::host_log(&format!("platform: {}", sdl_error()));
}

#[cfg(target_os = "windows")]
fn create_windows(w: &mut i32, h: &mut i32) -> *mut SdlWindow {
    let mut x = SDL_WINDOWPOS_CENTERED;
    let mut y = SDL_WINDOWPOS_CENTERED;
    let mut maximized = false;
    if let Ok(rect) = std::env::var("NX_WINDOW_RECT") {
        if let Some(r) = parse_window_rect(&rect) {
            x = r.x;
            y = r.y;
            *w = r.w;
            *h = r.h;
            maximized = r.maximized;
        }
        HELD_X.store(x, Ordering::Relaxed);
        HELD_Y.store(y, Ordering::Relaxed);
        // Shown with the first picture (picture_shown): the launcher's window stays till then.
        HELD_BACK.store(!acnh_platform_headless(), Ordering::Relaxed);
    }
    let title = window_title();
    // SAFETY: every property call gets a fresh id from SDL and the strings live for the call.
    let props = unsafe { SDL_CreateProperties() };
    // SAFETY: `props` is a valid properties id; the strings are NUL-terminated and outlive the calls.
    unsafe {
        SDL_SetStringProperty(
            props,
            SDL_PROP_WINDOW_CREATE_TITLE_STRING.as_ptr().cast(),
            title.as_ptr(),
        );
        SDL_SetNumberProperty(
            props,
            SDL_PROP_WINDOW_CREATE_X_NUMBER.as_ptr().cast(),
            x as i64,
        );
        SDL_SetNumberProperty(
            props,
            SDL_PROP_WINDOW_CREATE_Y_NUMBER.as_ptr().cast(),
            y as i64,
        );
        SDL_SetNumberProperty(
            props,
            SDL_PROP_WINDOW_CREATE_WIDTH_NUMBER.as_ptr().cast(),
            *w as i64,
        );
        SDL_SetNumberProperty(
            props,
            SDL_PROP_WINDOW_CREATE_HEIGHT_NUMBER.as_ptr().cast(),
            *h as i64,
        );
        let mut flags = SDL_WINDOW_RESIZABLE | SDL_WINDOW_HIGH_PIXEL_DENSITY | SDL_WINDOW_VULKAN;
        if maximized {
            flags |= SDL_WINDOW_MAXIMIZED;
        }
        if acnh_platform_headless() || HELD_BACK.load(Ordering::Relaxed) {
            flags |= SDL_WINDOW_HIDDEN;
        }
        SDL_SetNumberProperty(
            props,
            SDL_PROP_WINDOW_CREATE_FLAGS_NUMBER.as_ptr().cast(),
            flags as i64,
        );
    }
    // SAFETY: `props` is valid; SDL takes its own copy of what it keeps.
    let win = unsafe { SDL_CreateWindowWithProperties(props) };
    // SAFETY: `props` was created above and is not used after this.
    unsafe { SDL_DestroyProperties(props) };
    win
}

#[cfg(not(target_os = "windows"))]
fn create_simple(w: i32, h: i32) -> *mut SdlWindow {
    let title = window_title();
    let mut flags = SDL_WINDOW_RESIZABLE | SDL_WINDOW_HIGH_PIXEL_DENSITY;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        flags |= SDL_WINDOW_METAL;
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        flags |= SDL_WINDOW_VULKAN;
    }
    if acnh_platform_headless() {
        flags |= SDL_WINDOW_HIDDEN;
    }
    // SAFETY: the title is NUL-terminated and lives for the call.
    unsafe { SDL_CreateWindow(title.as_ptr(), w, h, flags) }
}

fn create_on_main() {
    if !window().is_null() {
        return;
    }
    let mut w = 1280;
    let mut h = 720;
    if let Some((rw, rh)) = parse_resolution(&setting("resolution")) {
        if rw > 0 && rh > 0 {
            w = rw;
            h = rh;
        }
    }

    #[cfg(target_os = "windows")]
    let win = create_windows(&mut w, &mut h);
    #[cfg(not(target_os = "windows"))]
    let win = create_simple(w, h);

    if win.is_null() {
        log_sdl_error();
        return;
    }
    WINDOW.store(win as usize, Ordering::Relaxed);
    // SAFETY: `win` is a valid SDL window; the callbacks only keep the pointer.
    unsafe {
        super::acnh_platform_host_set_sdl_window(win as *mut c_void);
        super::acnh_platform_host_set_window_icon(win as *mut c_void);
    }
    let held = HELD_BACK.load(Ordering::Relaxed);
    if !acnh_platform_headless() && !held {
        // SAFETY: `win` is valid.
        unsafe {
            SDL_RaiseWindow(win);
            if fullscreen_requested() {
                SDL_SetWindowFullscreen(win, true);
            }
        }
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    super::event_loop::create_metal_layer(win);
    let mut pw = 0;
    let mut ph = 0;
    // SAFETY: `win` is valid and the pointers are to live stack ints.
    if unsafe { SDL_GetWindowSizeInPixels(win, &mut pw, &mut ph) } && pw > 0 && ph > 0 {
        crate::platform::acnh_platform_window_set_size(pw as u32, ph as u32);
    }
    update_refresh_hz_inner(win);
}

/// Read the window's display and mode, and act on a change: bump the display generation (after the
/// first reading), set the rate the vblank code uses, and log the new display.
fn update_refresh_hz_inner(win: *mut SdlWindow) {
    // SAFETY: `win` is valid; SDL owns the returned mode.
    let display = unsafe { SDL_GetDisplayForWindow(win) };
    // SAFETY: the mode is owned by SDL and only read here.
    let mode = unsafe { SDL_GetCurrentDisplayMode(display) };
    if mode.is_null() {
        return;
    }
    // SAFETY: non-null and owned by SDL; read immediately.
    let mode = unsafe { &*mode };
    let update = {
        let mut state = REFRESH.lock_or_recover();
        state.update(display, mode.w, mode.h, mode.refresh_rate)
    };
    if !update.changed {
        return;
    }
    let hz = REFRESH.lock_or_recover().hz;
    crate::platform::acnh_platform_window_set_refresh_hz(hz);
    // SAFETY: the name is owned by SDL; it is copied now.
    let name = unsafe { SDL_GetDisplayName(display) };
    let name = if name.is_null() {
        String::from("?")
    } else {
        // SAFETY: non-null, NUL-terminated, read immediately.
        unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned()
    };
    crate::ffi::host_log(&format!(
        "platform: the window is on display {display} ({name}) at {hz} Hz"
    ));
    if update.bumped {
        DISPLAY_GENERATION.fetch_add(1, Ordering::Relaxed);
        SHOWN_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

/// Called by the loop when the window is created, moved or its display changes.
pub(super) fn update_refresh_hz() {
    let win = window();
    if !win.is_null() {
        update_refresh_hz_inner(win);
    }
}

/// The window, made on the main thread. The Vulkan surface is made from it afterwards. On the Mac
/// and iPad the native handle is the `CAMetalLayer` (MoltenVK's `VK_EXT_metal_surface`).
#[no_mangle]
pub extern "C" fn acnh_platform_create_window() -> *mut c_void {
    super::run_on_main(create_on_main);
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        super::METAL_LAYER.load(Ordering::Relaxed) as *mut c_void
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        window() as *mut c_void
    }
}

#[no_mangle]
pub extern "C" fn acnh_platform_release_window(_window: *mut c_void) {}

/// Windows' `HWND`, for the DXGI vblank wait; null elsewhere and before the window exists.
#[no_mangle]
pub extern "C" fn acnh_platform_sdl_native_window() -> *mut c_void {
    #[cfg(target_os = "windows")]
    {
        let win = window();
        if win.is_null() {
            return std::ptr::null_mut();
        }
        // SAFETY: `win` is valid; the property is SDL's.
        unsafe {
            let props = SDL_GetWindowProperties(win);
            SDL_GetPointerProperty(
                props,
                SDL_PROP_WINDOW_WIN32_HWND_POINTER.as_ptr().cast(),
                std::ptr::null_mut(),
            )
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::ptr::null_mut()
    }
}

/// The game's first picture is on screen: a window held back for the launcher is shown in place.
#[no_mangle]
pub extern "C" fn acnh_platform_picture_shown() {
    if !HELD_BACK.swap(false, Ordering::Relaxed) {
        return;
    }
    let x = HELD_X.load(Ordering::Relaxed);
    let y = HELD_Y.load(Ordering::Relaxed);
    super::post(Box::new(move || {
        let win = window();
        if win.is_null() {
            return;
        }
        // SAFETY: `win` is valid; SDL reads the flags and moves/shows the window.
        unsafe {
            if SDL_GetWindowFlags(win) & SDL_WINDOW_MAXIMIZED == 0 {
                SDL_SetWindowPosition(win, x, y);
            }
            SDL_ShowWindow(win);
            SDL_RaiseWindow(win);
            if fullscreen_requested() {
                SDL_SetWindowFullscreen(win, true);
            }
        }
    }));
}

#[no_mangle]
pub extern "C" fn acnh_platform_window_generation() -> u64 {
    1
}

#[no_mangle]
pub extern "C" fn acnh_platform_window_shown_count() -> u64 {
    SHOWN_COUNT.load(Ordering::Relaxed)
}

#[no_mangle]
pub extern "C" fn acnh_platform_display_generation() -> u64 {
    DISPLAY_GENERATION.load(Ordering::Relaxed)
}

/// The window moved to another display, or its display changed mode: a new generation.
#[no_mangle]
pub extern "C" fn acnh_platform_display_changed() {
    DISPLAY_GENERATION.fetch_add(1, Ordering::Relaxed);
}

#[no_mangle]
pub extern "C" fn acnh_platform_set_fullscreen(on: bool) {
    super::run_on_main(move || {
        let win = window();
        if !win.is_null() {
            // SAFETY: `win` is valid; SDL changes the window's mode.
            unsafe { SDL_SetWindowFullscreen(win, on) };
        }
    });
}

/// A fatal error said to the player in a dialog box (not headless).
///
/// # Safety
/// `text` must be null or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_show_fatal(text: *const c_char) {
    if acnh_platform_headless() {
        return;
    }
    let title = b"ACNH Universal\0";
    let message = if text.is_null() {
        CString::default()
    } else {
        // SAFETY: the caller passes a NUL-terminated string.
        let text = unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned();
        CString::new(text).unwrap_or_default()
    };
    // SAFETY: both strings are NUL-terminated and live for the call.
    unsafe {
        SDL_ShowSimpleMessageBox(
            SDL_MESSAGEBOX_ERROR,
            title.as_ptr().cast(),
            message.as_ptr(),
            std::ptr::null_mut(),
        );
    }
}

/// Used by the loop's occlusion handling (a window exposed after being hidden counts as shown).
pub(super) fn exposed() {
    if OCCLUDED.swap(false, Ordering::Relaxed) {
        SHOWN_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

pub(super) fn set_occluded(value: bool) {
    OCCLUDED.store(value, Ordering::Relaxed);
}

pub(super) fn bump_shown() {
    SHOWN_COUNT.fetch_add(1, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::sdl::RefreshState;

    #[test]
    fn window_rect_parses_valid_and_maximized() {
        assert_eq!(
            parse_window_rect("100,200,1280,720"),
            Some(WindowRect {
                x: 100,
                y: 200,
                w: 1280,
                h: 720,
                maximized: false,
            })
        );
        assert_eq!(
            parse_window_rect("0,0,800,600,max"),
            Some(WindowRect {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
                maximized: true,
            })
        );
    }

    #[test]
    fn window_rect_parses_negative_positions() {
        assert_eq!(
            parse_window_rect("-1920,-10,1280,720"),
            Some(WindowRect {
                x: -1920,
                y: -10,
                w: 1280,
                h: 720,
                maximized: false,
            })
        );
    }

    #[test]
    fn window_rect_rejects_malformed_and_missing() {
        assert_eq!(parse_window_rect(""), None);
        assert_eq!(parse_window_rect("100,200,1280"), None);
        assert_eq!(parse_window_rect("a,b,c,d"), None);
        assert_eq!(parse_window_rect("1,2,0,720"), None);
        assert_eq!(parse_window_rect("1,2,1280,-1"), None);
    }

    #[test]
    fn refresh_reads_the_rate_and_bumps_only_on_a_change() {
        let mut state = RefreshState::new();
        assert_eq!(state.hz, 60); // unknown is 60

        // Unknown/too low a rate changes nothing and leaves 60.
        assert_eq!(state.update(0, 0, 0, 0.0), Default::default());
        assert_eq!(state.hz, 60);

        // The first known display: the rate is taken, nothing bumped yet.
        let first = state.update(1, 1920, 1080, 144.0);
        assert!(first.changed);
        assert!(!first.bumped);
        assert_eq!(state.hz, 144);

        // The same display, same mode: nothing.
        assert_eq!(state.update(1, 1920, 1080, 144.0), Default::default());

        // Another display with the same mode: a bump.
        let display = state.update(2, 1920, 1080, 144.0);
        assert!(display.changed);
        assert!(display.bumped);

        // Another mode on the same display: a bump, and the new rate.
        let mode = state.update(2, 2560, 1440, 60.0);
        assert!(mode.changed);
        assert!(mode.bumped);
        assert_eq!(state.hz, 60);

        // An unknown rate after a known one changes nothing.
        assert_eq!(state.update(2, 2560, 1440, -1.0), Default::default());
        assert_eq!(state.hz, 60);
    }
}
