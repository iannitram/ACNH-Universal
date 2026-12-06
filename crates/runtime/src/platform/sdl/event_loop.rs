//! `sdl_start` and the main thread's event loop, the Vulkan surface hand-off and (on Apple) the
//! Metal layer MoltenVK draws through.
//!
//! Input is [`super::pads`], sampled each turn; audio stays C++ and the loop calls the host's
//! settings-screen `ui_event` around each event. The other platform hosts keep their OS glue.

use std::ffi::{c_char, c_void};
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
use std::ffi::{CStr, CString};
#[cfg(any(target_os = "macos", target_os = "ios"))]
use std::sync::atomic::Ordering;
use std::sync::OnceLock;

use super::sys::*;
use super::window;

/// `SDL_Event` is a union; this is its zeroed value to hand to SDL.
fn new_event() -> SdlEvent {
    SdlEvent {
        padding: [0u8; 128],
    }
}

/// `SDL_SetAppMetadata`, `SDL_Init`, the background-controller hint, and on Linux the X11-first
/// video driver choice (Wayland's libdecor/GTK plugin aborts on some GNOME setups; XWayland
/// decorates the window itself).
#[no_mangle]
pub extern "C" fn acnh_platform_sdl_start() -> bool {
    if cfg!(not(acnh_sdl_host)) {
        eprintln!(
            "the runtime library was built without --cfg acnh_sdl_host (RUSTFLAGS), so it has no SDL; \
             build it as the player does (acnh-universal build, tools/build_ios.sh)"
        );
        return false;
    }
    super::set_main_thread();
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("SDL_VIDEO_DRIVER").is_none() && std::env::var_os("DISPLAY").is_some() {
            // SAFETY: both strings are NUL-terminated and live for the call.
            unsafe {
                SDL_SetHint(
                    SDL_HINT_VIDEO_DRIVER.as_ptr().cast(),
                    c"x11,wayland".as_ptr(),
                );
            }
        }
    }
    // SAFETY: the host callback only calls SDL with its own build's version string.
    unsafe { super::acnh_platform_host_set_app_metadata() };
    let background = crate::config::config_get_bool("input.background", false);
    let hint: &[u8] = if background { b"1\0" } else { b"0\0" };
    // SAFETY: the strings are NUL-terminated and live for the call.
    unsafe {
        SDL_SetHint(
            SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS.as_ptr().cast(),
            hint.as_ptr().cast(),
        );
    }
    // SAFETY: SDL_Init takes flags only.
    let ok = unsafe { SDL_Init(SDL_INIT_VIDEO | SDL_INIT_GAMEPAD | SDL_INIT_AUDIO) };
    if !ok {
        eprintln!("SDL_Init: {}", sdl_error());
    }
    // A Mac that sleeps mid-game: audio paused before, resumed after (issue #477).
    #[cfg(target_os = "macos")]
    if ok {
        super::sleep::install();
    }
    ok
}

fn quit() -> ! {
    #[cfg(target_os = "macos")]
    crate::ffi::host_log("platform: quit requested (window closed / Cmd-Q)");
    #[cfg(not(target_os = "macos"))]
    crate::ffi::host_log("platform: quit requested (window closed)");
    // SAFETY: the host writes the island backup and clock, then ends the process.
    unsafe {
        super::acnh_platform_host_on_quit();
        super::acnh_platform_host_exit_process(0)
    }
}

fn set_window_size_for_pixels() {
    let win = window::window();
    if win.is_null() {
        return;
    }
    let mut w = 0;
    let mut h = 0;
    // SAFETY: `win` is valid and the pointers are to live stack ints.
    if unsafe { SDL_GetWindowSizeInPixels(win, &mut w, &mut h) } && w > 0 && h > 0 {
        crate::platform::acnh_platform_window_set_size(w as u32, h as u32);
    }
}

fn toggle_fullscreen() {
    let win = window::window();
    if win.is_null() {
        return;
    }
    // SAFETY: `win` is valid; SDL reads its flags and changes its mode.
    unsafe {
        let full = SDL_GetWindowFlags(win) & SDL_WINDOW_FULLSCREEN != 0;
        SDL_SetWindowFullscreen(win, !full);
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "ios"))]
fn fullscreen_setting_would_change(enter: bool) -> bool {
    let now = if enter { "1" } else { "0" };
    // The fallback is the computer default (borderless fullscreen, #710), so SDL's start-up
    // ENTER_FULLSCREEN event is not mistaken for a change worth writing to config.ini.
    crate::config::config_get("video.fullscreen", crate::config::DEFAULT_FULLSCREEN) != now
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "ios"))]
fn set_fullscreen_setting(enter: bool) {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    crate::ffi::host_log(if enter {
        "platform: window entered full screen"
    } else {
        "platform: window left full screen"
    });
    if fullscreen_setting_would_change(enter) {
        let now = if enter { "1" } else { "0" };
        crate::config::config_set("video.fullscreen", now);
        crate::config::config_save();
    }
}

unsafe fn dispatch(event: &mut SdlEvent) {
    // SAFETY: `event` is a live SDL_Event for this dispatch.
    unsafe { super::acnh_platform_host_ui_event(event as *mut SdlEvent as *const c_void) };
    // SAFETY: the union's common first field is the type, which SDL filled in.
    let event_type = unsafe { event.type_ };
    match event_type {
        SDL_EVENT_QUIT => quit(),
        #[cfg(target_os = "macos")]
        SDL_EVENT_WINDOW_CLOSE_REQUESTED => quit(),
        SDL_EVENT_WINDOW_MINIMIZED | SDL_EVENT_WINDOW_HIDDEN => {
            crate::platform::acnh_platform_window_set_minimized(true);
        }
        SDL_EVENT_WINDOW_RESTORED | SDL_EVENT_WINDOW_SHOWN => {
            crate::platform::acnh_platform_window_set_minimized(false);
            window::bump_shown();
        }
        SDL_EVENT_WINDOW_FOCUS_GAINED => window::bump_shown(),
        SDL_EVENT_WINDOW_OCCLUDED => window::set_occluded(true),
        SDL_EVENT_WINDOW_EXPOSED => window::exposed(),
        SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED => {
            // SAFETY: the window event variant is what the type says.
            let w = unsafe { event.window };
            crate::platform::acnh_platform_window_set_size(w.data1 as u32, w.data2 as u32);
        }
        SDL_EVENT_WINDOW_DISPLAY_CHANGED
        | SDL_EVENT_WINDOW_MOVED
        | SDL_EVENT_WINDOW_DISPLAY_SCALE_CHANGED
        | SDL_EVENT_DISPLAY_CURRENT_MODE_CHANGED
        | SDL_EVENT_WINDOW_RESIZED => {
            window::update_refresh_hz();
            // A size SDL reported in points only, or another display's own pixels per point: the
            // pixel size is read again so the aspect and swapchain follow the screen.
            set_window_size_for_pixels();
        }
        SDL_EVENT_WINDOW_ENTER_FULLSCREEN => {
            #[cfg(any(target_os = "windows", target_os = "macos", target_os = "ios"))]
            set_fullscreen_setting(true);
            // Linux read the display again here (the mode can change with the fullscreen).
            #[cfg(target_os = "linux")]
            window::update_refresh_hz();
        }
        SDL_EVENT_WINDOW_LEAVE_FULLSCREEN => {
            #[cfg(any(target_os = "windows", target_os = "macos", target_os = "ios"))]
            set_fullscreen_setting(false);
            // Linux read the display again here (the mode can change with the fullscreen).
            #[cfg(target_os = "linux")]
            window::update_refresh_hz();
        }
        SDL_EVENT_KEY_DOWN => {
            // SAFETY: the keyboard event variant is what the type says.
            let key = unsafe { event.key };
            let alt_enter = !cfg!(any(target_os = "macos", target_os = "ios"))
                && key.scancode == SDL_SCANCODE_RETURN
                && key.mod_ & SDL_KMOD_ALT != 0;
            if key.scancode == SDL_SCANCODE_F11 || alt_enter {
                toggle_fullscreen();
            }
        }
        _ => {}
    }
    #[cfg(target_os = "ios")]
    {
        match event_type {
            SDL_EVENT_FINGER_DOWN => {
                // SAFETY: the touch event variant is what the type says.
                let t = unsafe { event.tfinger };
                // SAFETY: the host owns the touch input state.
                unsafe { super::acnh_platform_host_touch_down(t.finger_id as i64, t.x, t.y) };
            }
            SDL_EVENT_FINGER_MOTION => {
                // SAFETY: the touch event variant is what the type says.
                let t = unsafe { event.tfinger };
                // SAFETY: the host owns the touch input state.
                unsafe { super::acnh_platform_host_touch_move(t.finger_id as i64, t.x, t.y) };
            }
            SDL_EVENT_FINGER_UP | SDL_EVENT_FINGER_CANCELED => {
                // SAFETY: the touch event variant is what the type says.
                let t = unsafe { event.tfinger };
                // SAFETY: the host owns the touch input state.
                unsafe { super::acnh_platform_host_touch_up(t.finger_id as i64) };
            }
            SDL_EVENT_WILL_ENTER_BACKGROUND | SDL_EVENT_DID_ENTER_BACKGROUND => {
                // SAFETY: the host owns the touch input state; the app left the screen.
                unsafe { super::acnh_platform_host_touch_clear() };
            }
            _ => {}
        }
    }
}

fn turn() {
    super::drain();
    super::drain_host_work();
    super::pads::apply_rumble();
    super::sample_input();
}

/// The main thread's event loop, for the rest of the process.
#[no_mangle]
pub extern "C" fn acnh_platform_sdl_main_loop() -> ! {
    loop {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            // One Cocoa pump per turn, then the queue drained without pumping it again.
            // SAFETY: SDL's event queue is the process's; the event buffer is live.
            unsafe {
                SDL_PumpEvents();
                let mut event = new_event();
                while SDL_PeepEvents(&mut event, 1, SDL_GETEVENT, SDL_EVENT_FIRST, SDL_EVENT_LAST)
                    > 0
                {
                    dispatch(&mut event);
                }
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        {
            // SAFETY: SDL's event queue is the process's; the event buffer is live.
            unsafe {
                let mut event = new_event();
                while SDL_PollEvent(&mut event) {
                    dispatch(&mut event);
                }
            }
        }
        turn();
        // SAFETY: SDL_Delay only sleeps this (main) thread.
        unsafe {
            SDL_Delay(if cfg!(any(target_os = "macos", target_os = "ios")) {
                4
            } else {
                2
            })
        };
    }
}

// ---- Vulkan ------------------------------------------------------------------------------------

static GIPA: OnceLock<usize> = OnceLock::new();

/// The loader's `vkGetInstanceProcAddr`, through SDL.
#[no_mangle]
pub extern "C" fn acnh_platform_vulkan_get_instance_proc_addr() -> *mut c_void {
    let addr = *GIPA.get_or_init(|| {
        // SAFETY: SDL loads the system Vulkan loader; the pointer stays valid for the process.
        unsafe {
            if !SDL_Vulkan_LoadLibrary(std::ptr::null()) {
                crate::ffi::host_log(&sdl_error());
                return 0;
            }
            SDL_Vulkan_GetVkGetInstanceProcAddr() as usize
        }
    });
    addr as *mut c_void
}

/// The window system's surface extension. On the Mac/iPad MoltenVK's Metal surface; elsewhere the
/// extension SDL lists next to `VK_KHR_surface` (xlib, wayland, ...).
#[no_mangle]
pub extern "C" fn acnh_platform_vulkan_surface_extension() -> *const c_char {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        VK_EXT_METAL_SURFACE_EXTENSION_NAME.as_ptr().cast()
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        static EXTENSION: OnceLock<CString> = OnceLock::new();
        EXTENSION
            .get_or_init(|| {
                let mut count = 0u32;
                // SAFETY: SDL owns the returned array; it is read now.
                let names = unsafe { SDL_Vulkan_GetInstanceExtensions(&mut count) };
                let mut found = "VK_KHR_xlib_surface";
                if !names.is_null() {
                    for index in 0..count as usize {
                        // SAFETY: SDL returned `count` valid pointers.
                        let ptr = unsafe { *names.add(index) };
                        if ptr.is_null() {
                            continue;
                        }
                        // SAFETY: non-null, NUL-terminated, read immediately.
                        let name = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap_or("");
                        if name != "VK_KHR_surface" {
                            found = name;
                        }
                    }
                }
                let driver = {
                    // SAFETY: SDL owns the driver name; read now.
                    let ptr = unsafe { SDL_GetCurrentVideoDriver() };
                    if ptr.is_null() {
                        String::from("?")
                    } else {
                        // SAFETY: non-null, NUL-terminated, read immediately.
                        unsafe { CStr::from_ptr(ptr) }
                            .to_string_lossy()
                            .into_owned()
                    }
                };
                crate::ffi::host_log(&format!("platform: {driver} video driver, {found}"));
                CString::new(found).unwrap_or_default()
            })
            .as_ptr()
    }
}

/// Create the platform surface for `native_window`, returning a `VkResult`.
///
/// # Safety
/// `instance` must be a live Vulkan instance, `native_window` the handle `create_window` returned,
/// `surface` writable, and on Apple `gipa` the loader's `vkGetInstanceProcAddr`.
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_vulkan_create_surface(
    instance: *mut c_void,
    native_window: *mut c_void,
    surface: *mut u64,
    gipa: *mut c_void,
) -> i32 {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        create_metal_surface(instance, native_window, surface, gipa)
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = gipa;
        let instance_addr = instance as usize;
        let window_addr = native_window as usize;
        let (ok, handle) = super::run_on_main(move || {
            let instance = instance_addr as *mut c_void;
            let native_window = window_addr as *mut c_void;
            let mut handle = 0u64;
            // SAFETY: the window is SDL's and the instance is the caller's; SDL writes the handle.
            let ok = !native_window.is_null()
                && unsafe {
                    SDL_Vulkan_CreateSurface(
                        native_window as *mut SdlWindow,
                        instance,
                        std::ptr::null_mut(),
                        &mut handle,
                    )
                };
            if !ok {
                crate::ffi::host_log(&format!(
                    "platform: SDL_Vulkan_CreateSurface: {}",
                    sdl_error()
                ));
            }
            (ok, handle)
        });
        if !surface.is_null() {
            // SAFETY: the caller passes a writable surface pointer.
            unsafe { *surface = handle };
        }
        if ok {
            VK_SUCCESS
        } else {
            VK_ERROR_INITIALIZATION_FAILED
        }
    }
}

/// The Mac/iPad's `CAMetalLayer` for the window (MoltenVK draws into it).
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) fn create_metal_layer(win: *mut SdlWindow) -> *mut c_void {
    // SAFETY: `win` is a valid SDL window; SDL keeps the view and layer alive with it.
    unsafe {
        let view = SDL_Metal_CreateView(win);
        super::METAL_VIEW.store(view as usize, Ordering::Relaxed);
        let layer = SDL_Metal_GetLayer(view);
        super::METAL_LAYER.store(layer as usize, Ordering::Relaxed);
        layer
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
unsafe fn create_metal_surface(
    instance: *mut c_void,
    native_window: *mut c_void,
    surface: *mut u64,
    gipa: *mut c_void,
) -> i32 {
    if gipa.is_null() {
        return VK_ERROR_EXTENSION_NOT_PRESENT;
    }
    // SAFETY: `gipa` is vkGetInstanceProcAddr, whose C signature is this one.
    let get_proc: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void =
        unsafe { std::mem::transmute(gipa) };
    // SAFETY: the name is NUL-terminated and the function pointer is called with it.
    let create_ptr = unsafe { get_proc(instance, c"vkCreateMetalSurfaceEXT".as_ptr()) };
    if create_ptr.is_null() {
        return VK_ERROR_EXTENSION_NOT_PRESENT;
    }
    // SAFETY: the loader returned vkCreateMetalSurfaceEXT for this signature.
    let create: PfnVkCreateMetalSurfaceExt = unsafe { std::mem::transmute(create_ptr) };
    let info = VkMetalSurfaceCreateInfoEXT {
        s_type: VK_STRUCTURE_TYPE_METAL_SURFACE_CREATE_INFO_EXT,
        p_next: std::ptr::null(),
        flags: 0,
        p_layer: native_window as *const c_void,
    };
    let mut handle = 0u64;
    // SAFETY: the instance is live and the info names the layer; the call writes the handle.
    let result = unsafe { create(instance, &info, std::ptr::null_mut(), &mut handle) };
    if !surface.is_null() {
        // SAFETY: the caller passes a writable surface pointer.
        unsafe { *surface = handle };
    }
    result
}

#[cfg(all(test, any(target_os = "windows", target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn entering_fullscreen_at_startup_does_not_write_the_default() {
        let _lock = crate::test_lock::lock();
        let dir =
            std::env::temp_dir().join(format!("acnh_event_loop_fullscreen_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old_root = std::env::var_os("NX_DATA_ROOT");
        let old_fullscreen = std::env::var_os("NX_FULLSCREEN");
        std::env::remove_var("NX_FULLSCREEN");
        std::env::set_var("NX_DATA_ROOT", &dir);
        crate::config::config_load();

        // The window opens in fullscreen on a computer; SDL's ENTER_FULLSCREEN event must not
        // look like a change just because the default is "1" and the old fallback was "0".
        assert!(!fullscreen_setting_would_change(true));
        assert!(!crate::config::config_all()
            .iter()
            .any(|(key, _)| key == "video.fullscreen"));

        match old_root {
            Some(value) => std::env::set_var("NX_DATA_ROOT", value),
            None => std::env::remove_var("NX_DATA_ROOT"),
        }
        match old_fullscreen {
            Some(value) => std::env::set_var("NX_FULLSCREEN", value),
            None => std::env::remove_var("NX_FULLSCREEN"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
