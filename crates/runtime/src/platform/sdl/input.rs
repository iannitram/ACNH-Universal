//! SDL3 gamepads, the keyboard as USB usages and the mouse as the touch screen, moved from
//! `runtime/src/platform_sdl_wrapper.cpp`, `platform_linux_wrapper.cpp` and
//! `platform_mac_wrapper.cpp`.
//!
//! The loop calls [`sample_input`] each turn, on the main thread, before the game reads its pad.
//! The sample is kept in a snapshot [`read_pad`] copies (from any thread); players 2.. on Linux and
//! macOS get one controller each through [`read_player_pad`]. Rumble is queued by the HLE thread and
//! sent at the next turn.
//!
//! The keyboard rule (`PadKeys`, upstream `runtime/src/pad_keys.h`) is here for every host; the
//! iPad's C++ input keeps its `PadKeys` interface and calls these exports.

use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::input::{key_types, AcnhPadState};
use crate::sync::LockExt;

use super::sys::*;

/// The SDL gamepad and keyboard, or the iPad's own C++ input (which has its drawn touch controls).
#[cfg(target_os = "ios")]
pub(super) fn sample_input() {
    // SAFETY: the iPad host samples its own touch, gamepad and keyboard state on this thread.
    unsafe { super::acnh_platform_host_sample_input() };
}

// ---- the keyboard's typing rule (upstream pad_keys.h) -----------------------------------------

const PAD_KEYS: usize = SDL_SCANCODE_COUNT as usize;

#[derive(Clone, Copy, Default)]
struct PadKey {
    held: bool,
    typed: bool,
    button: bool,
    /// When it was pressed, and the frame the game had presented then.
    ms: u64,
    frame: u64,
}

/// A key that types may be the first letter of the game's text entry, which must not press a pad
/// button too. Until the game says it types, the only sign is that it turned a key into a
/// character; a held key is a button only after 120 ms and two frames, and never if it typed.
struct PadKeys {
    keys: [PadKey; PAD_KEYS],
}

impl Default for PadKeys {
    fn default() -> Self {
        Self {
            keys: [PadKey::default(); PAD_KEYS],
        }
    }
}

impl PadKeys {
    fn update(
        &mut self,
        held: Option<&[bool]>,
        now_ms: u64,
        frame: u64,
        known: bool,
        typing: bool,
    ) {
        for (index, key) in self.keys.iter_mut().enumerate() {
            let is_held = held.is_some_and(|h| h.get(index).copied().unwrap_or(false));
            if !is_held {
                *key = PadKey::default();
                continue;
            }
            if !key.held {
                *key = PadKey {
                    held: true,
                    typed: false,
                    button: false,
                    ms: now_ms,
                    frame,
                };
            }
            key.typed |= typing;
            key.button = !key_types(index as i32)
                || (!key.typed
                    && (known || (now_ms.saturating_sub(key.ms) >= 120 && frame >= key.frame + 2)));
        }
    }

    fn held(&self, key: i32) -> bool {
        key > 0 && (key as usize) < PAD_KEYS && self.keys[key as usize].held
    }

    fn button(&self, key: i32) -> bool {
        key > 0 && (key as usize) < PAD_KEYS && self.keys[key as usize].button
    }
}

static G_KEYS: Mutex<PadKeys> = Mutex::new(PadKeys {
    keys: [PadKey {
        held: false,
        typed: false,
        button: false,
        ms: 0,
        frame: 0,
    }; PAD_KEYS],
});

/// The iPad host's C++ `PadKeys` object: a Rust one behind an opaque pointer.
#[no_mangle]
pub extern "C" fn acnh_platform_pad_keys_new() -> *mut c_void {
    Box::into_raw(Box::new(PadKeys::default())).cast()
}

/// # Safety
/// `keys` must be null or the pointer [`acnh_platform_pad_keys_new`] returned, once.
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_pad_keys_free(keys: *mut c_void) {
    if keys.is_null() {
        return;
    }
    // SAFETY: the caller passes a pointer this module made with `Box::into_raw`, freed once.
    unsafe { drop(Box::from_raw(keys.cast::<PadKeys>())) };
}

/// # Safety
/// `keys` must be the pointer [`acnh_platform_pad_keys_new`] returned; `held` null or 512 bools.
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_pad_keys_update(
    keys: *mut c_void,
    held: *const bool,
    now_ms: u64,
    frame: u64,
    known: bool,
    typing: bool,
) {
    if keys.is_null() {
        return;
    }
    // SAFETY: `keys` is a live pointer from this module; `held` is null or the caller's 512 bools.
    let keys = unsafe { &mut *keys.cast::<PadKeys>() };
    let held = if held.is_null() {
        None
    } else {
        // SAFETY: non-null and, per the caller, 512 bools.
        Some(unsafe { std::slice::from_raw_parts(held, PAD_KEYS) })
    };
    keys.update(held, now_ms, frame, known, typing);
}

/// # Safety
/// `keys` must be the pointer [`acnh_platform_pad_keys_new`] returned.
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_pad_keys_held(keys: *const c_void, key: i32) -> bool {
    if keys.is_null() {
        return false;
    }
    // SAFETY: `keys` is a live pointer from this module.
    unsafe { (*keys.cast::<PadKeys>()).held(key) }
}

/// # Safety
/// `keys` must be the pointer [`acnh_platform_pad_keys_new`] returned.
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_pad_keys_button(keys: *const c_void, key: i32) -> bool {
    if keys.is_null() {
        return false;
    }
    // SAFETY: `keys` is a live pointer from this module.
    unsafe { (*keys.cast::<PadKeys>()).button(key) }
}

// ---- the desktop sampling ---------------------------------------------------------------------

#[cfg(not(target_os = "ios"))]
mod desktop {
    use super::*;
    use crate::ffi::host_log;
    use crate::input::{
        K_A, K_B, K_DOWN, K_L, K_LEFT, K_MAX_PLAYERS, K_MINUS, K_PLUS, K_R, K_RIGHT, K_STICK_L,
        K_STICK_MAX, K_STICK_R, K_UP, K_X, K_Y, K_ZL, K_ZR,
    };

    /// cbindgen:ignore
    #[allow(dead_code, unused_doc_comments)]
    extern "C" {
        /// `nx::ui::ui_key_buttons`.
        fn acnh_platform_input_ui_key_buttons(key: i32) -> u64;
        /// `nx::ui::ui_text_field`.
        fn acnh_platform_input_ui_text_field() -> bool;
        /// `nx::ui::ui_visible`.
        fn acnh_platform_input_ui_visible() -> bool;
        /// `nx::ui::ui_pad`.
        fn acnh_platform_input_ui_pad(buttons: u64, lx: i32, ly: i32, own: u64) -> bool;
        /// `nx::ui::ui_filter_game_buttons`.
        fn acnh_platform_input_ui_filter_game_buttons(buttons: u64, captured: bool) -> u64;
        /// `nx::ui::amiibo_importer_poll`.
        fn acnh_platform_input_amiibo_poll();
        /// `nx::nfp_host::poll`.
        fn acnh_platform_input_nfp_poll();
    }

    /// Input options from config.ini, re-read when the config changes.
    #[derive(Clone)]
    struct InputOptions {
        xbox_layout: bool,
        layout_auto: bool,
        deadzone: i32,
        keys: [i32; 22],
        keys2: [i32; 22],
    }

    const KEY_NAMES: [(&str, &str); 22] = [
        ("move_up", "W"),
        ("move_down", "S"),
        ("move_left", "A"),
        ("move_right", "D"),
        ("cam_up", "I"),
        ("cam_down", "K"),
        ("cam_left", "J"),
        ("cam_right", "L"),
        ("a", "Space"),
        ("b", "Left Shift"),
        ("x", "X"),
        ("y", "F"),
        ("l", "Q"),
        ("r", "E"),
        ("zl", "Z"),
        ("zr", "C"),
        ("plus", "Return"),
        ("minus", "Escape"),
        ("dpad_up", "Up"),
        ("dpad_down", "Down"),
        ("dpad_left", "Left"),
        ("dpad_right", "Right"),
    ];

    /// The 14 buttons bound after the eight directions.
    const KEY_BITS: [u64; 14] = [
        K_A, K_B, K_X, K_Y, K_L, K_R, K_ZL, K_ZR, K_PLUS, K_MINUS, K_UP, K_DOWN, K_LEFT, K_RIGHT,
    ];

    /// In the text entry only the cursor, confirm and delete stay on the pad.
    const CURSOR_KEYS: [(i32, u64); 7] = [
        (SDL_SCANCODE_UP, K_UP),
        (SDL_SCANCODE_DOWN, K_DOWN),
        (SDL_SCANCODE_LEFT, K_LEFT),
        (SDL_SCANCODE_RIGHT, K_RIGHT),
        (SDL_SCANCODE_RETURN, K_PLUS),
        (SDL_SCANCODE_KP_ENTER, K_PLUS),
        (SDL_SCANCODE_BACKSPACE, K_B),
    ];

    fn default_key_scancodes() -> [i32; 22] {
        [
            SDL_SCANCODE_W,
            SDL_SCANCODE_S,
            SDL_SCANCODE_A,
            SDL_SCANCODE_D,
            SDL_SCANCODE_I,
            SDL_SCANCODE_K,
            SDL_SCANCODE_J,
            SDL_SCANCODE_L,
            SDL_SCANCODE_SPACE,
            SDL_SCANCODE_LSHIFT,
            SDL_SCANCODE_X,
            SDL_SCANCODE_F,
            SDL_SCANCODE_Q,
            SDL_SCANCODE_E,
            SDL_SCANCODE_Z,
            SDL_SCANCODE_C,
            SDL_SCANCODE_RETURN,
            SDL_SCANCODE_ESCAPE,
            SDL_SCANCODE_UP,
            SDL_SCANCODE_DOWN,
            SDL_SCANCODE_LEFT,
            SDL_SCANCODE_RIGHT,
        ]
    }

    fn scancode_from_name(name: &str) -> i32 {
        let Ok(name) = CString::new(name) else {
            return SDL_SCANCODE_UNKNOWN;
        };
        // SAFETY: the name is NUL-terminated and lives for the call.
        unsafe { SDL_GetScancodeFromName(name.as_ptr()) }
    }

    fn input_options() -> InputOptions {
        static CACHE: Mutex<Option<(u64, InputOptions)>> = Mutex::new(None);
        let generation = crate::config::config_generation();
        {
            let cache = CACHE.lock_or_recover();
            if let Some((gen, options)) = cache.as_ref() {
                if *gen == generation {
                    return options.clone();
                }
            }
        }
        let layout = crate::config::config_get("input.layout", "auto");
        let defaults = default_key_scancodes();
        let mut options = InputOptions {
            xbox_layout: layout == "xbox",
            layout_auto: layout != "xbox" && layout != "console",
            deadzone: crate::config::config_get_int("input.deadzone", 24).clamp(5, 50) * 32767
                / 100,
            keys: [SDL_SCANCODE_UNKNOWN; 22],
            keys2: [SDL_SCANCODE_UNKNOWN; 22],
        };
        for (k, (name, _)) in KEY_NAMES.iter().enumerate() {
            let configured =
                crate::config::config_get(&format!("input.key.{name}"), KEY_NAMES[k].1);
            let scancode = scancode_from_name(&configured);
            options.keys[k] = if scancode != SDL_SCANCODE_UNKNOWN {
                scancode
            } else {
                defaults[k]
            };
            let second = crate::config::config_get(&format!("input.key2.{name}"), "");
            options.keys2[k] = scancode_from_name(&second);
        }
        *CACHE.lock_or_recover() = Some((generation, options.clone()));
        options
    }

    // ---- the pad map --------------------------------------------------------------------------

    #[derive(Clone, Copy, Default)]
    struct PadReading {
        south: bool,
        east: bool,
        west: bool,
        north: bool,
        back: bool,
        guide: bool,
        start: bool,
        left_stick: bool,
        right_stick: bool,
        left_shoulder: bool,
        right_shoulder: bool,
        dpad_up: bool,
        dpad_down: bool,
        dpad_left: bool,
        dpad_right: bool,
        left_x: i32,
        left_y: i32,
        right_x: i32,
        right_y: i32,
        left_trigger: i32,
        right_trigger: i32,
    }

    fn axis_value(value: i32, deadzone: i32, invert: bool) -> i32 {
        if value > -deadzone && value < deadzone {
            return 0;
        }
        let value = value.clamp(-K_STICK_MAX, K_STICK_MAX);
        if invert {
            -value
        } else {
            value
        }
    }

    /// SDL names the face buttons by position. The console layout keeps the game's A on the right
    /// (Nintendo's own pads); the Xbox layout puts it on the bottom, where Xbox and PlayStation
    /// players expect confirm.
    fn map_pad(reading: &PadReading, bottom_confirm: bool, deadzone: i32) -> AcnhPadState {
        let mut p = AcnhPadState::default();
        if reading.north {
            p.buttons |= K_X;
        }
        if reading.west {
            p.buttons |= K_Y;
        }
        if reading.left_shoulder {
            p.buttons |= K_L;
        }
        if reading.right_shoulder {
            p.buttons |= K_R;
        }
        if reading.start {
            p.buttons |= K_PLUS;
        }
        if reading.back {
            p.buttons |= K_MINUS;
        }
        if reading.left_stick {
            p.buttons |= K_STICK_L;
        }
        if reading.right_stick {
            p.buttons |= K_STICK_R;
        }
        if reading.dpad_left {
            p.buttons |= K_LEFT;
        }
        if reading.dpad_up {
            p.buttons |= K_UP;
        }
        if reading.dpad_right {
            p.buttons |= K_RIGHT;
        }
        if reading.dpad_down {
            p.buttons |= K_DOWN;
        }
        if if bottom_confirm {
            reading.south
        } else {
            reading.east
        } {
            p.buttons |= K_A;
        }
        if if bottom_confirm {
            reading.east
        } else {
            reading.south
        } {
            p.buttons |= K_B;
        }
        if reading.left_trigger > 12000 {
            p.buttons |= K_ZL;
        }
        if reading.right_trigger > 12000 {
            p.buttons |= K_ZR;
        }
        p.lx = axis_value(reading.left_x, deadzone, false);
        // SDL: down is positive; Horizon: up is positive.
        p.ly = axis_value(reading.left_y, deadzone, true);
        p.rx = axis_value(reading.right_x, deadzone, false);
        p.ry = axis_value(reading.right_y, deadzone, true);
        p
    }

    /// Nintendo's own pads (a Switch Pro Controller, Joy-Cons), by SDL's name for their type or
    /// Nintendo's USB vendor id (adapters and licensed pads typed "standard").
    fn nintendo_pad_by(type_name: &str, vendor: u16) -> bool {
        type_name.starts_with("switch") || type_name.starts_with("joycon") || vendor == 0x057e
    }

    fn type_name(type_: i32) -> String {
        // SAFETY: SDL owns the returned name; it is read immediately.
        cstr_or_empty(unsafe { SDL_GetGamepadStringForType(type_) })
    }

    fn nintendo_pad(pad: *mut SdlGamepad) -> bool {
        if pad.is_null() {
            return false;
        }
        // SAFETY: `pad` is an open SDL gamepad.
        let (type_, vendor) = unsafe { (SDL_GetGamepadType(pad), SDL_GetGamepadVendor(pad)) };
        nintendo_pad_by(&type_name(type_), vendor)
    }

    fn kind_of_type(type_name: &str, type_: i32, vendor: u16) -> &'static str {
        if nintendo_pad_by(type_name, vendor) {
            return "switch";
        }
        match type_ {
            SDL_GAMEPAD_TYPE_XBOX360 | SDL_GAMEPAD_TYPE_XBOXONE => "xbox",
            SDL_GAMEPAD_TYPE_PS3 | SDL_GAMEPAD_TYPE_PS4 | SDL_GAMEPAD_TYPE_PS5 => "playstation",
            _ => "generic",
        }
    }

    fn cstr_or_empty(ptr: *const c_char) -> String {
        if ptr.is_null() {
            return String::new();
        }
        // SAFETY: non-null, NUL-terminated, read immediately.
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }

    fn pad_name(pad: *mut SdlGamepad) -> String {
        // SAFETY: `pad` is an open SDL gamepad; SDL owns the name.
        let name = cstr_or_empty(unsafe { SDL_GetGamepadName(pad) });
        if name.is_empty() {
            String::from("?")
        } else {
            name
        }
    }

    // ---- the gamepads -------------------------------------------------------------------------

    struct Pads {
        pads: [usize; K_MAX_PLAYERS],
        waiting: Vec<usize>,
        joining: [bool; K_MAX_PLAYERS],
    }

    impl Pads {
        const fn new() -> Self {
            Self {
                pads: [0; K_MAX_PLAYERS],
                waiting: Vec::new(),
                joining: [false; K_MAX_PLAYERS],
            }
        }
    }

    static PADS: Mutex<Pads> = Mutex::new(Pads::new());
    static GAMEPAD: AtomicUsize = AtomicUsize::new(0);
    static SCAN_NEXT_NS: AtomicU64 = AtomicU64::new(0);
    static SNAPSHOT: Mutex<AcnhPadState> = Mutex::new(AcnhPadState {
        buttons: 0,
        lx: 0,
        ly: 0,
        rx: 0,
        ry: 0,
    });

    struct PlayerStates {
        states: [AcnhPadState; K_MAX_PLAYERS],
        on: [bool; K_MAX_PLAYERS],
    }

    impl PlayerStates {
        const fn new() -> Self {
            Self {
                states: [AcnhPadState {
                    buttons: 0,
                    lx: 0,
                    ly: 0,
                    rx: 0,
                    ry: 0,
                }; K_MAX_PLAYERS],
                on: [false; K_MAX_PLAYERS],
            }
        }
    }

    static PLAYERS: Mutex<PlayerStates> = Mutex::new(PlayerStates::new());

    struct PadInfo {
        set: bool,
        kind: String,
        name: String,
    }

    static INFO: Mutex<PadInfo> = Mutex::new(PadInfo {
        set: false,
        kind: String::new(),
        name: String::new(),
    });

    static TEXT_ON: AtomicBool = AtomicBool::new(false);
    static RUMBLE_REQUEST: Mutex<Option<(u16, u16, u32)>> = Mutex::new(None);

    fn read_gamepad(pad: *mut SdlGamepad, opt: &InputOptions, p: &mut AcnhPadState, guide: bool) {
        // SAFETY: `pad` is an open SDL gamepad; the calls only read it.
        let button = |b| unsafe { SDL_GetGamepadButton(pad, b) };
        // SAFETY: as above.
        let axis = |a| unsafe { SDL_GetGamepadAxis(pad, a) as i32 };
        let reading = PadReading {
            south: button(SDL_GAMEPAD_BUTTON_SOUTH),
            east: button(SDL_GAMEPAD_BUTTON_EAST),
            west: button(SDL_GAMEPAD_BUTTON_WEST),
            north: button(SDL_GAMEPAD_BUTTON_NORTH),
            back: button(SDL_GAMEPAD_BUTTON_BACK),
            guide: button(SDL_GAMEPAD_BUTTON_GUIDE),
            start: button(SDL_GAMEPAD_BUTTON_START),
            left_stick: button(SDL_GAMEPAD_BUTTON_LEFT_STICK),
            right_stick: button(SDL_GAMEPAD_BUTTON_RIGHT_STICK),
            left_shoulder: button(SDL_GAMEPAD_BUTTON_LEFT_SHOULDER),
            right_shoulder: button(SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER),
            dpad_up: button(SDL_GAMEPAD_BUTTON_DPAD_UP),
            dpad_down: button(SDL_GAMEPAD_BUTTON_DPAD_DOWN),
            dpad_left: button(SDL_GAMEPAD_BUTTON_DPAD_LEFT),
            dpad_right: button(SDL_GAMEPAD_BUTTON_DPAD_RIGHT),
            left_x: axis(SDL_GAMEPAD_AXIS_LEFTX),
            left_y: axis(SDL_GAMEPAD_AXIS_LEFTY),
            right_x: axis(SDL_GAMEPAD_AXIS_RIGHTX),
            right_y: axis(SDL_GAMEPAD_AXIS_RIGHTY),
            left_trigger: axis(SDL_GAMEPAD_AXIS_LEFT_TRIGGER),
            right_trigger: axis(SDL_GAMEPAD_AXIS_RIGHT_TRIGGER),
        };
        let bottom_confirm = if opt.layout_auto {
            !nintendo_pad(pad)
        } else {
            opt.xbox_layout
        };
        let mut state = map_pad(&reading, bottom_confirm, opt.deadzone);
        // The Guide/Home button opens the settings screen, as Minus+Plus does (ui_pad).
        if guide && reading.guide {
            state.buttons |= K_PLUS | K_MINUS;
        }
        *p = state;
    }

    fn cache_info(pad: usize) {
        let (kind, name) = if pad == 0 {
            (String::new(), String::new())
        } else {
            let pad = pad as *mut SdlGamepad;
            // SAFETY: `pad` is an open gamepad.
            let type_ = unsafe { SDL_GetGamepadType(pad) };
            // SAFETY: as above.
            let vendor = unsafe { SDL_GetGamepadVendor(pad) };
            // SAFETY: `pad` is an open SDL gamepad; SDL owns the name.
            let name = cstr_or_empty(unsafe { SDL_GetGamepadName(pad) });
            (
                kind_of_type(&type_name(type_), type_, vendor).to_string(),
                name,
            )
        };
        let mut info = INFO.lock_or_recover();
        info.kind = kind;
        info.name = name;
        info.set = true;
    }

    /// Controllers join as on the console: one that connects waits, the first to press a button
    /// becomes player 1, the next player 2, and so on; each keeps its player while connected. The
    /// press that joins is kept from the game until it is released.
    fn sample_gamepads(opt: &InputOptions, players: &mut [AcnhPadState; K_MAX_PLAYERS]) {
        let mut pads = PADS.lock_or_recover();
        for k in 0..K_MAX_PLAYERS {
            let pad = pads.pads[k];
            // SAFETY: `pad` is null or an open gamepad.
            if pad != 0 && !(unsafe { SDL_GamepadConnected(pad as *mut SdlGamepad) }) {
                host_log(&format!(
                    "input: player {}'s controller disconnected",
                    k + 1
                ));
                // SAFETY: it was open and is not used after this.
                unsafe { SDL_CloseGamepad(pad as *mut SdlGamepad) };
                pads.pads[k] = 0;
            }
        }
        pads.waiting.retain(|&pad| {
            // SAFETY: `pad` came from SDL_OpenGamepad and is closed at most once here.
            if unsafe { SDL_GamepadConnected(pad as *mut SdlGamepad) } {
                true
            } else {
                // SAFETY: as above.
                unsafe { SDL_CloseGamepad(pad as *mut SdlGamepad) };
                false
            }
        });
        let now = crate::input::host_monotonic_ns();
        if now >= SCAN_NEXT_NS.load(Ordering::Relaxed) {
            SCAN_NEXT_NS.store(now + 250_000_000, Ordering::Relaxed);
            let mut count = 0i32;
            // SAFETY: SDL owns the returned array of `count` ids; freed below.
            let ids = unsafe { SDL_GetGamepads(&mut count) };
            if !ids.is_null() {
                for i in 0..count.max(0) as usize {
                    // SAFETY: `ids` holds `count` ids.
                    let id = unsafe { *ids.add(i) };
                    let known = pads.pads.iter().any(|&pad| {
                        // SAFETY: every stored pad is open.
                        pad != 0 && (unsafe { SDL_GetGamepadID(pad as *mut SdlGamepad) }) == id
                    }) || pads.waiting.iter().any(|&pad| {
                        // SAFETY: every waiting pad is open.
                        (unsafe { SDL_GetGamepadID(pad as *mut SdlGamepad) }) == id
                    });
                    if known {
                        continue;
                    }
                    // SAFETY: `id` names a joystick; SDL returns null when it cannot be opened.
                    let pad = unsafe { SDL_OpenGamepad(id) };
                    if !pad.is_null() {
                        host_log(&format!(
                            "input: controller {}, joins on its first button",
                            pad_name(pad)
                        ));
                        #[cfg(target_os = "macos")]
                        {
                            // SAFETY: `pad` is open; SDL owns the type name.
                            let type_name =
                                unsafe { SDL_GetGamepadStringForType(SDL_GetGamepadType(pad)) };
                            // SAFETY: `pad` is open.
                            let (vendor, product) =
                                unsafe { (SDL_GetGamepadVendor(pad), SDL_GetGamepadProduct(pad)) };
                            host_log(&format!(
                                "input: backend SDL3 type={} vendor:product={vendor:04x}:{product:04x}",
                                if type_name.is_null() { "?" } else { &cstr_or_empty(type_name) }
                            ));
                        }
                        pads.waiting.push(pad as usize);
                    }
                }
                // SAFETY: the array came from SDL and is not used after this.
                unsafe { SDL_free(ids.cast()) };
            }
        }
        let mut i = 0;
        while i < pads.waiting.len() {
            let pad = pads.waiting[i] as *mut SdlGamepad;
            let mut press = AcnhPadState::default();
            read_gamepad(pad, opt, &mut press, false);
            let mut k = 0;
            while k < K_MAX_PLAYERS && pads.pads[k] != 0 {
                k += 1;
            }
            if press.buttons == 0 || k == K_MAX_PLAYERS {
                i += 1;
                continue;
            }
            pads.pads[k] = pad as usize;
            pads.joining[k] = true;
            // SAFETY: `pad` is open; the call only sets its player lights.
            unsafe { SDL_SetGamepadPlayerIndex(pad, k as i32) };
            host_log(&format!("input: player {}: {}", k + 1, pad_name(pad)));
            pads.waiting.remove(i);
        }
        for k in 0..K_MAX_PLAYERS {
            let pad = pads.pads[k];
            if pad == 0 {
                continue;
            }
            let guide = cfg!(target_os = "macos") && k == 0;
            read_gamepad(pad as *mut SdlGamepad, opt, &mut players[k], guide);
            if pads.joining[k] && players[k].buttons != 0 {
                players[k] = AcnhPadState::default();
            } else {
                pads.joining[k] = false;
            }
        }
        GAMEPAD.store(pads.pads[0], Ordering::Relaxed);
        let info_pad = if pads.pads[0] != 0 {
            pads.pads[0]
        } else {
            *pads.waiting.first().unwrap_or(&0)
        };
        cache_info(info_pad);
    }

    fn press(key: i32, bit: u64, p: &mut AcnhPadState, ui_keys: &mut u64) {
        // SAFETY: the settings screen's mapping for this SDL scancode; no state is touched.
        let own = unsafe { acnh_platform_input_ui_key_buttons(key) };
        if own & bit != 0 {
            *ui_keys |= bit;
        } else {
            p.buttons |= bit;
        }
    }

    fn mods_bits(state: u16) -> u64 {
        (if state & SDL_KMOD_CTRL != 0 { 1 } else { 0 })
            | (if state & SDL_KMOD_SHIFT != 0 { 2 } else { 0 })
            | (if state & SDL_KMOD_LALT != 0 { 4 } else { 0 })
            | (if state & SDL_KMOD_RALT != 0 { 8 } else { 0 })
            | (if state & SDL_KMOD_GUI != 0 { 16 } else { 0 })
            | (if state & SDL_KMOD_CAPS != 0 { 256 } else { 0 })
            | (if state & SDL_KMOD_SCROLL != 0 { 512 } else { 0 })
            | (if state & SDL_KMOD_NUM != 0 { 1024 } else { 0 })
    }

    pub(crate) fn sample_input() {
        let opt = input_options();
        let mut players = [AcnhPadState::default(); K_MAX_PLAYERS];
        sample_gamepads(&opt, &mut players);
        if let Some((low, high, duration)) = RUMBLE_REQUEST.lock_or_recover().take() {
            let gamepad = GAMEPAD.load(Ordering::Relaxed);
            if gamepad != 0 {
                // SAFETY: the stored gamepad is open; rubbing it is SDL's own call.
                unsafe {
                    SDL_RumbleGamepad(gamepad as *mut SdlGamepad, low, high, duration);
                }
            }
        }
        let window = super::super::window::window();
        // SAFETY: `window` is null or the live SDL window.
        let focused = !window.is_null()
            && (unsafe { SDL_GetWindowFlags(window) } & SDL_WINDOW_INPUT_FOCUS) != 0;
        let frame = crate::input::host_frame();
        let typing = crate::input::acnh_input_keyboard_typing();
        let known = crate::input::acnh_input_keyboard_state_known();
        let mut count = 0i32;
        // SAFETY: SDL owns the keyboard state; null while the window does not have the focus.
        let held_ptr = if focused {
            unsafe { SDL_GetKeyboardState(&mut count) }
        } else {
            ptr::null()
        };
        let held = if held_ptr.is_null() {
            None
        } else {
            let len = if count > 0 {
                count as usize
            } else {
                SDL_SCANCODE_COUNT as usize
            };
            // SAFETY: SDL returned `count` bools (or the full keyboard).
            Some(unsafe { std::slice::from_raw_parts(held_ptr, len) })
        };
        // SAFETY: SDL_GetTicks only reads the clock.
        let now = unsafe { SDL_GetTicks() };
        {
            let mut keys = G_KEYS.lock_or_recover();
            keys.update(held, now, frame, known, typing);
        }
        let keys = G_KEYS.lock_or_recover();
        let mut ui_keys = 0u64;
        // SAFETY: the settings screen reads its own state.
        let text_field = unsafe { acnh_platform_input_ui_text_field() };
        let text_on = TEXT_ON.load(Ordering::Relaxed);
        if !window.is_null() && text_field != text_on {
            TEXT_ON.store(text_field, Ordering::Relaxed);
            // SAFETY: `window` is the live SDL window.
            unsafe {
                if text_field {
                    SDL_StartTextInput(window);
                } else {
                    SDL_StopTextInput(window);
                }
            }
        }
        let p = &mut players[0];
        if focused && typing {
            for (key, bits) in CURSOR_KEYS {
                if keys.button(key) {
                    press(key, bits, p, &mut ui_keys);
                }
            }
        } else if focused && !text_field {
            let stick = |i: usize| keys.held(opt.keys[i]) || keys.held(opt.keys2[i]);
            if stick(2) {
                p.lx = -K_STICK_MAX;
            }
            if stick(3) {
                p.lx = K_STICK_MAX;
            }
            if stick(0) {
                p.ly = K_STICK_MAX;
            }
            if stick(1) {
                p.ly = -K_STICK_MAX;
            }
            if stick(6) {
                p.rx = -K_STICK_MAX;
            }
            if stick(7) {
                p.rx = K_STICK_MAX;
            }
            if stick(4) {
                p.ry = K_STICK_MAX;
            }
            if stick(5) {
                p.ry = -K_STICK_MAX;
            }
            for (i, bits) in KEY_BITS.iter().copied().enumerate() {
                for key in [opt.keys[8 + i], opt.keys2[8 + i]] {
                    if keys.button(key) {
                        press(key, bits, p, &mut ui_keys);
                    }
                }
            }
            if keys.button(SDL_SCANCODE_BACKSPACE) && opt.keys[17] == SDL_SCANCODE_ESCAPE {
                press(SDL_SCANCODE_BACKSPACE, K_MINUS, p, &mut ui_keys);
            }
        }
        let mut usb = [0u8; 32];
        let mut mods = 0u64;
        if focused {
            for usage in 4..232usize {
                if !keys.held(usage as i32) {
                    continue;
                }
                let stays_on_pad =
                    typing && CURSOR_KEYS.iter().any(|&(key, _)| key == usage as i32);
                if !stays_on_pad {
                    usb[usage / 8] |= 1u8 << (usage % 8);
                }
            }
            // KeyboardModifier bits: Control 0, Shift 1, LeftAlt 2, RightAlt 3, Gui 4, CapsLock 8,
            // ScrollLock 9, NumLock 10.
            // SAFETY: SDL keeps the modifier state.
            mods = mods_bits(unsafe { SDL_GetModState() });
        }
        if focused {
            // SAFETY: the file picker answer is the settings screen's.
            let visible = unsafe { acnh_platform_input_ui_visible() };
            if visible {
                // SAFETY: the importer poll only reads its own pending request.
                unsafe { acnh_platform_input_amiibo_poll() };
            }
        }
        // SAFETY: the virtual NFC reader's own poll.
        unsafe { acnh_platform_input_nfp_poll() };
        // The settings screen takes the input while it is open (and watches for Minus + Plus).
        ui_keys &= !p.buttons;
        p.buttons |= ui_keys;
        // SAFETY: the settings screen reads the pad and returns whether it holds it.
        let ui = unsafe { acnh_platform_input_ui_pad(p.buttons, p.lx, p.ly, ui_keys) };
        // SAFETY: the filter only clears the buttons the settings screen consumed.
        p.buttons = unsafe { acnh_platform_input_ui_filter_game_buttons(p.buttons, ui) };
        if ui {
            players.fill(AcnhPadState::default());
            usb = [0u8; 32];
            mods = 0;
        }
        // SAFETY: `usb` is the 32-byte key bitmap the USB keyboard state takes.
        unsafe { crate::input::acnh_input_set_keyboard(mods, usb.as_ptr()) };
        // The mouse: its left button touches the console's screen where the picture is.
        if !window.is_null() {
            let mut mx = 0.0f32;
            let mut my = 0.0f32;
            let mut ww = 0i32;
            let mut wh = 0i32;
            // SAFETY: SDL writes the mouse position into the live locals.
            let buttons = unsafe { SDL_GetMouseState(&mut mx, &mut my) };
            // SAFETY: `window` is live and the size pointers are live locals.
            unsafe { SDL_GetWindowSize(window, &mut ww, &mut wh) };
            // SAFETY: `window` is live.
            let focus = (unsafe { SDL_GetWindowFlags(window) } & SDL_WINDOW_INPUT_FOCUS) != 0;
            crate::input::acnh_input_set_mouse_touch(
                !ui && focus && buttons & SDL_BUTTON_LMASK != 0 && ww > 0 && wh > 0,
                mx / ww as f32,
                my / wh as f32,
            );
        }
        let mut on = [false; K_MAX_PLAYERS];
        {
            let pads = PADS.lock_or_recover();
            for (k, slot) in on.iter_mut().enumerate() {
                *slot = pads.pads[k] != 0;
            }
        }
        *SNAPSHOT.lock_or_recover() = players[0];
        let mut states = PLAYERS.lock_or_recover();
        for k in 1..K_MAX_PLAYERS {
            states.states[k] = players[k];
            states.on[k] = on[k];
        }
    }

    // ---- the settings screen's questions ------------------------------------------------------

    fn fallback_name() -> String {
        let mut count = 0i32;
        // SAFETY: SDL owns the returned array of `count` ids; freed below.
        let ids = unsafe { SDL_GetGamepads(&mut count) };
        let mut name = String::new();
        if !ids.is_null() {
            if count > 0 {
                // SAFETY: `ids` holds `count` ids.
                name = cstr_or_empty(unsafe { SDL_GetGamepadNameForID(*ids) });
            }
            // SAFETY: the array came from SDL and is not used after this.
            unsafe { SDL_free(ids.cast()) };
        }
        name
    }

    fn fallback_kind() -> String {
        let mut count = 0i32;
        // SAFETY: SDL owns the returned array of `count` ids; freed below.
        let ids = unsafe { SDL_GetGamepads(&mut count) };
        let mut kind = String::new();
        if !ids.is_null() {
            if count > 0 {
                // SAFETY: `ids` holds `count` ids.
                let type_ = unsafe { SDL_GetGamepadTypeForID(*ids) };
                // SAFETY: as above.
                let vendor = unsafe { SDL_GetGamepadVendorForID(*ids) };
                kind = kind_of_type(&type_name(type_), type_, vendor).to_string();
            }
            // SAFETY: the array came from SDL and is not used after this.
            unsafe { SDL_free(ids.cast()) };
        }
        kind
    }

    fn controller_name() -> String {
        {
            let info = INFO.lock_or_recover();
            if info.set && !info.name.is_empty() {
                return info.name.clone();
            }
        }
        // Before the main thread has sampled (the game opens its fonts while booting): the first
        // connected pad.
        fallback_name()
    }

    fn controller_kind() -> String {
        {
            let info = INFO.lock_or_recover();
            if info.set && !info.kind.is_empty() {
                return info.kind.clone();
            }
        }
        fallback_kind()
    }

    /// # Safety
    /// `out` is null or valid for `cap` bytes.
    #[no_mangle]
    pub unsafe extern "C" fn acnh_platform_input_controller_name(
        out: *mut c_char,
        cap: usize,
    ) -> usize {
        crate::platform::copy_str_to_buf(&controller_name(), out, cap)
    }

    /// # Safety
    /// `out` is null or valid for `cap` bytes.
    #[no_mangle]
    pub unsafe extern "C" fn acnh_platform_input_controller_kind(
        out: *mut c_char,
        cap: usize,
    ) -> usize {
        crate::platform::copy_str_to_buf(&controller_kind(), out, cap)
    }

    // ---- the C++ HLE's pad and rumble ---------------------------------------------------------

    /// # Safety
    /// `out` is null or a valid `AcnhPadState`.
    #[no_mangle]
    pub unsafe extern "C" fn acnh_platform_input_read_pad(out: *mut AcnhPadState) {
        if out.is_null() {
            return;
        }
        // SAFETY: the caller passes a valid output pointer.
        let mut p = unsafe { *out };
        {
            let snapshot = SNAPSHOT.lock_or_recover();
            p.buttons |= snapshot.buttons;
            if snapshot.lx != 0 {
                p.lx = snapshot.lx;
            }
            if snapshot.ly != 0 {
                p.ly = snapshot.ly;
            }
            if snapshot.rx != 0 {
                p.rx = snapshot.rx;
            }
            if snapshot.ry != 0 {
                p.ry = snapshot.ry;
            }
        }
        // SAFETY: `p` is a live AcnhPadState; scripted presses add to it as upstream did.
        unsafe { crate::input::acnh_input_script(&mut p) };
        // SAFETY: the caller's pointer is valid.
        unsafe { *out = p };
    }

    /// # Safety
    /// `out` is null or a valid `AcnhPadState`.
    #[no_mangle]
    pub unsafe extern "C" fn acnh_platform_input_read_player_pad(
        index: i32,
        out: *mut AcnhPadState,
    ) -> bool {
        if out.is_null() || index < 1 || index as usize >= K_MAX_PLAYERS {
            return false;
        }
        let states = PLAYERS.lock_or_recover();
        if !states.on[index as usize] {
            return false;
        }
        // SAFETY: the caller passes a valid output pointer.
        unsafe { *out = states.states[index as usize] };
        true
    }

    #[no_mangle]
    pub extern "C" fn acnh_platform_input_rumble(low: f32, high: f32, duration_ms: u32) {
        let low16 = (low.clamp(0.0, 1.0) * 65535.0) as u16;
        let high16 = (high.clamp(0.0, 1.0) * 65535.0) as u16;
        *RUMBLE_REQUEST.lock_or_recover() = Some((low16, high16, duration_ms));
    }

    // ---- the tests ----------------------------------------------------------------------------

    #[cfg(test)]
    mod tests {
        use super::*;

        fn reading() -> PadReading {
            PadReading::default()
        }

        #[test]
        fn xbox_layout_face_buttons() {
            let mut r = reading();
            r.south = true;
            let p = map_pad(&r, true, 7849);
            assert_ne!(p.buttons & K_A, 0);
            assert_eq!(p.buttons & K_B, 0);

            let mut r = reading();
            r.east = true;
            let p = map_pad(&r, true, 7849);
            assert_ne!(p.buttons & K_B, 0);
            assert_eq!(p.buttons & K_A, 0);
        }

        #[test]
        fn nintendo_layout_face_buttons() {
            let mut r = reading();
            r.east = true;
            let p = map_pad(&r, false, 7849);
            assert_ne!(p.buttons & K_A, 0);
            assert_eq!(p.buttons & K_B, 0);

            let mut r = reading();
            r.south = true;
            let p = map_pad(&r, false, 7849);
            assert_ne!(p.buttons & K_B, 0);
            assert_eq!(p.buttons & K_A, 0);
        }

        #[test]
        fn the_other_buttons_and_triggers() {
            let mut r = reading();
            r.north = true;
            r.west = true;
            r.left_shoulder = true;
            r.right_shoulder = true;
            r.start = true;
            r.back = true;
            r.left_stick = true;
            r.right_stick = true;
            r.dpad_up = true;
            r.dpad_down = true;
            r.dpad_left = true;
            r.dpad_right = true;
            r.left_trigger = 12001;
            r.right_trigger = 12000;
            let p = map_pad(&r, false, 7849);
            for bit in [
                K_X, K_Y, K_L, K_R, K_PLUS, K_MINUS, K_STICK_L, K_STICK_R, K_UP, K_DOWN, K_LEFT,
                K_RIGHT, K_ZL,
            ] {
                assert_ne!(p.buttons & bit, 0);
            }
            assert_eq!(p.buttons & K_ZR, 0);
        }

        #[test]
        fn axes_deadzone_clamp_and_invert() {
            let mut r = reading();
            r.left_x = 20000;
            r.left_y = 20000;
            r.right_x = -30000;
            r.right_y = -30000;
            let p = map_pad(&r, false, 7849);
            assert_eq!(p.lx, 20000);
            assert_eq!(p.ly, -20000);
            assert_eq!(p.rx, -30000);
            assert_eq!(p.ry, 30000);

            let mut r = reading();
            r.left_x = 7848;
            r.left_y = -7848;
            let p = map_pad(&r, false, 7849);
            assert_eq!((p.lx, p.ly), (0, 0));

            let mut r = reading();
            r.left_x = 7849;
            let p = map_pad(&r, false, 7849);
            assert_eq!(p.lx, 7849);
        }

        #[test]
        fn nintendo_pads_by_type_or_vendor() {
            assert!(nintendo_pad_by("switchpro", 0));
            assert!(nintendo_pad_by("joyconleft", 0));
            assert!(nintendo_pad_by("standard", 0x057e));
            assert!(!nintendo_pad_by("xbox360", 0x045e));
            assert_eq!(
                kind_of_type("xboxone", SDL_GAMEPAD_TYPE_XBOXONE, 0x045e),
                "xbox"
            );
            assert_eq!(
                kind_of_type("ps5", SDL_GAMEPAD_TYPE_PS5, 0x054c),
                "playstation"
            );
            assert_eq!(kind_of_type("standard", 1, 0x1234), "generic");
            assert_eq!(kind_of_type("standard", 1, 0x057e), "switch");
        }

        #[test]
        fn the_default_key_table_is_usb_usages() {
            assert_eq!(
                default_key_scancodes(),
                [
                    SDL_SCANCODE_W,
                    SDL_SCANCODE_S,
                    SDL_SCANCODE_A,
                    SDL_SCANCODE_D,
                    SDL_SCANCODE_I,
                    SDL_SCANCODE_K,
                    SDL_SCANCODE_J,
                    SDL_SCANCODE_L,
                    SDL_SCANCODE_SPACE,
                    SDL_SCANCODE_LSHIFT,
                    SDL_SCANCODE_X,
                    SDL_SCANCODE_F,
                    SDL_SCANCODE_Q,
                    SDL_SCANCODE_E,
                    SDL_SCANCODE_Z,
                    SDL_SCANCODE_C,
                    SDL_SCANCODE_RETURN,
                    SDL_SCANCODE_ESCAPE,
                    SDL_SCANCODE_UP,
                    SDL_SCANCODE_DOWN,
                    SDL_SCANCODE_LEFT,
                    SDL_SCANCODE_RIGHT,
                ]
            );
            assert_eq!(KEY_NAMES.len(), 22);
            assert_eq!(KEY_BITS.len(), 14);
            assert_eq!(default_key_scancodes()[8], 44);
            assert_eq!(default_key_scancodes()[16], 40);
        }
    }
}

#[cfg(not(target_os = "ios"))]
pub(super) use desktop::sample_input;

#[cfg(test)]
mod pad_keys_tests {
    use super::PadKeys;

    const K_X: i32 = 27;
    const K_ENTER: i32 = 40;
    const K_SPACE: i32 = 44;

    /// The platform's loop samples each 2 ms; the game reads its input once a frame, right after it
    /// presented the last. Its text entry is like hle_hid.cpp sees it on 3.0.x: it types from the
    /// first key turned into a character until 250 ms after one that was not.
    struct Host {
        keys: PadKeys,
        game_frame: u64,
        known: bool,
        typing: bool,
        held: [bool; 512],
        key: i32,
        ms: u64,
        frame_ms: u64,
        next_frame: u64,
        probe: u64,
        text_entry: bool,
        full: bool,
        saw_button: bool,
        saw_key: bool,
        was_held: bool,
        buttons: i32,
        chars: i32,
        pressed_for: u64,
        down_ms: u64,
    }

    impl Host {
        fn new() -> Self {
            Self {
                keys: PadKeys::default(),
                game_frame: 0,
                known: false,
                typing: false,
                held: [false; 512],
                key: K_SPACE,
                ms: 10_000,
                frame_ms: 33,
                next_frame: 10_000,
                probe: 0,
                text_entry: false,
                full: false,
                saw_button: false,
                saw_key: false,
                was_held: false,
                buttons: 0,
                chars: 0,
                pressed_for: 0,
                down_ms: 0,
            }
        }

        fn sample(&mut self, focused: bool) {
            let held = if focused { Some(&self.held[..]) } else { None };
            self.keys
                .update(held, self.ms, self.game_frame, self.known, self.typing);
            let key = self.key as usize;
            if self.held[key] && !self.was_held {
                self.down_ms = self.ms;
                if self.typing && !self.known && self.probe == 0 {
                    self.probe = self.ms;
                }
            }
            self.was_held = self.held[key];
            if self.probe != 0 && self.ms - self.probe > 250 {
                self.probe = 0;
                self.typing = self.known && self.typing;
            }
            self.ms += 2;
            if self.ms < self.next_frame {
                return;
            }
            self.next_frame = self.ms + self.frame_ms;
            self.game_frame += 1;
            let b = self.keys.button(self.key) && !self.typing;
            let d = self.held[key];
            if b && !self.saw_button {
                let was = self.buttons;
                self.buttons += 1;
                if was == 0 {
                    self.pressed_for = self.ms - self.down_ms;
                }
            }
            if d && !self.saw_key && self.text_entry && !self.full {
                self.chars += 1;
                self.typing = true;
                self.probe = 0;
            }
            self.saw_button = b;
            self.saw_key = d;
        }

        fn run(&mut self, time: u64) {
            let end = self.ms + time;
            while self.ms < end {
                self.sample(true);
            }
        }

        fn stall(&mut self, time: u64) {
            self.next_frame = self.ms + time;
        }

        fn tap(&mut self, time: u64, after: u64) {
            self.held[self.key as usize] = true;
            self.run(time);
            self.held[self.key as usize] = false;
            self.run(after);
        }
    }

    #[test]
    fn playing() {
        for frame_ms in [16, 33, 50] {
            for start in (0..50).step_by(3) {
                for key in [K_SPACE, K_ENTER] {
                    for known in [false, true] {
                        let mut h = Host::new();
                        h.key = key;
                        h.frame_ms = frame_ms;
                        h.known = known;
                        h.run(100 + start);
                        h.tap(300, 300);
                        assert_eq!(h.buttons, 1);
                        let wait = if key == K_SPACE && !known { 120 } else { 0 };
                        assert!(h.pressed_for >= wait && h.pressed_for <= wait + frame_ms + 6);
                    }
                }
                let mut h = Host::new();
                h.frame_ms = frame_ms;
                h.run(100 + start);
                h.held[K_X as usize] = true;
                h.sample(true);
                assert!(h.keys.held(K_X) && !h.keys.button(K_X));
            }
        }
    }

    #[test]
    fn typing() {
        for key in [K_SPACE, K_X] {
            for frame_ms in [16, 33, 66, 100] {
                for start in (0..100).step_by(7) {
                    for time in [30, 60, 90, 200, 400] {
                        let mut h = Host::new();
                        h.key = key;
                        h.frame_ms = frame_ms;
                        h.text_entry = true;
                        h.run(200 + start);
                        for _ in 0..6 {
                            h.tap(time, 130);
                        }
                        h.run(600);
                        assert_eq!(h.buttons, 0);
                        assert!(time < frame_ms + 2 || h.chars == 6);
                    }
                }
            }
        }
    }

    #[test]
    fn typing_stall() {
        for key in [K_SPACE, K_X] {
            for frame_ms in [16, 33, 66, 100] {
                for stall in [150, 200, 300, 1000, 5000] {
                    for time in [20, 60, 90, 150, 250, 400, 1200, 6000] {
                        let mut h = Host::new();
                        h.key = key;
                        h.frame_ms = frame_ms;
                        h.text_entry = true;
                        h.run(1000);
                        h.stall(stall);
                        h.run(10);
                        h.tap(time, 6000);
                        assert_eq!(h.buttons, 0);
                        assert!(time < stall || h.chars == 1);
                    }
                }
            }
        }
    }

    #[test]
    fn typing_full() {
        for key in [K_SPACE, K_X] {
            for frame_ms in [16, 33, 66] {
                for time in [30, 80, 110] {
                    let mut h = Host::new();
                    h.key = key;
                    h.frame_ms = frame_ms;
                    h.text_entry = true;
                    h.run(200);
                    for _ in 0..3 {
                        h.tap(110, 100);
                    }
                    h.full = true;
                    for _ in 0..6 {
                        h.tap(time, 120);
                    }
                    h.run(600);
                    assert_eq!(h.chars, 3);
                    assert_eq!(h.buttons, 0);

                    let mut f = Host::new();
                    f.key = key;
                    f.frame_ms = frame_ms;
                    f.text_entry = true;
                    f.full = true;
                    f.run(200);
                    for _ in 0..6 {
                        f.tap(time, 120);
                    }
                    assert_eq!(f.buttons, 0);
                }
            }
        }
        let mut h = Host::new();
        h.text_entry = true;
        h.run(200);
        h.tap(60, 200);
        h.text_entry = false;
        h.tap(1500, 100);
        assert_eq!(h.chars, 1);
        assert_eq!(h.buttons, 0);
        assert!(!h.typing);
        h.tap(300, 100);
        assert_eq!(h.buttons, 1);

        let mut k = Host::new();
        k.known = true;
        k.typing = true;
        k.held[K_SPACE as usize] = true;
        k.run(100);
        k.typing = false;
        k.run(500);
        assert_eq!(k.buttons, 0);
    }

    #[test]
    fn third_tap() {
        for frame_ms in [16, 33, 50] {
            for gap in [2, 20, 60] {
                let mut h = Host::new();
                h.frame_ms = frame_ms;
                h.run(100);
                for _ in 0..8 {
                    h.tap(80, gap);
                }
                assert_eq!(h.buttons, 0);
            }
        }
        for gap in [60, 100] {
            let mut h = Host::new();
            h.key = K_ENTER;
            h.run(100);
            for _ in 0..6 {
                h.tap(60, gap);
            }
            assert_eq!(h.buttons, 6);
        }
    }

    #[test]
    fn focus() {
        let mut h = Host::new();
        h.held[K_SPACE as usize] = true;
        h.run(300);
        assert!(h.keys.held(K_SPACE) && h.keys.button(K_SPACE));
        h.sample(false);
        assert!(!h.keys.held(K_SPACE) && !h.keys.button(K_SPACE));
        h.sample(true);
        assert!(h.keys.held(K_SPACE) && !h.keys.button(K_SPACE));
        assert!(!h.keys.held(0) && !h.keys.held(-1) && !h.keys.button(512));
    }
}
