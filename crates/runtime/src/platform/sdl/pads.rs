//! The SDL host's input loop: the gamepads joining as on the console on Linux and Apple and
//! `PadChoice` picking player 1 on Windows, the keyboard through the pure tables in
//! [`super::input`], the mouse and the pad-info cache.
//!
//! Ported from `sample_gamepads`, `sample_input`, `controller_name`/`controller_kind`, `rumble`,
//! `read_pad` and `read_player_pad` in the former host wrappers (Windows' was
//! the former SDL wrapper; its C++ hooks now live in `platform_win_host.cpp`, and the shared ones
//! in `platform_unix_host.cpp` and `platform_mac_wrapper.cpp` for iOS). The settings screen's and
//! the iPad's tail of the sample stays in C++ (`acnh_platform_host_input_tail`).

use std::ffi::{c_char, CString};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use super::input::{
    self, Game, GamepadAxis, GamepadButton, KeyboardPad, PadKeys, KEY_NAMES, PAD_KEYS,
};
#[cfg(target_os = "windows")]
use super::pad_choice::{Pad as ChoicePad, PadChoice};
use super::sys::*;
use crate::config::{config_generation, config_get, config_get_bool, config_get_int};
use crate::ffi::{cstr_lossy, host_log};
use crate::input::{AcnhPadState, K_MAX_PLAYERS};
use crate::sync::LockExt;

const ZERO_PAD: AcnhPadState = AcnhPadState {
    buttons: 0,
    lx: 0,
    ly: 0,
    rx: 0,
    ry: 0,
};

/// `InputOptions` from config.ini, re-read when the config changes.
#[derive(Clone)]
struct InputOptions {
    xbox_layout: bool,
    #[cfg(not(target_os = "windows"))]
    layout_auto: bool,
    deadzone: i32,
    #[allow(dead_code)]
    rumble: bool,
    keys: [usize; 22],
    keys2: [usize; 22],
}

static OPTIONS: Mutex<Option<(u64, InputOptions)>> = Mutex::new(None);

/// `kind_of_type`/`nintendo_pad`'s SDL calls: a scancode is `SDL_SCANCODE_UNKNOWN` when SDL does
/// not know the name.
fn scancode_from_name(name: &str) -> usize {
    match CString::new(name) {
        // SAFETY: the name is NUL-terminated and lives for the call.
        Ok(name) => unsafe { SDL_GetScancodeFromName(name.as_ptr()) }.max(0) as usize,
        Err(_) => SDL_SCANCODE_UNKNOWN as usize,
    }
}

fn input_options() -> InputOptions {
    let generation = config_generation();
    let mut cache = OPTIONS.lock_or_recover();
    if let Some((cached, options)) = cache.as_ref() {
        if *cached == generation {
            return options.clone();
        }
    }
    let layout = config_get("input.layout", "auto");
    let mut keys = [0usize; 22];
    let mut keys2 = [0usize; 22];
    for (k, &(name, default)) in KEY_NAMES.iter().enumerate() {
        let configured = config_get(&format!("input.key.{name}"), default);
        let scancode = scancode_from_name(&configured);
        keys[k] = if scancode != SDL_SCANCODE_UNKNOWN as usize {
            scancode
        } else {
            scancode_from_name(default)
        };
        let second = config_get(&format!("input.key2.{name}"), "");
        keys2[k] = scancode_from_name(&second);
    }
    let options = InputOptions {
        #[cfg(not(target_os = "windows"))]
        layout_auto: layout != "xbox" && layout != "console",
        xbox_layout: layout == "xbox",
        deadzone: input::deadzone_from_percent(config_get_int("input.deadzone", 24)),
        rumble: config_get_bool("input.rumble", true),
        keys,
        keys2,
    };
    *cache = Some((generation, options.clone()));
    options
}

#[cfg(not(target_os = "windows"))]
fn nintendo_pad(pad: *mut SdlGamepad) -> bool {
    if pad.is_null() {
        return false;
    }
    // SAFETY: `pad` is non-null, one SDL gave us and we have not closed; SDL returns a static name.
    let type_name = cstr_lossy(unsafe { SDL_GetGamepadStringForType(SDL_GetGamepadType(pad)) });
    // SAFETY: the same live `pad`.
    input::nintendo_pad_by(&type_name, unsafe { SDL_GetGamepadVendor(pad) })
}

/// One controller's buttons and sticks, in the layout chosen in the settings.
fn read_gamepad(pad: *mut SdlGamepad, opt: &InputOptions, p: &mut AcnhPadState, player1: bool) {
    // SAFETY: `pad` is a gamepad SDL gave us and we have not closed, used on the main thread.
    let held = |button: GamepadButton| unsafe { SDL_GetGamepadButton(pad, button as i32) };
    // SAFETY: the same live `pad`.
    let left = unsafe { SDL_GetGamepadAxis(pad, GamepadAxis::LeftTrigger as i32) } as i32;
    // SAFETY: the same live `pad`.
    let right = unsafe { SDL_GetGamepadAxis(pad, GamepadAxis::RightTrigger as i32) } as i32;
    // Windows' host only ever read the explicit layout (its `layout_auto` was not resolved there);
    // Linux and Apple resolve "auto" from the pad in hand.
    #[cfg(target_os = "windows")]
    let bottom_confirm = opt.xbox_layout;
    #[cfg(not(target_os = "windows"))]
    let bottom_confirm = input::bottom_confirm(opt.layout_auto, opt.xbox_layout, nintendo_pad(pad));
    // The Guide/Home button is player 1's settings chord, and only on Apple's host.
    let guide_opens_settings = player1 && cfg!(any(target_os = "macos", target_os = "ios"));
    p.buttons = input::pad_buttons(held, left, right, bottom_confirm, guide_opens_settings);
    let axis = |axis: GamepadAxis, invert: bool| {
        // SAFETY: the same live `pad`, still open for this call.
        let value = unsafe { SDL_GetGamepadAxis(pad, axis as i32) } as i32;
        input::stick_axis(value, opt.deadzone, invert)
    };
    p.lx = axis(GamepadAxis::LeftX, false);
    p.ly = axis(GamepadAxis::LeftY, true); // SDL: down is positive; Horizon: up is positive
    p.rx = axis(GamepadAxis::RightX, false);
    p.ry = axis(GamepadAxis::RightY, true);
}

/// Controllers join as on the console: one that connects waits, the first to press a button
/// becomes player 1, the next player 2, and so on, and each keeps its player while it stays
/// connected. The press that joins is kept from the game until it is released.
#[cfg(not(target_os = "windows"))]
struct Gamepads {
    pads: [usize; K_MAX_PLAYERS],
    waiting: Vec<usize>,
    joining: [bool; K_MAX_PLAYERS],
    next_scan: u64,
}

#[cfg(not(target_os = "windows"))]
static GAMEPADS: Mutex<Gamepads> = Mutex::new(Gamepads {
    pads: [0; K_MAX_PLAYERS],
    waiting: Vec::new(),
    joining: [false; K_MAX_PLAYERS],
    next_scan: 0,
});

/// Player 1's pad for rumble, set on the main thread and read by the queued work.
static GAMEPAD: AtomicUsize = AtomicUsize::new(0);

fn pad_ptr(addr: usize) -> *mut SdlGamepad {
    addr as *mut SdlGamepad
}

#[cfg(not(target_os = "windows"))]
fn name_of(pad: *mut SdlGamepad) -> String {
    // SAFETY: `pad` is an open gamepad (non-null, not closed); SDL returns a NUL-terminated name or null.
    let name = cstr_lossy(unsafe { SDL_GetGamepadName(pad) });
    if name.is_empty() {
        "?".to_string()
    } else {
        name
    }
}

/// Player 1's controller, or before one has joined the first one connected: kind and name, kept
/// for the other threads.
struct PadInfo {
    set: bool,
    kind: String,
    name: String,
}

static PAD_INFO: Mutex<PadInfo> = Mutex::new(PadInfo {
    set: false,
    kind: String::new(),
    name: String::new(),
});

fn cache_pad_info(pad: *mut SdlGamepad) {
    let (kind, name) = if pad.is_null() {
        (String::new(), String::new())
    } else {
        // SAFETY: `pad` is a live SDL gamepad.
        unsafe {
            let type_id = SDL_GetGamepadType(pad);
            let type_name = cstr_lossy(SDL_GetGamepadStringForType(type_id));
            let kind = input::kind_of_type(&type_name, type_id, SDL_GetGamepadVendor(pad));
            (kind.to_string(), cstr_lossy(SDL_GetGamepadName(pad)))
        }
    };
    let mut info = PAD_INFO.lock_or_recover();
    info.kind = kind;
    info.name = name;
    info.set = true;
}

#[cfg(not(target_os = "windows"))]
fn sample_gamepads(
    opt: &InputOptions,
    players: &mut [AcnhPadState; K_MAX_PLAYERS],
) -> [bool; K_MAX_PLAYERS] {
    let mut gamepads = GAMEPADS.lock_or_recover();

    // Disconnects close the pad.
    for (k, slot) in gamepads.pads.iter_mut().enumerate() {
        let pad = pad_ptr(*slot);
        // SAFETY: `pad` is non-null and still open: only this function closes it, on the main thread.
        if !pad.is_null() && !unsafe { SDL_GamepadConnected(pad) } {
            host_log(&format!(
                "input: player {}'s controller disconnected",
                k + 1
            ));
            // SAFETY: the same open `pad`; the slot is cleared right after, so it is closed once.
            unsafe { SDL_CloseGamepad(pad) };
            *slot = 0;
        }
    }
    gamepads.waiting.retain(|&addr| {
        let pad = pad_ptr(addr);
        // SAFETY: a waiting pad is open (opened by the scan, not yet closed), on the main thread.
        if unsafe { SDL_GamepadConnected(pad) } {
            return true;
        }
        // SAFETY: the same open `pad`; `retain` drops it from the list, so it is closed once.
        unsafe { SDL_CloseGamepad(pad) };
        false
    });

    // New controllers: looked for 4 times a second, not on every loop.
    let now = crate::input::host_monotonic_ns();
    if now >= gamepads.next_scan {
        gamepads.next_scan = now + 250_000_000;
        let mut count = 0;
        // SAFETY: SDL writes the count; the returned list (or null) is freed with `SDL_free` below.
        let ids = unsafe { SDL_GetGamepads(&mut count) };
        for i in 0..count.max(0) as usize {
            if ids.is_null() {
                break;
            }
            // SAFETY: `ids` is non-null and holds `count` ids, and `i < count`.
            let id = unsafe { *ids.add(i) };
            let mut known = false;
            for &addr in gamepads.pads.iter() {
                let pad = pad_ptr(addr);
                // SAFETY: a non-null player pad is open.
                known |= !pad.is_null() && unsafe { SDL_GetGamepadID(pad) } == id;
            }
            for &addr in gamepads.waiting.iter() {
                // SAFETY: a waiting pad is open.
                known |= unsafe { SDL_GetGamepadID(pad_ptr(addr)) } == id;
            }
            if known {
                continue;
            }
            // SAFETY: `id` came from `SDL_GetGamepads` just now; null is checked below.
            let pad = unsafe { SDL_OpenGamepad(id) };
            if !pad.is_null() {
                host_log(&format!(
                    "input: controller {}, joins on its first button",
                    name_of(pad)
                ));
                // Which SDL driver reads it (GUID byte 0: 'h' HIDAPI, 'm' MFi/GameController
                // framework); only Apple's host logs the backend line.
                #[cfg(any(target_os = "macos", target_os = "ios"))]
                {
                    let mut guid = [0 as c_char; 40];
                    // SAFETY: `id` is a listed gamepad id; the GUID is returned by value.
                    let raw = unsafe { SDL_GetGamepadGUIDForID(id) };
                    // SAFETY: `guid` is a live 40-byte buffer and SDL writes at most its length, NUL-terminated.
                    unsafe { SDL_GUIDToString(raw, guid.as_mut_ptr(), guid.len() as i32) };
                    // SAFETY: `pad` was just opened and is non-null.
                    let type_name =
                        cstr_lossy(unsafe { SDL_GetGamepadStringForType(SDL_GetGamepadType(pad)) });
                    let type_name = if type_name.is_empty() {
                        "?"
                    } else {
                        &type_name
                    };
                    // SAFETY: `guid` is NUL-terminated by SDL_GUIDToString.
                    let guid = unsafe { std::ffi::CStr::from_ptr(guid.as_ptr()) }.to_string_lossy();
                    // SAFETY: `pad` was just opened and is non-null.
                    let (vendor, product) =
                        unsafe { (SDL_GetGamepadVendor(pad), SDL_GetGamepadProduct(pad)) };
                    host_log(&format!(
                        "input: backend SDL3 type={type_name} vendor:product={vendor:04x}:{product:04x} guid={guid}"
                    ));
                }
                gamepads.waiting.push(pad as usize);
            }
        }
        // SAFETY: `ids` is null or the list `SDL_GetGamepads` returned, freed once here.
        unsafe { SDL_free(ids.cast()) };
    }

    // A waiting pad joins on its first button, into the first free slot.
    let mut i = 0;
    while i < gamepads.waiting.len() {
        let pad = pad_ptr(gamepads.waiting[i]);
        let mut press = ZERO_PAD;
        read_gamepad(pad, opt, &mut press, false);
        let occupied: [bool; K_MAX_PLAYERS] = std::array::from_fn(|k| gamepads.pads[k] != 0);
        let Some(k) = input::join_slot(occupied, press.buttons) else {
            i += 1;
            continue;
        };
        gamepads.pads[k] = pad as usize;
        gamepads.joining[k] = true;
        // The player lights, on controllers that have them.
        // SAFETY: `pad` is an open waiting pad, on the main thread.
        unsafe { SDL_SetGamepadPlayerIndex(pad, k as i32) };
        host_log(&format!("input: player {}: {}", k + 1, name_of(pad)));
        gamepads.waiting.remove(i);
    }

    let mut on = [false; K_MAX_PLAYERS];
    for k in 0..K_MAX_PLAYERS {
        let pad = pad_ptr(gamepads.pads[k]);
        on[k] = !pad.is_null();
        if pad.is_null() {
            players[k] = ZERO_PAD;
            continue;
        }
        let mut sample = ZERO_PAD;
        read_gamepad(pad, opt, &mut sample, k == 0);
        let (suppress, joining) = input::hold_joined_press(gamepads.joining[k], sample.buttons);
        gamepads.joining[k] = joining;
        players[k] = if suppress { ZERO_PAD } else { sample };
    }

    GAMEPAD.store(gamepads.pads[0], Ordering::Relaxed);
    let info = if gamepads.pads[0] != 0 {
        gamepads.pads[0]
    } else {
        gamepads.waiting.first().copied().unwrap_or(0)
    };
    cache_pad_info(pad_ptr(info));
    on
}

// ---- Windows: every controller is open, `PadChoice` picks player 1 ------------------------------

#[cfg(target_os = "windows")]
struct Refused {
    /// When it is tried again, and the time after that.
    next: u64,
    wait: u64,
}

#[cfg(target_os = "windows")]
struct RefusedId {
    id: i32,
    refused: Refused,
}

#[cfg(target_os = "windows")]
struct WindowsGamepads {
    /// The open pads, in SDL's order.
    open: Vec<usize>,
    refused: Vec<RefusedId>,
    /// Joysticks logged as no controller SDL has a layout for.
    unknown: Vec<i32>,
    choice: PadChoice,
    next_scan: u64,
}

#[cfg(target_os = "windows")]
static WINDOWS_GAMEPADS: Mutex<WindowsGamepads> = Mutex::new(WindowsGamepads {
    open: Vec::new(),
    refused: Vec::new(),
    unknown: Vec::new(),
    choice: PadChoice::new(),
    next_scan: 0,
});

/// A controller's or joystick's name as the Windows host logged it: `?` when SDL has none.
#[cfg(target_os = "windows")]
fn win_name(name: *const c_char) -> String {
    if name.is_null() {
        "?".to_string()
    } else {
        cstr_lossy(name)
    }
}

#[cfg(target_os = "windows")]
fn sample_gamepads(
    opt: &InputOptions,
    players: &mut [AcnhPadState; K_MAX_PLAYERS],
) -> [bool; K_MAX_PLAYERS] {
    let mut gamepads = WINDOWS_GAMEPADS.lock_or_recover();

    // Disconnects close the pad.
    let mut kept = Vec::with_capacity(gamepads.open.len());
    for &addr in &gamepads.open {
        let pad = pad_ptr(addr);
        // SAFETY: a non-null open pad; only this function closes it, on the main thread.
        if unsafe { SDL_GamepadConnected(pad) } {
            kept.push(addr);
            continue;
        }
        // SAFETY: the same open pad; SDL returns a NUL-terminated name or null.
        let name = win_name(unsafe { SDL_GetGamepadName(pad) });
        host_log(&format!("input: controller {name} disconnected"));
        // SAFETY: the same open `pad`; it leaves the list here, so it is closed once.
        unsafe { SDL_CloseGamepad(pad) };
    }
    gamepads.open = kept;

    // New controllers: looked for 4 times a second, not on every loop.
    let now = crate::input::host_monotonic_ns();
    if now >= gamepads.next_scan {
        gamepads.next_scan = now + 250_000_000;
        let mut n = 0i32;
        // SAFETY: SDL writes the count; the list (or null) is freed with `SDL_free` below.
        let ids = unsafe { SDL_GetJoysticks(&mut n) };
        let count = if ids.is_null() { 0 } else { n.max(0) as usize };
        let mut listed: Vec<i32> = Vec::with_capacity(count);
        for i in 0..count {
            // SAFETY: `ids` is non-null and holds `count` ids, and `i < count`.
            listed.push(unsafe { *ids.add(i) });
        }
        let mut found: Vec<usize> = Vec::new();
        for &id in &listed {
            let known = gamepads.open.iter().find(|&&addr| {
                // SAFETY: an open pad is non-null.
                let pad_id = unsafe { SDL_GetGamepadID(pad_ptr(addr)) };
                pad_id == id
            });
            if let Some(&addr) = known {
                found.push(addr);
                continue;
            }
            // SAFETY: `id` came from the list just now.
            let (vendor, product) = unsafe {
                (
                    SDL_GetJoystickVendorForID(id),
                    SDL_GetJoystickProductForID(id),
                )
            };
            // SAFETY: `id` is a listed joystick id.
            if !unsafe { SDL_IsGamepad(id) } {
                if !gamepads.unknown.contains(&id) {
                    gamepads.unknown.push(id);
                    // SAFETY: `id` is a listed joystick id; SDL returns a name or null.
                    let name = win_name(unsafe { SDL_GetJoystickNameForID(id) });
                    host_log(&format!(
                        "input: {name} ({vendor:04x}:{product:04x}) is no controller SDL has a layout for"
                    ));
                }
                continue;
            }
            let refused = match gamepads.refused.iter().position(|r| r.id == id) {
                Some(ri) => {
                    if now < gamepads.refused[ri].refused.next {
                        continue;
                    }
                    ri
                }
                None => {
                    gamepads.refused.push(RefusedId {
                        id,
                        refused: Refused {
                            next: 0,
                            wait: 250_000_000,
                        },
                    });
                    gamepads.refused.len() - 1
                }
            };
            // SAFETY: `id` is a listed gamepad id; SDL returns null on failure.
            let pad = unsafe { SDL_OpenGamepad(id) };
            if !pad.is_null() {
                gamepads.refused.remove(refused);
                // SAFETY: `pad` was just opened and is non-null; SDL returns a name or null.
                let name = win_name(unsafe { SDL_GetGamepadName(pad) });
                host_log(&format!(
                    "input: controller {name} ({vendor:04x}:{product:04x})"
                ));
                found.push(pad as usize);
                continue;
            }
            if gamepads.refused[refused].refused.next == 0 {
                // SAFETY: `id` is a listed joystick id; SDL returns a name or null.
                let name = win_name(unsafe { SDL_GetJoystickNameForID(id) });
                host_log(&format!(
                    "input: {name} ({vendor:04x}:{product:04x}) cannot be opened: {}",
                    sdl_error()
                ));
            }
            gamepads.refused[refused].refused.wait =
                (gamepads.refused[refused].refused.wait * 2).min(30_000_000_000); // 0.5 s, 1 s, ... 30 s
            gamepads.refused[refused].refused.next = now + gamepads.refused[refused].refused.wait;
        }
        // Forget the refused ids no longer listed.
        gamepads
            .refused
            .retain(|r| ids.is_null() || listed.contains(&r.id));
        // Open pads are re-added when the scan skipped them; those no longer listed are closed.
        for &addr in &gamepads.open {
            if !found.contains(&addr) {
                found.push(addr);
            }
        }
        gamepads.open = found;
        // SAFETY: `ids` is null or the list `SDL_GetJoysticks` returned, freed once here.
        unsafe { SDL_free(ids.cast()) };
    }

    // Player 1 is the one pad `PadChoice` picks among the open ones; Windows has no players 2..4.
    let mut pads: Vec<ChoicePad> = Vec::with_capacity(gamepads.open.len());
    let mut states: Vec<AcnhPadState> = Vec::with_capacity(gamepads.open.len());
    for &addr in &gamepads.open {
        let pad = pad_ptr(addr);
        let mut state = ZERO_PAD;
        read_gamepad(pad, opt, &mut state, false);
        // SAFETY: `pad` is an open gamepad; SDL reads its id.
        let id = unsafe { SDL_GetGamepadID(pad) } as u32;
        // SAFETY: the same live `pad`.
        let (left, right) = unsafe {
            (
                SDL_GetGamepadAxis(pad, GamepadAxis::LeftTrigger as i32) as i32,
                SDL_GetGamepadAxis(pad, GamepadAxis::RightTrigger as i32) as i32,
            )
        };
        pads.push(ChoicePad {
            id,
            buttons: state.buttons & !(crate::input::K_ZL | crate::input::K_ZR),
            left_trigger: left,
            right_trigger: right,
        });
        states.push(state);
    }
    // SAFETY: `SDL_GetTicks` takes no arguments and reads a clock.
    let used = gamepads.choice.choose(&pads, unsafe { SDL_GetTicks() });
    let mut chosen = None;
    for (i, pad) in pads.iter().enumerate() {
        if pad.id == used {
            chosen = Some(i);
            break;
        }
    }

    let mut on = [false; K_MAX_PLAYERS];
    for slot in players.iter_mut() {
        *slot = ZERO_PAD;
    }
    let previous = GAMEPAD.load(Ordering::Relaxed);
    let mut current = 0;
    if let Some(i) = chosen {
        players[0] = states[i];
        on[0] = true;
        current = gamepads.open[i];
        if current != previous && gamepads.open.len() > 1 {
            let pad = pad_ptr(current);
            // SAFETY: `pad` is an open gamepad; SDL returns a NUL-terminated name or null.
            let name = win_name(unsafe { SDL_GetGamepadName(pad) });
            host_log(&format!("input: player 1: {name}"));
        }
    }
    GAMEPAD.store(current, Ordering::Relaxed);
    cache_pad_info(pad_ptr(current));
    on
}

static KEYS: Mutex<PadKeys> = Mutex::new(PadKeys::new());
static TEXT_ON: AtomicBool = AtomicBool::new(false);

/// The host's turn of the loop: gamepads, keyboard, the settings screen's tail and the snapshot.
pub(super) fn sample_input() {
    let opt = input_options();
    let mut players = [ZERO_PAD; K_MAX_PLAYERS];
    let on = sample_gamepads(&opt, &mut players);
    let p = &mut players[0];

    let window = super::window::window();
    // SAFETY: `window` is non-null, the live SDL window, used on the main thread.
    let focused =
        !window.is_null() && unsafe { SDL_GetWindowFlags(window) } & SDL_WINDOW_INPUT_FOCUS != 0;
    let typing = crate::input::acnh_input_keyboard_typing();

    // The keys reach the game as a USB keyboard too (input/). While its text entry takes
    // them, they type and only the arrows, Enter and Backspace stay on the pad.
    let held: Option<Vec<bool>> = if focused {
        // SAFETY: SDL owns SDL_SCANCODE_COUNT entries valid until the next pump.
        let state = unsafe { SDL_GetKeyboardState(std::ptr::null_mut()) };
        if state.is_null() {
            None
        } else {
            // SAFETY: `state` points to SDL_SCANCODE_COUNT bools.
            Some(unsafe { std::slice::from_raw_parts(state, PAD_KEYS) }.to_vec())
        }
    } else {
        None
    };
    {
        let mut keys = KEYS.lock_or_recover();
        // SAFETY: `SDL_GetTicks` takes no arguments and reads a clock.
        let ticks = unsafe { SDL_GetTicks() };
        keys.update(
            held.as_deref(),
            ticks,
            Game {
                frame: crate::input::host_frame(),
                known: crate::input::acnh_input_keyboard_state_known(),
                typing,
            },
        );
    }

    // The settings screen's text fields: SDL only sends typed characters while text input is on.
    // SAFETY: the host callback only reads the settings screen's state, on the main thread.
    let text_field = unsafe { super::acnh_platform_host_ui_text_field() };
    if !window.is_null() && text_field != TEXT_ON.load(Ordering::Relaxed) {
        let on = !TEXT_ON.load(Ordering::Relaxed);
        TEXT_ON.store(on, Ordering::Relaxed);
        // SAFETY: `window` is the live SDL window.
        unsafe {
            if on {
                SDL_StartTextInput(window);
            } else {
                SDL_StopTextInput(window);
            }
        }
    }

    // The buttons of keys the settings screen acts on by itself are kept apart: it must not get
    // both (ui_pad).
    let mut ui_keys = 0u64;
    if focused {
        let keys = KEYS.lock_or_recover();
        let mut buttons = 0u64;
        let pad = input::keyboard_pad_with(
            |key| keys.held(key),
            |key| keys.button(key),
            |key, bit| {
                // SAFETY: the host callback is a pure lookup in the settings screen's key table.
                if unsafe { super::acnh_platform_host_ui_key_buttons(key as i32) } & bit != 0 {
                    ui_keys |= bit;
                } else {
                    buttons |= bit;
                }
            },
            &opt.keys,
            &opt.keys2,
            typing,
            text_field,
        );
        apply_keyboard_pad(p, pad, buttons);
    }

    let mut usb = [0u8; 32];
    let mut mods = 0u64;
    if focused {
        let keys = KEYS.lock_or_recover();
        usb = input::usb_report(|usage| keys.held(usage), typing);
        // SAFETY: `SDL_GetModState` takes no arguments and reads SDL's keyboard state.
        let modifiers = unsafe { SDL_GetModState() };
        mods = input::modifier_bits(
            modifiers & SDL_KMOD_CTRL != 0,
            modifiers & SDL_KMOD_SHIFT != 0,
            modifiers & SDL_KMOD_LALT != 0,
            modifiers & SDL_KMOD_RALT != 0,
            modifiers & SDL_KMOD_GUI != 0,
            modifiers & SDL_KMOD_CAPS != 0,
            modifiers & SDL_KMOD_SCROLL != 0,
            modifiers & SDL_KMOD_NUM != 0,
        );
    }

    // The settings screen's tail: the ammo importer and nfp poll, the iPad's touch control, the
    // screen's own input, and the keyboard report it clears when it takes the input.
    let mut controls = false;
    // SAFETY: `p` is player 1's pad (a live `AcnhPadState`), `usb` is a 32-byte buffer, and `mods` and
    // `controls` are live locals; the host writes only within them and does not keep them.
    let ui = unsafe {
        super::acnh_platform_host_input_tail(p, ui_keys, usb.as_mut_ptr(), &mut mods, &mut controls)
    };
    if ui {
        players = [ZERO_PAD; K_MAX_PLAYERS];
    }

    // SAFETY: `usb` is a 32-byte report.
    unsafe { crate::input::acnh_input_set_keyboard(mods, usb.as_ptr()) };

    // The mouse: its left button touches the console's screen where the picture is.
    if !window.is_null() {
        let mut mx = 0.0f32;
        let mut my = 0.0f32;
        // SAFETY: `window` is the live SDL window; SDL writes the two floats.
        let buttons = unsafe { SDL_GetMouseState(&mut mx, &mut my) };
        let mut ww = 0i32;
        let mut wh = 0i32;
        // SAFETY: `window` is the live SDL window; SDL writes the two ints.
        unsafe { SDL_GetWindowSize(window, &mut ww, &mut wh) };
        // SAFETY: `window` is the live SDL window.
        let focus = unsafe { SDL_GetWindowFlags(window) } & SDL_WINDOW_INPUT_FOCUS != 0;
        let down = !ui && !controls && focus && buttons & SDL_BUTTON_LMASK != 0 && ww > 0 && wh > 0;
        crate::input::acnh_input_set_mouse_touch(down, mx / ww as f32, my / wh as f32);
    }

    let mut snapshot = SNAPSHOT.lock_or_recover();
    snapshot.p1 = players[0];
    snapshot.players[1..].copy_from_slice(&players[1..]);
    snapshot.on[1..].copy_from_slice(&on[1..]);
}

fn apply_keyboard_pad(p: &mut AcnhPadState, pad: KeyboardPad, buttons: u64) {
    p.buttons |= buttons;
    // Only an axis the keyboard drove replaces the controller's; C++ sets one only when its key is
    // held.
    if pad.lx != 0 {
        p.lx = pad.lx;
    }
    if pad.ly != 0 {
        p.ly = pad.ly;
    }
    if pad.rx != 0 {
        p.rx = pad.rx;
    }
    if pad.ry != 0 {
        p.ry = pad.ry;
    }
}

#[derive(Clone, Copy)]
struct Snapshot {
    p1: AcnhPadState,
    players: [AcnhPadState; K_MAX_PLAYERS],
    on: [bool; K_MAX_PLAYERS],
}

static SNAPSHOT: Mutex<Snapshot> = Mutex::new(Snapshot {
    p1: ZERO_PAD,
    players: [ZERO_PAD; K_MAX_PLAYERS],
    on: [false; K_MAX_PLAYERS],
});

// ---- the settings screen hooks and player reads ------------------------------------------------

fn controller_name_string() -> String {
    {
        let info = PAD_INFO.lock_or_recover();
        if info.set && !info.name.is_empty() {
            return info.name.clone();
        }
    }
    // Before the main thread has sampled (the game opens its fonts while booting): the first
    // connected pad.
    let mut name = String::new();
    let mut count = 0;
    // SAFETY: SDL writes the count; the returned list (or null) is freed below.
    let ids = unsafe { SDL_GetGamepads(&mut count) };
    if !ids.is_null() {
        if count > 0 {
            // SAFETY: `ids` is non-null with `count > 0` entries; SDL returns a name or null.
            name = cstr_lossy(unsafe { SDL_GetGamepadNameForID(*ids) });
        }
        // SAFETY: `ids` is the list `SDL_GetGamepads` returned, freed once.
        unsafe { SDL_free(ids.cast()) };
    }
    name
}

fn controller_kind_string() -> String {
    {
        let info = PAD_INFO.lock_or_recover();
        if info.set && !info.kind.is_empty() {
            return info.kind.clone();
        }
    }
    let mut kind = String::new();
    let mut count = 0;
    // SAFETY: SDL writes the count; the returned list (or null) is freed below.
    let ids = unsafe { SDL_GetGamepads(&mut count) };
    if !ids.is_null() {
        if count > 0 {
            // SAFETY: `ids` is non-null with `count > 0` entries.
            let id = unsafe { *ids };
            // SAFETY: `id` is a listed gamepad id.
            let type_id = unsafe { SDL_GetGamepadTypeForID(id) };
            // SAFETY: SDL returns a static name for a type id, or null.
            let type_name = cstr_lossy(unsafe { SDL_GetGamepadStringForType(type_id) });
            // SAFETY: `id` is a listed gamepad id.
            let vendor = unsafe { SDL_GetGamepadVendorForID(id) };
            kind = input::kind_of_type(&type_name, type_id, vendor).to_string();
        }
        // SAFETY: `ids` is the list `SDL_GetGamepads` returned, freed once.
        unsafe { SDL_free(ids.cast()) };
    }
    kind
}

/// `controller_name()`, copied into `out` like `acnh_platform_host_window_title`; the full length
/// is returned.
#[no_mangle]
pub extern "C" fn acnh_platform_controller_name(out: *mut c_char, cap: usize) -> usize {
    crate::platform::copy_str_to_buf(&controller_name_string(), out, cap)
}

/// `controller_kind()`, copied into `out`; the full length is returned.
#[no_mangle]
pub extern "C" fn acnh_platform_controller_kind(out: *mut c_char, cap: usize) -> usize {
    crate::platform::copy_str_to_buf(&controller_kind_string(), out, cap)
}

/// Rounds the 0..1 strengths to SDL's 16 bits and queues the rumble on player 1's pad to the main
/// thread.
#[no_mangle]
pub extern "C" fn acnh_platform_rumble(low_freq: f32, high_freq: f32, duration_ms: u32) {
    let low = input::rumble_value(low_freq);
    let high = input::rumble_value(high_freq);
    super::post(Box::new(move || {
        let pad = pad_ptr(GAMEPAD.load(Ordering::Relaxed));
        if !pad.is_null() {
            // SAFETY: the gamepad is the main thread's, which runs this queued work.
            unsafe { SDL_RumbleGamepad(pad, low, high, duration_ms) };
        }
    }));
}

/// Player 1's sample, merged into the caller's pad, then the input script.
///
/// # Safety
/// `p` must be null or point to a writable `AcnhPadState`.
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_read_pad(p: *mut AcnhPadState) {
    if p.is_null() {
        return;
    }
    let sample = SNAPSHOT.lock_or_recover().p1;
    // SAFETY: `p` is valid per the caller contract.
    unsafe {
        input::merge_pad(sample, &mut *p);
        crate::input::acnh_input_script(p);
    }
}

/// Players 2.. (`index` 1..): the controller that holds each, false when that player has none.
///
/// # Safety
/// `p` must be null or point to a writable `AcnhPadState`.
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_read_player_pad(index: i32, p: *mut AcnhPadState) -> bool {
    if index < 1 || index as usize >= K_MAX_PLAYERS || p.is_null() {
        return false;
    }
    let snapshot = SNAPSHOT.lock_or_recover();
    if !snapshot.on[index as usize] {
        return false;
    }
    // SAFETY: `p` is valid per the caller contract.
    unsafe { *p = snapshot.players[index as usize] };
    true
}
