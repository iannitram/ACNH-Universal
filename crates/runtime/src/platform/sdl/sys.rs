//! The SDL3 and Vulkan pieces the window and event loop use, declared by hand.
//!
//! No bindgen and no SDL3 crate: the player already links SDL3 (CMake `SDL3::SDL3`), so this
//! only repeats the declarations and the constants the ported C++ read. The layouts are pinned
//! against the headers the build uses: `/usr/include/SDL3` (SDL 3.4.12) on the Linux checks,
//! SDL's development package on Windows and Homebrew/the iOS prefix on Apple. The struct
//! comments name the header each number comes from.
#![allow(non_snake_case, non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_void};

// ---- opaque SDL types -------------------------------------------------------------------------

/// `SDL_Window` (`SDL_video.h`): opaque here.
#[repr(C)]
pub struct SdlWindow {
    _private: [u8; 0],
}

/// `SDL_Gamepad` (`SDL_gamepad.h`): opaque here.
#[repr(C)]
pub struct SdlGamepad {
    _private: [u8; 0],
}

/// `SDL_AudioStream` (`SDL_audio.h`): opaque here.
#[repr(C)]
pub struct SdlAudioStream {
    _private: [u8; 0],
}

/// `SDL_AudioStreamCallback` (`SDL_audio.h`): called on the audio thread for more data.
pub type SdlAudioStreamCallback =
    extern "C" fn(*mut c_void, *mut SdlAudioStream, additional: i32, total: i32);

/// `SDL_EventFilter` (`SDL_events.h`): an event watch; true keeps the event.
pub type SdlEventFilter = extern "C" fn(*mut c_void, *mut SdlEvent) -> bool;

/// `SDL_GUID` (`SDL_guid.h`): a 128-bit input-device id.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SdlGuid {
    pub data: [u8; 16],
}

/// `SDL_DialogFileFilter` (`SDL_dialog.h`): a name and the extensions it matches.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SdlDialogFileFilter {
    pub name: *const c_char,
    pub pattern: *const c_char,
}

// SAFETY: the struct only holds pointers to process-wide constant strings; sharing it is safe.
unsafe impl Send for SdlDialogFileFilter {}
// SAFETY: the struct only holds pointers to process-wide constant strings; sharing it is safe.
unsafe impl Sync for SdlDialogFileFilter {}

// ---- constants (SDL3 headers) -----------------------------------------------------------------

pub const SDL_INIT_AUDIO: u32 = 0x10; // SDL_init.h
pub const SDL_INIT_VIDEO: u32 = 0x20; // SDL_init.h
pub const SDL_INIT_GAMEPAD: u32 = 0x2000; // SDL_init.h

pub const SDL_AUDIO_S16LE: u32 = 0x8010; // SDL_audio.h (SDL_AudioFormat)
pub const SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK: u32 = 0xFFFFFFFF; // SDL_audio.h

pub const SDL_WINDOW_FULLSCREEN: u64 = 0x1; // SDL_video.h
pub const SDL_WINDOW_HIDDEN: u64 = 0x8;
pub const SDL_WINDOW_RESIZABLE: u64 = 0x20;
pub const SDL_WINDOW_MAXIMIZED: u64 = 0x80;
pub const SDL_WINDOW_INPUT_FOCUS: u64 = 0x200;
pub const SDL_WINDOW_HIGH_PIXEL_DENSITY: u64 = 0x2000;
pub const SDL_WINDOW_VULKAN: u64 = 0x10000000;
pub const SDL_WINDOW_METAL: u64 = 0x20000000;

pub const SDL_WINDOWPOS_CENTERED: i32 = 0x2FFF0000u32 as i32; // SDL_video.h

pub const SDL_MESSAGEBOX_ERROR: u32 = 0x10; // SDL_messagebox.h

pub const SDL_FILEDIALOG_OPENFILE: i32 = 0; // SDL_dialog.h (SDL_FileDialogType)
pub const SDL_FILEDIALOG_OPENFOLDER: i32 = 2;

pub const SDL_GETEVENT: i32 = 2; // SDL_events.h (SDL_EventAction)

pub const SDL_SCANCODE_UNKNOWN: i32 = 0; // SDL_scancode.h
pub const SDL_SCANCODE_RETURN: i32 = 40;
pub const SDL_SCANCODE_F11: i32 = 68;
pub const SDL_KMOD_ALT: u16 = 0x0100 | 0x0200; // SDL_keycode.h, SDL_KMOD_LALT | SDL_KMOD_RALT
pub const SDL_KMOD_LCTRL: u16 = 0x0040;
pub const SDL_KMOD_RCTRL: u16 = 0x0080;
pub const SDL_KMOD_CTRL: u16 = SDL_KMOD_LCTRL | SDL_KMOD_RCTRL;
pub const SDL_KMOD_LSHIFT: u16 = 0x0001;
pub const SDL_KMOD_RSHIFT: u16 = 0x0002;
pub const SDL_KMOD_SHIFT: u16 = SDL_KMOD_LSHIFT | SDL_KMOD_RSHIFT;
pub const SDL_KMOD_LALT: u16 = 0x0100;
pub const SDL_KMOD_RALT: u16 = 0x0200;
pub const SDL_KMOD_LGUI: u16 = 0x0400;
pub const SDL_KMOD_RGUI: u16 = 0x0800;
pub const SDL_KMOD_GUI: u16 = SDL_KMOD_LGUI | SDL_KMOD_RGUI;
pub const SDL_KMOD_NUM: u16 = 0x1000;
pub const SDL_KMOD_CAPS: u16 = 0x2000;
pub const SDL_KMOD_SCROLL: u16 = 0x8000;
pub const SDL_BUTTON_LMASK: u32 = 1; // SDL_mouse.h

// Event types (`SDL_events.h`): the enum is sequential where noted; the offsets are the header's.
pub const SDL_EVENT_QUIT: u32 = 0x100;
pub const SDL_EVENT_TERMINATING: u32 = 0x101;
pub const SDL_EVENT_WILL_ENTER_BACKGROUND: u32 = 0x103;
pub const SDL_EVENT_DID_ENTER_BACKGROUND: u32 = 0x104;
pub const SDL_EVENT_WILL_ENTER_FOREGROUND: u32 = 0x105;
pub const SDL_EVENT_DISPLAY_ORIENTATION: u32 = 0x151;
pub const SDL_EVENT_DISPLAY_CURRENT_MODE_CHANGED: u32 = 0x156;
pub const SDL_EVENT_WINDOW_SHOWN: u32 = 0x202;
pub const SDL_EVENT_WINDOW_HIDDEN: u32 = 0x203;
pub const SDL_EVENT_WINDOW_EXPOSED: u32 = 0x204;
pub const SDL_EVENT_WINDOW_MOVED: u32 = 0x205;
pub const SDL_EVENT_WINDOW_RESIZED: u32 = 0x206;
pub const SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED: u32 = 0x207;
pub const SDL_EVENT_WINDOW_MINIMIZED: u32 = 0x209;
pub const SDL_EVENT_WINDOW_RESTORED: u32 = 0x20b;
pub const SDL_EVENT_WINDOW_FOCUS_GAINED: u32 = 0x20e;
pub const SDL_EVENT_WINDOW_CLOSE_REQUESTED: u32 = 0x210;
pub const SDL_EVENT_WINDOW_DISPLAY_CHANGED: u32 = 0x213;
pub const SDL_EVENT_WINDOW_DISPLAY_SCALE_CHANGED: u32 = 0x214;
pub const SDL_EVENT_WINDOW_OCCLUDED: u32 = 0x216;
pub const SDL_EVENT_WINDOW_ENTER_FULLSCREEN: u32 = 0x217;
pub const SDL_EVENT_WINDOW_LEAVE_FULLSCREEN: u32 = 0x218;
pub const SDL_EVENT_KEY_DOWN: u32 = 0x300;
pub const SDL_EVENT_FINGER_DOWN: u32 = 0x700;
pub const SDL_EVENT_FINGER_UP: u32 = 0x701;
pub const SDL_EVENT_FINGER_MOTION: u32 = 0x702;
pub const SDL_EVENT_FINGER_CANCELED: u32 = 0x703;
pub const SDL_EVENT_FIRST: u32 = 0;
pub const SDL_EVENT_LAST: u32 = 0xFFFF;

// Property names (`SDL_video.h`, `SDL_dialog.h`).
pub const SDL_PROP_WINDOW_CREATE_TITLE_STRING: &[u8] = b"SDL.window.create.title\0";
pub const SDL_PROP_WINDOW_CREATE_X_NUMBER: &[u8] = b"SDL.window.create.x\0";
pub const SDL_PROP_WINDOW_CREATE_Y_NUMBER: &[u8] = b"SDL.window.create.y\0";
pub const SDL_PROP_WINDOW_CREATE_WIDTH_NUMBER: &[u8] = b"SDL.window.create.width\0";
pub const SDL_PROP_WINDOW_CREATE_HEIGHT_NUMBER: &[u8] = b"SDL.window.create.height\0";
pub const SDL_PROP_WINDOW_CREATE_FLAGS_NUMBER: &[u8] = b"SDL.window.create.flags\0";
pub const SDL_PROP_WINDOW_WIN32_HWND_POINTER: &[u8] = b"SDL.window.win32.hwnd\0";
pub const SDL_PROP_FILE_DIALOG_WINDOW_POINTER: &[u8] = b"SDL.filedialog.window\0";
pub const SDL_PROP_FILE_DIALOG_TITLE_STRING: &[u8] = b"SDL.filedialog.title\0";
pub const SDL_PROP_FILE_DIALOG_FILTERS_POINTER: &[u8] = b"SDL.filedialog.filters\0";
pub const SDL_PROP_FILE_DIALOG_NFILTERS_NUMBER: &[u8] = b"SDL.filedialog.nfilters\0";

pub const SDL_HINT_VIDEO_DRIVER: &[u8] = b"SDL_VIDEO_DRIVER\0";
pub const SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS: &[u8] =
    b"SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS\0";

// Vulkan results (`vulkan_core.h`).
pub const VK_SUCCESS: i32 = 0;
pub const VK_ERROR_INITIALIZATION_FAILED: i32 = -3;
pub const VK_ERROR_EXTENSION_NOT_PRESENT: i32 = -7;
pub const VK_STRUCTURE_TYPE_METAL_SURFACE_CREATE_INFO_EXT: i32 = 1000217000;
pub const VK_EXT_METAL_SURFACE_EXTENSION_NAME: &[u8] = b"VK_EXT_metal_surface\0";

// ---- structs whose layout the loop reads ------------------------------------------------------

/// `SDL_DisplayMode` (`SDL_video.h`, SDL 3.4): display id, format, size, refresh rate, then a
/// private pointer. sdldisplay.h orders `w`, `h`, `pixel_density`, `refresh_rate`,
/// `refresh_rate_numerator`, `refresh_rate_denominator`, `internal`.
#[repr(C)]
#[allow(dead_code)]
pub struct SdlDisplayMode {
    pub display_id: u32,
    pub format: i32,
    pub w: i32,
    pub h: i32,
    pub pixel_density: f32,
    pub refresh_rate: f32,
    pub refresh_rate_numerator: i32,
    pub refresh_rate_denominator: i32,
    pub internal: *mut c_void,
}

/// `SDL_AudioSpec` (`SDL_audio.h`): format, channels and sample rate (SDL3's channels is an int).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct SdlAudioSpec {
    pub format: u32,
    pub channels: i32,
    pub freq: i32,
}

/// `SDL_Rect` (`SDL_rect.h`): four ints.
#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(dead_code)]
pub struct SdlRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// `SDL_WindowEvent` (`SDL_events.h`).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct SdlWindowEvent {
    pub type_: u32,
    pub reserved: u32,
    pub timestamp: u64,
    pub window_id: u32,
    pub data1: i32,
    pub data2: i32,
}

/// `SDL_KeyboardEvent` (`SDL_events.h`).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct SdlKeyboardEvent {
    pub type_: u32,
    pub reserved: u32,
    pub timestamp: u64,
    pub window_id: u32,
    pub which: u32,
    pub scancode: i32,
    pub key: u32,
    pub mod_: u16,
    pub raw: u16,
    pub down: bool,
    pub repeat: bool,
}

/// `SDL_TouchFingerEvent` (`SDL_events.h`): the iPad's fingers.
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct SdlTouchFingerEvent {
    pub type_: u32,
    pub reserved: u32,
    pub timestamp: u64,
    pub touch_id: u64,
    pub finger_id: u64,
    pub x: f32,
    pub y: f32,
    pub dx: f32,
    pub dy: f32,
    pub pressure: f32,
    pub window_id: u32,
}

/// `SDL_Event` (`SDL_events.h`): a union padded to 128 bytes (the header's `Uint8 padding[128]`,
/// needed for Visual C++/GCC ABI compatibility). The variants read below are the ones the loop
/// uses; the padding fixes the size the same way the header does.
#[repr(C)]
pub union SdlEvent {
    pub type_: u32,
    pub window: SdlWindowEvent,
    pub key: SdlKeyboardEvent,
    pub tfinger: SdlTouchFingerEvent,
    pub padding: [u8; 128],
}

/// `VkMetalSurfaceCreateInfoEXT` (`vulkan_metal.h`): sType, pNext, flags, and the CAMetalLayer.
#[cfg(any(target_os = "macos", target_os = "ios"))]
#[repr(C)]
pub struct VkMetalSurfaceCreateInfoEXT {
    pub s_type: i32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub p_layer: *const c_void,
}

const _: () = assert!(std::mem::size_of::<SdlEvent>() == 128);
const _: () = assert!(std::mem::align_of::<SdlEvent>() == 8);
const _: () = assert!(std::mem::size_of::<SdlAudioSpec>() == 12);
const _: () = assert!(std::mem::offset_of!(SdlAudioSpec, channels) == 4);
const _: () = assert!(std::mem::offset_of!(SdlAudioSpec, freq) == 8);
const _: () = assert!(std::mem::size_of::<SdlDisplayMode>() == 40);
const _: () = assert!(std::mem::size_of::<SdlRect>() == 16);
const _: () = assert!(std::mem::size_of::<SdlWindowEvent>() == 32);
const _: () = assert!(std::mem::size_of::<SdlKeyboardEvent>() == 40);
const _: () = assert!(std::mem::size_of::<SdlTouchFingerEvent>() == 56);
const _: () = assert!(std::mem::offset_of!(SdlWindowEvent, window_id) == 16);
const _: () = assert!(std::mem::offset_of!(SdlWindowEvent, data1) == 20);
const _: () = assert!(std::mem::offset_of!(SdlWindowEvent, data2) == 24);
const _: () = assert!(std::mem::offset_of!(SdlKeyboardEvent, scancode) == 24);
const _: () = assert!(std::mem::offset_of!(SdlKeyboardEvent, mod_) == 32);
const _: () = assert!(std::mem::offset_of!(SdlTouchFingerEvent, finger_id) == 24);
const _: () = assert!(std::mem::offset_of!(SdlTouchFingerEvent, x) == 32);
#[cfg(any(target_os = "macos", target_os = "ios"))]
const _: () = assert!(std::mem::size_of::<VkMetalSurfaceCreateInfoEXT>() == 32);
#[cfg(any(target_os = "macos", target_os = "ios"))]
const _: () = assert!(std::mem::offset_of!(VkMetalSurfaceCreateInfoEXT, p_layer) == 24);

// ---- SDL3 functions ---------------------------------------------------------------------------

#[cfg(acnh_sdl_host)]
extern "C" {
    pub fn SDL_GetError() -> *const c_char;
    pub fn SDL_SetHint(name: *const c_char, value: *const c_char) -> bool;
    pub fn SDL_Init(flags: u32) -> bool;

    pub fn SDL_CreateProperties() -> u32;
    pub fn SDL_DestroyProperties(props: u32);
    pub fn SDL_SetStringProperty(props: u32, name: *const c_char, value: *const c_char) -> bool;
    pub fn SDL_SetNumberProperty(props: u32, name: *const c_char, value: i64) -> bool;
    pub fn SDL_SetPointerProperty(props: u32, name: *const c_char, value: *mut c_void) -> bool;

    pub fn SDL_CreateWindow(title: *const c_char, w: i32, h: i32, flags: u64) -> *mut SdlWindow;
    pub fn SDL_CreateWindowWithProperties(props: u32) -> *mut SdlWindow;
    pub fn SDL_GetWindowSizeInPixels(window: *mut SdlWindow, w: *mut i32, h: *mut i32) -> bool;
    pub fn SDL_GetWindowSize(window: *mut SdlWindow, w: *mut i32, h: *mut i32) -> bool;
    pub fn SDL_GetWindowFlags(window: *mut SdlWindow) -> u64;
    pub fn SDL_GetWindowProperties(window: *mut SdlWindow) -> u32;
    pub fn SDL_RaiseWindow(window: *mut SdlWindow) -> bool;
    pub fn SDL_ShowWindow(window: *mut SdlWindow) -> bool;
    pub fn SDL_SetWindowPosition(window: *mut SdlWindow, x: i32, y: i32) -> bool;
    pub fn SDL_SetWindowFullscreen(window: *mut SdlWindow, on: bool) -> bool;
    pub fn SDL_GetPointerProperty(
        props: u32,
        name: *const c_char,
        default_value: *mut c_void,
    ) -> *mut c_void;

    // Audio (`SDL_audio.h`).
    pub fn SDL_OpenAudioDeviceStream(
        devid: u32,
        spec: *const SdlAudioSpec,
        callback: Option<SdlAudioStreamCallback>,
        userdata: *mut c_void,
    ) -> *mut SdlAudioStream;
    pub fn SDL_ResumeAudioStreamDevice(stream: *mut SdlAudioStream) -> bool;
    pub fn SDL_PauseAudioStreamDevice(stream: *mut SdlAudioStream) -> bool;
    pub fn SDL_PutAudioStreamData(
        stream: *mut SdlAudioStream,
        buf: *const c_void,
        len: i32,
    ) -> bool;

    pub fn SDL_GetDisplayForWindow(window: *mut SdlWindow) -> u32;
    pub fn SDL_GetCurrentDisplayMode(display: u32) -> *const SdlDisplayMode;
    pub fn SDL_GetDisplayName(display: u32) -> *const c_char;
    pub fn SDL_GetCurrentVideoDriver() -> *const c_char;

    pub fn SDL_ShowSimpleMessageBox(
        flags: u32,
        title: *const c_char,
        message: *const c_char,
        window: *mut SdlWindow,
    ) -> bool;
    pub fn SDL_OpenURL(url: *const c_char) -> bool;

    pub fn SDL_PollEvent(event: *mut SdlEvent) -> bool;
    // The iPad's lifecycle watch (`SDL_events.h`): the event constants are the header's.
    pub fn SDL_AddEventWatch(filter: SdlEventFilter, userdata: *mut c_void) -> bool;
    pub fn SDL_PumpEvents();
    pub fn SDL_PeepEvents(
        events: *mut SdlEvent,
        numevents: i32,
        action: i32,
        min: u32,
        max: u32,
    ) -> i32;
    pub fn SDL_Delay(ms: u32);

    pub fn SDL_Vulkan_LoadLibrary(path: *const c_char) -> bool;
    pub fn SDL_Vulkan_GetVkGetInstanceProcAddr() -> *mut c_void;
    pub fn SDL_Vulkan_GetInstanceExtensions(count: *mut u32) -> *const *const c_char;
    pub fn SDL_Vulkan_CreateSurface(
        window: *mut SdlWindow,
        instance: *mut c_void,
        allocator: *mut c_void,
        surface: *mut u64,
    ) -> bool;

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub fn SDL_Metal_CreateView(window: *mut SdlWindow) -> *mut c_void;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub fn SDL_Metal_GetLayer(view: *mut c_void) -> *mut c_void;

    pub fn SDL_ShowFileDialogWithProperties(
        kind: i32,
        callback: Option<extern "C" fn(*mut c_void, *const *const c_char, i32)>,
        userdata: *mut c_void,
        props: u32,
    );

    // Gamepads (`SDL_gamepad.h`, `SDL_joystick.h`, `SDL_guid.h`).
    pub fn SDL_GetGamepads(count: *mut i32) -> *mut i32;
    pub fn SDL_GetJoysticks(count: *mut i32) -> *mut i32;
    pub fn SDL_IsGamepad(instance_id: i32) -> bool;
    pub fn SDL_GetJoystickNameForID(instance_id: i32) -> *const c_char;
    pub fn SDL_GetJoystickVendorForID(instance_id: i32) -> u16;
    pub fn SDL_GetJoystickProductForID(instance_id: i32) -> u16;
    pub fn SDL_OpenGamepad(instance_id: i32) -> *mut SdlGamepad;
    pub fn SDL_CloseGamepad(gamepad: *mut SdlGamepad);
    pub fn SDL_GamepadConnected(gamepad: *mut SdlGamepad) -> bool;
    pub fn SDL_GetGamepadID(gamepad: *mut SdlGamepad) -> i32;
    pub fn SDL_GetGamepadName(gamepad: *mut SdlGamepad) -> *const c_char;
    pub fn SDL_GetGamepadType(gamepad: *mut SdlGamepad) -> i32;
    pub fn SDL_GetGamepadVendor(gamepad: *mut SdlGamepad) -> u16;
    pub fn SDL_GetGamepadProduct(gamepad: *mut SdlGamepad) -> u16;
    pub fn SDL_GetGamepadGUIDForID(instance_id: i32) -> SdlGuid;
    pub fn SDL_GUIDToString(guid: SdlGuid, out: *mut c_char, cap: i32);
    pub fn SDL_GetGamepadStringForType(type_: i32) -> *const c_char;
    pub fn SDL_GetGamepadNameForID(instance_id: i32) -> *const c_char;
    pub fn SDL_GetGamepadTypeForID(instance_id: i32) -> i32;
    pub fn SDL_GetGamepadVendorForID(instance_id: i32) -> u16;
    pub fn SDL_GetGamepadButton(gamepad: *mut SdlGamepad, button: i32) -> bool;
    pub fn SDL_GetGamepadAxis(gamepad: *mut SdlGamepad, axis: i32) -> i16;
    pub fn SDL_SetGamepadPlayerIndex(gamepad: *mut SdlGamepad, index: i32) -> bool;
    pub fn SDL_RumbleGamepad(
        gamepad: *mut SdlGamepad,
        low_frequency_rumble: u16,
        high_frequency_rumble: u16,
        duration_ms: u32,
    ) -> bool;

    // Keyboard and mouse (`SDL_keyboard.h`, `SDL_mouse.h`, `SDL_timer.h`).
    pub fn SDL_GetScancodeFromName(name: *const c_char) -> i32;
    pub fn SDL_GetKeyboardState(numkeys: *mut i32) -> *const bool;
    pub fn SDL_GetTicks() -> u64;
    pub fn SDL_StartTextInput(window: *mut SdlWindow) -> bool;
    pub fn SDL_StopTextInput(window: *mut SdlWindow) -> bool;
    pub fn SDL_GetModState() -> u16;
    pub fn SDL_GetMouseState(x: *mut f32, y: *mut f32) -> u32;
    pub fn SDL_free(mem: *mut c_void);
}

/// Without `--cfg acnh_sdl_host` (workspace builds and tests) nothing links SDL: these stand in.
#[cfg(not(acnh_sdl_host))]
#[allow(unused_variables, clippy::missing_safety_doc)]
mod stubs {
    use super::*;
    pub unsafe fn SDL_GetError() -> *const c_char {
        std::ptr::null()
    }
    pub unsafe fn SDL_SetHint(_name: *const c_char, _value: *const c_char) -> bool {
        false
    }
    pub unsafe fn SDL_Init(_flags: u32) -> bool {
        false
    }
    pub unsafe fn SDL_CreateProperties() -> u32 {
        0
    }
    pub unsafe fn SDL_DestroyProperties(_props: u32) {}
    pub unsafe fn SDL_SetStringProperty(
        _props: u32,
        _name: *const c_char,
        _value: *const c_char,
    ) -> bool {
        false
    }
    pub unsafe fn SDL_SetNumberProperty(_props: u32, _name: *const c_char, _value: i64) -> bool {
        false
    }
    pub unsafe fn SDL_SetPointerProperty(
        _props: u32,
        _name: *const c_char,
        _value: *mut c_void,
    ) -> bool {
        false
    }
    pub unsafe fn SDL_CreateWindow(
        _title: *const c_char,
        _w: i32,
        _h: i32,
        _flags: u64,
    ) -> *mut SdlWindow {
        std::ptr::null_mut()
    }
    pub unsafe fn SDL_CreateWindowWithProperties(_props: u32) -> *mut SdlWindow {
        std::ptr::null_mut()
    }
    pub unsafe fn SDL_GetWindowSizeInPixels(
        _window: *mut SdlWindow,
        _w: *mut i32,
        _h: *mut i32,
    ) -> bool {
        false
    }
    pub unsafe fn SDL_GetWindowSize(_window: *mut SdlWindow, _w: *mut i32, _h: *mut i32) -> bool {
        false
    }
    pub unsafe fn SDL_GetWindowFlags(_window: *mut SdlWindow) -> u64 {
        0
    }
    pub unsafe fn SDL_GetWindowProperties(_window: *mut SdlWindow) -> u32 {
        0
    }
    pub unsafe fn SDL_RaiseWindow(_window: *mut SdlWindow) -> bool {
        false
    }
    pub unsafe fn SDL_ShowWindow(_window: *mut SdlWindow) -> bool {
        false
    }
    pub unsafe fn SDL_SetWindowPosition(_window: *mut SdlWindow, _x: i32, _y: i32) -> bool {
        false
    }
    pub unsafe fn SDL_SetWindowFullscreen(_window: *mut SdlWindow, _on: bool) -> bool {
        false
    }
    pub unsafe fn SDL_GetPointerProperty(
        props: u32,
        _name: *const c_char,
        _default_value: *mut c_void,
    ) -> *mut c_void {
        std::ptr::null_mut()
    }
    pub unsafe fn SDL_OpenAudioDeviceStream(
        _devid: u32,
        _spec: *const SdlAudioSpec,
        _callback: Option<SdlAudioStreamCallback>,
        _userdata: *mut c_void,
    ) -> *mut SdlAudioStream {
        std::ptr::null_mut()
    }
    pub unsafe fn SDL_ResumeAudioStreamDevice(_stream: *mut SdlAudioStream) -> bool {
        false
    }
    pub unsafe fn SDL_PauseAudioStreamDevice(_stream: *mut SdlAudioStream) -> bool {
        false
    }
    pub unsafe fn SDL_PutAudioStreamData(
        _stream: *mut SdlAudioStream,
        _buf: *const c_void,
        _len: i32,
    ) -> bool {
        false
    }
    pub unsafe fn SDL_GetDisplayForWindow(_window: *mut SdlWindow) -> u32 {
        0
    }
    pub unsafe fn SDL_GetCurrentDisplayMode(_display: u32) -> *const SdlDisplayMode {
        std::ptr::null()
    }
    pub unsafe fn SDL_GetDisplayName(_display: u32) -> *const c_char {
        std::ptr::null()
    }
    pub unsafe fn SDL_GetCurrentVideoDriver() -> *const c_char {
        std::ptr::null()
    }
    pub unsafe fn SDL_ShowSimpleMessageBox(
        flags: u32,
        _title: *const c_char,
        _message: *const c_char,
        _window: *mut SdlWindow,
    ) -> bool {
        false
    }
    pub unsafe fn SDL_OpenURL(_url: *const c_char) -> bool {
        false
    }
    pub unsafe fn SDL_PollEvent(_event: *mut SdlEvent) -> bool {
        false
    }
    pub unsafe fn SDL_AddEventWatch(_filter: SdlEventFilter, _userdata: *mut c_void) -> bool {
        false
    }
    pub unsafe fn SDL_PumpEvents() {}
    pub unsafe fn SDL_PeepEvents(
        events: *mut SdlEvent,
        _numevents: i32,
        _action: i32,
        _min: u32,
        _max: u32,
    ) -> i32 {
        0
    }
    pub unsafe fn SDL_Delay(_ms: u32) {}
    pub unsafe fn SDL_Vulkan_LoadLibrary(_path: *const c_char) -> bool {
        false
    }
    pub unsafe fn SDL_Vulkan_GetVkGetInstanceProcAddr() -> *mut c_void {
        std::ptr::null_mut()
    }
    pub unsafe fn SDL_Vulkan_GetInstanceExtensions(_count: *mut u32) -> *const *const c_char {
        std::ptr::null()
    }
    pub unsafe fn SDL_Vulkan_CreateSurface(
        window: *mut SdlWindow,
        _instance: *mut c_void,
        _allocator: *mut c_void,
        _surface: *mut u64,
    ) -> bool {
        false
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub unsafe fn SDL_Metal_CreateView(_window: *mut SdlWindow) -> *mut c_void {
        std::ptr::null_mut()
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub unsafe fn SDL_Metal_GetLayer(_view: *mut c_void) -> *mut c_void {
        std::ptr::null_mut()
    }
    pub unsafe fn SDL_ShowFileDialogWithProperties(
        kind: i32,
        _callback: Option<extern "C" fn(*mut c_void, *const *const c_char, i32)>,
        _userdata: *mut c_void,
        _props: u32,
    ) {
    }

    pub unsafe fn SDL_GetGamepads(_count: *mut i32) -> *mut i32 {
        std::ptr::null_mut()
    }
    pub unsafe fn SDL_GetJoysticks(_count: *mut i32) -> *mut i32 {
        std::ptr::null_mut()
    }
    pub unsafe fn SDL_IsGamepad(_instance_id: i32) -> bool {
        false
    }
    pub unsafe fn SDL_GetJoystickNameForID(_instance_id: i32) -> *const c_char {
        std::ptr::null()
    }
    pub unsafe fn SDL_GetJoystickVendorForID(_instance_id: i32) -> u16 {
        0
    }
    pub unsafe fn SDL_GetJoystickProductForID(_instance_id: i32) -> u16 {
        0
    }
    pub unsafe fn SDL_OpenGamepad(_instance_id: i32) -> *mut SdlGamepad {
        std::ptr::null_mut()
    }
    pub unsafe fn SDL_CloseGamepad(_gamepad: *mut SdlGamepad) {}
    pub unsafe fn SDL_GamepadConnected(_gamepad: *mut SdlGamepad) -> bool {
        false
    }
    pub unsafe fn SDL_GetGamepadID(_gamepad: *mut SdlGamepad) -> i32 {
        0
    }
    pub unsafe fn SDL_GetGamepadName(_gamepad: *mut SdlGamepad) -> *const c_char {
        std::ptr::null()
    }
    pub unsafe fn SDL_GetGamepadType(_gamepad: *mut SdlGamepad) -> i32 {
        0
    }
    pub unsafe fn SDL_GetGamepadVendor(_gamepad: *mut SdlGamepad) -> u16 {
        0
    }
    pub unsafe fn SDL_GetGamepadProduct(_gamepad: *mut SdlGamepad) -> u16 {
        0
    }
    pub unsafe fn SDL_GetGamepadGUIDForID(_instance_id: i32) -> SdlGuid {
        SdlGuid::default()
    }
    pub unsafe fn SDL_GUIDToString(_guid: SdlGuid, _out: *mut c_char, _cap: i32) {}
    pub unsafe fn SDL_GetGamepadStringForType(_type_: i32) -> *const c_char {
        std::ptr::null()
    }
    pub unsafe fn SDL_GetGamepadNameForID(_instance_id: i32) -> *const c_char {
        std::ptr::null()
    }
    pub unsafe fn SDL_GetGamepadTypeForID(_instance_id: i32) -> i32 {
        0
    }
    pub unsafe fn SDL_GetGamepadVendorForID(_instance_id: i32) -> u16 {
        0
    }
    pub unsafe fn SDL_GetGamepadButton(_gamepad: *mut SdlGamepad, _button: i32) -> bool {
        false
    }
    pub unsafe fn SDL_GetGamepadAxis(_gamepad: *mut SdlGamepad, _axis: i32) -> i16 {
        0
    }
    pub unsafe fn SDL_SetGamepadPlayerIndex(_gamepad: *mut SdlGamepad, _index: i32) -> bool {
        false
    }
    pub unsafe fn SDL_RumbleGamepad(
        _gamepad: *mut SdlGamepad,
        _low_frequency_rumble: u16,
        _high_frequency_rumble: u16,
        _duration_ms: u32,
    ) -> bool {
        false
    }
    pub unsafe fn SDL_GetScancodeFromName(_name: *const c_char) -> i32 {
        0
    }
    pub unsafe fn SDL_GetKeyboardState(_numkeys: *mut i32) -> *const bool {
        std::ptr::null()
    }
    pub unsafe fn SDL_GetTicks() -> u64 {
        0
    }
    pub unsafe fn SDL_StartTextInput(_window: *mut SdlWindow) -> bool {
        false
    }
    pub unsafe fn SDL_StopTextInput(_window: *mut SdlWindow) -> bool {
        false
    }
    pub unsafe fn SDL_GetModState() -> u16 {
        0
    }
    pub unsafe fn SDL_GetMouseState(_x: *mut f32, _y: *mut f32) -> u32 {
        0
    }
    pub unsafe fn SDL_free(_mem: *mut c_void) {}
}
#[cfg(not(acnh_sdl_host))]
pub use stubs::*;

/// The one `vkCreateMetalSurfaceEXT` the Mac/iPad surface hand-off needs.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub type PfnVkCreateMetalSurfaceExt = unsafe extern "C" fn(
    instance: *mut c_void,
    create_info: *const VkMetalSurfaceCreateInfoEXT,
    allocator: *mut c_void,
    surface: *mut u64,
) -> i32;

/// The message from `SDL_GetError`, for the log.
pub fn sdl_error() -> String {
    // SAFETY: SDL_GetError returns a NUL-terminated string valid until the next SDL call on this
    // thread; it is only read here, immediately.
    let ptr = unsafe { SDL_GetError() };
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: as above: non-null, NUL-terminated, and read immediately.
    unsafe { std::ffi::CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}
