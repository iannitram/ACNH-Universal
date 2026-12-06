//! The SDL host's input mapping, in pure Rust: the gamepad's positions to the console's buttons,
//! the keyboard bindings, the USB keyboard report, and the `PadKeys` debounce for typing keys.
//!
//! Ported from `read_gamepad`, `sample_input`'s keyboard part, `InputOptions`/`kKeyNames` and
//! `pad_keys.h` as they were in the former host wrappers (`platform_unix_host.cpp` and, for
//! Windows, `platform_win_host.cpp` now hold the C++ hooks).
//! Nothing here calls SDL and nothing here is wired into the loop yet.

// #630 wires these items into the SDL host's input loop; until then nothing calls them.
#![allow(dead_code)]

use crate::input::{
    key_types, AcnhPadState, K_A, K_B, K_DOWN, K_L, K_LEFT, K_MAX_PLAYERS, K_MINUS, K_PLUS, K_R,
    K_RIGHT, K_STICK_L, K_STICK_MAX, K_STICK_R, K_UP, K_X, K_Y, K_ZL, K_ZR,
};

// ---- SDL's gamepad positions -------------------------------------------------------------------

/// `SDL_GamepadButton` (`SDL_gamepad.h`): SDL names the face buttons by position, not by letter.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GamepadButton {
    South = 0,
    East = 1,
    West = 2,
    North = 3,
    Back = 4,
    Guide = 5,
    Start = 6,
    LeftStick = 7,
    RightStick = 8,
    LeftShoulder = 9,
    RightShoulder = 10,
    DpadUp = 11,
    DpadDown = 12,
    DpadLeft = 13,
    DpadRight = 14,
}

/// `SDL_GamepadAxis` (`SDL_gamepad.h`).
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GamepadAxis {
    LeftX = 0,
    LeftY = 1,
    RightX = 2,
    RightY = 3,
    LeftTrigger = 4,
    RightTrigger = 5,
}

// ---- keyboard tables ---------------------------------------------------------------------------

/// `kKeyNames`: the config name and the default SDL key name of each binding, in the settings' order.
pub const KEY_NAMES: [(&str, &str); 22] = [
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

/// The button of each binding at indices 8..21, in the same order as [`KEY_NAMES`].
pub const KEY_BUTTONS: [u64; 14] = [
    K_A, K_B, K_X, K_Y, K_L, K_R, K_ZL, K_ZR, K_PLUS, K_MINUS, K_UP, K_DOWN, K_LEFT, K_RIGHT,
];

// SDL scancodes are USB HID usages (`SDL_scancode.h`).
const SCANCODE_RETURN: usize = 40;
const SCANCODE_ESCAPE: usize = 41;
const SCANCODE_BACKSPACE: usize = 42;
const SCANCODE_RIGHT: usize = 79;
const SCANCODE_LEFT: usize = 80;
const SCANCODE_DOWN: usize = 81;
const SCANCODE_UP: usize = 82;
const SCANCODE_KP_ENTER: usize = 88;

// ---- controller read ----------------------------------------------------------------------------

/// One controller's buttons, exactly as `read_gamepad` builds them from SDL's held positions and
/// trigger values. `guide_opens_settings` is player 1's pad only in the Mac host.
pub fn pad_buttons(
    held: impl Fn(GamepadButton) -> bool,
    left_trigger: i32,
    right_trigger: i32,
    bottom_confirm: bool,
    guide_opens_settings: bool,
) -> u64 {
    // The buttons whose console bit does not depend on the layout.
    const FIXED: [(GamepadButton, u64); 12] = [
        (GamepadButton::North, K_X),
        (GamepadButton::West, K_Y),
        (GamepadButton::LeftShoulder, K_L),
        (GamepadButton::RightShoulder, K_R),
        (GamepadButton::Start, K_PLUS),
        (GamepadButton::Back, K_MINUS),
        (GamepadButton::LeftStick, K_STICK_L),
        (GamepadButton::RightStick, K_STICK_R),
        (GamepadButton::DpadLeft, K_LEFT),
        (GamepadButton::DpadUp, K_UP),
        (GamepadButton::DpadRight, K_RIGHT),
        (GamepadButton::DpadDown, K_DOWN),
    ];
    let mut buttons = 0u64;
    for (button, bit) in FIXED {
        if held(button) {
            buttons |= bit;
        }
    }
    // Guide/Home opens the settings screen as Minus+Plus does; it is a chord only where the host
    // enables it, so a player 2 pad does not reach the game with it.
    if guide_opens_settings && held(GamepadButton::Guide) {
        buttons |= K_PLUS | K_MINUS;
    }
    // Xbox layout: confirm (A) is the bottom face button. Console layout: it is the east one.
    let east = held(GamepadButton::East);
    let south = held(GamepadButton::South);
    let confirm = if bottom_confirm { south } else { east };
    let cancel = if bottom_confirm { east } else { south };
    if confirm {
        buttons |= K_A;
    }
    if cancel {
        buttons |= K_B;
    }
    if left_trigger > 12000 {
        buttons |= K_ZL;
    }
    if right_trigger > 12000 {
        buttons |= K_ZR;
    }
    buttons
}

/// `layout_auto ? !nintendo_pad : xbox_layout`: whether the bottom face button is confirm.
pub fn bottom_confirm(layout_auto: bool, xbox_layout: bool, nintendo_pad: bool) -> bool {
    if layout_auto {
        !nintendo_pad
    } else {
        xbox_layout
    }
}

/// One stick axis: zero inside the open deadzone `(-deadzone, deadzone)`, clamped to
/// `±K_STICK_MAX`, and negated when `invert`. Y axes invert because SDL's down is positive and
/// Horizon's up is positive.
pub fn stick_axis(value: i32, deadzone: i32, invert: bool) -> i32 {
    if value > -deadzone && value < deadzone {
        return 0;
    }
    let v = value.clamp(-K_STICK_MAX, K_STICK_MAX);
    if invert {
        -v
    } else {
        v
    }
}

/// `input.deadzone` as a percentage of the axis: `clamp(pct, 5, 50) * 32767 / 100`.
pub fn deadzone_from_percent(pct: i32) -> i32 {
    pct.clamp(5, 50) * 32767 / 100
}

// ---- the pad-info cache and the join rule -------------------------------------------------------

/// `nx::nintendo_pad_by`: Nintendo's own pad, by SDL's name for its type ("switchpro", "joyconleft",
/// ...) or Nintendo's USB vendor id (`0x057e`, for adapters and licensed pads typed "standard").
pub fn nintendo_pad_by(type_name: &str, vendor: u16) -> bool {
    type_name.starts_with("switch") || type_name.starts_with("joycon") || vendor == 0x057e
}

// `SDL_GamepadType` (`SDL_gamepad.h`): only the values the kind looks at.
const GAMEPAD_TYPE_XBOX360: i32 = 2;
const GAMEPAD_TYPE_XBOXONE: i32 = 3;
const GAMEPAD_TYPE_PS3: i32 = 4;
const GAMEPAD_TYPE_PS4: i32 = 5;
const GAMEPAD_TYPE_PS5: i32 = 6;

/// `kind_of_type`: "switch" (Nintendo's own), "xbox", "playstation" or "generic", from SDL's type id
/// and its name for the type (`nintendo_pad_by`).
pub fn kind_of_type(type_name: &str, type_id: i32, vendor: u16) -> &'static str {
    if nintendo_pad_by(type_name, vendor) {
        return "switch";
    }
    match type_id {
        GAMEPAD_TYPE_XBOX360 | GAMEPAD_TYPE_XBOXONE => "xbox",
        GAMEPAD_TYPE_PS3 | GAMEPAD_TYPE_PS4 | GAMEPAD_TYPE_PS5 => "playstation",
        _ => "generic",
    }
}

/// The first free player slot a waiting pad's press claims (`0` = player 1), or `None` when the pad
/// pressed nothing or every slot is taken.
pub fn join_slot(occupied: [bool; K_MAX_PLAYERS], pressed: u64) -> Option<usize> {
    if pressed == 0 {
        return None;
    }
    occupied.iter().position(|&on| !on)
}

/// The pad the button prompts follow (`controller_kind`, `controller_name`): the lowest joined
/// player's, else the first waiting pad's, else none (`0`). So when player 1's pad leaves while
/// player 2's stays, the prompts follow player 2's pad rather than the keyboard.
pub fn prompt_pad(players: &[usize; K_MAX_PLAYERS], waiting: &[usize]) -> usize {
    players
        .iter()
        .copied()
        .find(|&pad| pad != 0)
        .or_else(|| waiting.first().copied())
        .unwrap_or(0)
}

/// The log line for a change of the pad the prompts follow, `None` when nothing changed. `before`
/// is the last `(kind, name)` logged (`None` at start); `kind` is `""` with no controller.
pub fn prompt_change_line(before: Option<(&str, &str)>, kind: &str, name: &str) -> Option<String> {
    if before == Some((kind, name)) {
        return None;
    }
    if kind.is_empty() {
        // Nothing to say at start with no controller: the keyboard is the default.
        return before.map(|_| "input: button prompts follow the keyboard (no controller)".into());
    }
    Some(format!("input: button prompts follow {name} ({kind})"))
}

/// Which SDL joystick driver reads a pad, from its GUID as `SDL_GUIDToString` writes it (32 hex
/// digits). `SDL_CreateJoystickGUID` puts the driver's signature in byte 14, hex digits 28..30:
/// `'h'` HIDAPI (SDL reads the pad's own HID reports), `'m'` Apple's GameController framework
/// (`SDL_mfijoystick.m`, `GCController`), `'v'` SDL's virtual joystick (the test pad); the macOS
/// IOKit driver writes none (0).
pub fn sdl_driver_of_guid(guid: &str) -> &'static str {
    match guid
        .get(28..30)
        .and_then(|hex| u8::from_str_radix(hex, 16).ok())
    {
        Some(b'h') => "HIDAPI",
        Some(b'm') => "GameController",
        Some(b'v') => "virtual",
        Some(0) => "IOKit",
        _ => "other",
    }
}

/// The press that joins is kept from the game until it is released: `(suppress, joining)`, where
/// `suppress` hides the sample and `joining` is the state the next sample keeps.
pub fn hold_joined_press(joining: bool, buttons: u64) -> (bool, bool) {
    if joining && buttons != 0 {
        (true, true)
    } else {
        (false, false)
    }
}

/// One rumble strength: the 0..1 setting clamped and scaled to SDL's 16 bits.
pub fn rumble_value(freq: f32) -> u16 {
    (freq.clamp(0.0, 1.0) * 65535.0) as u16
}

/// `read_pad`'s merge into the caller's pad: the sample's buttons are added and its non-zero sticks
/// replace the caller's.
pub fn merge_pad(sample: AcnhPadState, p: &mut AcnhPadState) {
    p.buttons |= sample.buttons;
    if sample.lx != 0 {
        p.lx = sample.lx;
    }
    if sample.ly != 0 {
        p.ly = sample.ly;
    }
    if sample.rx != 0 {
        p.rx = sample.rx;
    }
    if sample.ry != 0 {
        p.ry = sample.ry;
    }
}

// ---- keyboard on the pad ------------------------------------------------------------------------

/// What the keyboard adds to player 1's pad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyboardPad {
    pub buttons: u64,
    pub lx: i32,
    pub ly: i32,
    pub rx: i32,
    pub ry: i32,
}

/// The keyboard part of `sample_input`, for a focused window and without the settings screen's
/// split (`ui_key_buttons`, which stays in #630's wiring).
///
/// While typing, only the cursor keys, Return/KP_Enter and Backspace stay on the pad. Otherwise the
/// bound sticks drive the sticks and the bound buttons their bits: stick bindings are [`KEY_NAMES`]
/// indices 0..8 (move_up, move_down, move_left, move_right, then cam_up, cam_down, cam_left,
/// cam_right) and button bindings are 8..21, in [`KEY_BUTTONS`]'s order. Backspace is Minus when
/// Minus is bound to Escape.
pub fn keyboard_pad(
    held_key: impl Fn(usize) -> bool,
    button_key: impl Fn(usize) -> bool,
    keys: &[usize; 22],
    keys2: &[usize; 22],
    typing: bool,
    ui_text_field: bool,
) -> KeyboardPad {
    let mut buttons = 0u64;
    let mut pad = keyboard_pad_with(
        held_key,
        button_key,
        |_, bit| buttons |= bit,
        keys,
        keys2,
        typing,
        ui_text_field,
    );
    pad.buttons = buttons;
    pad
}

/// [`keyboard_pad`] with `press` seeing each `(scancode, button bit)` the keys add, so the caller can
/// keep the bits the settings screen acts on by itself (`ui_key_buttons`) apart from the pad's.
/// The returned pad's `buttons` is zero: `press` decides where each bit goes.
#[allow(clippy::too_many_arguments)]
pub fn keyboard_pad_with(
    held_key: impl Fn(usize) -> bool,
    button_key: impl Fn(usize) -> bool,
    mut press: impl FnMut(usize, u64),
    keys: &[usize; 22],
    keys2: &[usize; 22],
    typing: bool,
    ui_text_field: bool,
) -> KeyboardPad {
    let mut pad = KeyboardPad::default();
    if typing {
        for (key, bits) in [
            (SCANCODE_UP, K_UP),
            (SCANCODE_DOWN, K_DOWN),
            (SCANCODE_LEFT, K_LEFT),
            (SCANCODE_RIGHT, K_RIGHT),
            (SCANCODE_RETURN, K_PLUS),
            (SCANCODE_KP_ENTER, K_PLUS),
            (SCANCODE_BACKSPACE, K_B),
        ] {
            if button_key(key) {
                press(key, bits);
            }
        }
    } else if !ui_text_field {
        let stick = |i: usize| held_key(keys[i]) || held_key(keys2[i]);
        if stick(2) {
            pad.lx = -K_STICK_MAX;
        }
        if stick(3) {
            pad.lx = K_STICK_MAX;
        }
        if stick(0) {
            pad.ly = K_STICK_MAX;
        }
        if stick(1) {
            pad.ly = -K_STICK_MAX;
        }
        if stick(6) {
            pad.rx = -K_STICK_MAX;
        }
        if stick(7) {
            pad.rx = K_STICK_MAX;
        }
        if stick(4) {
            pad.ry = K_STICK_MAX;
        }
        if stick(5) {
            pad.ry = -K_STICK_MAX;
        }
        for (i, &bit) in KEY_BUTTONS.iter().enumerate() {
            for key in [keys[8 + i], keys2[8 + i]] {
                if button_key(key) {
                    press(key, bit);
                }
            }
        }
        if button_key(SCANCODE_BACKSPACE) && keys[17] == SCANCODE_ESCAPE {
            press(SCANCODE_BACKSPACE, K_MINUS);
        }
    }
    pad
}

// ---- the USB keyboard report --------------------------------------------------------------------

/// The seven keys that stay on the pad while the game's text entry takes the keyboard.
fn is_pad_key(usage: usize) -> bool {
    matches!(
        usage,
        SCANCODE_UP
            | SCANCODE_DOWN
            | SCANCODE_LEFT
            | SCANCODE_RIGHT
            | SCANCODE_RETURN
            | SCANCODE_KP_ENTER
            | SCANCODE_BACKSPACE
    )
}

/// The USB HID report `sample_input` builds: usages 4..=231 (SDL scancodes are USB HID usages),
/// except the seven pad keys while typing.
pub fn usb_report(held: impl Fn(usize) -> bool, typing: bool) -> [u8; 32] {
    let mut report = [0u8; 32];
    for usage in 4..=231usize {
        if !held(usage) {
            continue;
        }
        if typing && is_pad_key(usage) {
            continue;
        }
        report[usage / 8] |= 1u8 << (usage % 8);
    }
    report
}

/// The `KeyboardModifier` bits `set_keyboard` takes: Control 1, Shift 2, LeftAlt 4, RightAlt 8,
/// Gui 16, CapsLock 256, ScrollLock 512 and NumLock 1024.
#[allow(clippy::too_many_arguments)]
pub fn modifier_bits(
    ctrl: bool,
    shift: bool,
    lalt: bool,
    ralt: bool,
    gui: bool,
    caps: bool,
    scroll: bool,
    num: bool,
) -> u64 {
    u64::from(ctrl)
        | (u64::from(shift) << 1)
        | (u64::from(lalt) << 2)
        | (u64::from(ralt) << 3)
        | (u64::from(gui) << 4)
        | (u64::from(caps) << 8)
        | (u64::from(scroll) << 9)
        | (u64::from(num) << 10)
}

// ---- PadKeys (pad_keys.h) -----------------------------------------------------------------------

/// `PadKeys::kKeys`: SDL_SCANCODE_COUNT.
pub const PAD_KEYS: usize = 512;

/// The game's state one sample sees (`PadKeys::Game`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Game {
    /// The frames it presented.
    pub frame: u64,
    /// `keyboard_state_known()`.
    pub known: bool,
    /// `keyboard_typing()`.
    pub typing: bool,
}

#[derive(Clone, Copy)]
struct Key {
    held: bool,
    typed: bool,
    button: bool,
    /// When it was pressed.
    ms: u64,
    frame: u64,
}

const EMPTY_KEY: Key = Key {
    held: false,
    typed: false,
    button: false,
    ms: 0,
    frame: 0,
};

/// A key that types may be the first letter of the game's text entry, so it must not also press a
/// pad button. Unless the game reports its text entry, the only sign of it is a key turned into a
/// character; such a key is a button only while held, after 120 ms and two presented frames, and
/// not at all if the keys typed at any time since then. A stick key counts at once.
pub struct PadKeys {
    keys: [Key; PAD_KEYS],
}

impl Default for PadKeys {
    fn default() -> Self {
        Self::new()
    }
}

impl PadKeys {
    pub const fn new() -> Self {
        Self {
            keys: [EMPTY_KEY; PAD_KEYS],
        }
    }

    /// One sample. `held` is SDL_GetKeyboardState, `None` while the window does not have focus.
    pub fn update(&mut self, held: Option<&[bool]>, now_ms: u64, game: Game) {
        for (i, key) in self.keys.iter_mut().enumerate() {
            let is_held = held.is_some_and(|h| h.get(i).copied().unwrap_or(false));
            if !is_held {
                *key = EMPTY_KEY;
                continue;
            }
            if !key.held {
                *key = Key {
                    held: true,
                    typed: false,
                    button: false,
                    ms: now_ms,
                    frame: game.frame,
                };
            }
            key.typed |= game.typing;
            key.button = !key_types(i as i32)
                || (!key.typed
                    && (game.known
                        || (now_ms.wrapping_sub(key.ms) >= 120 && game.frame >= key.frame + 2)));
        }
    }

    /// For a stick.
    pub fn held(&self, key: usize) -> bool {
        (1..PAD_KEYS).contains(&key) && self.keys[key].held
    }

    /// For a button.
    pub fn button(&self, key: usize) -> bool {
        (1..PAD_KEYS).contains(&key) && self.keys[key].button
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_button_map_each_row_alone() {
        let cases = [
            (GamepadButton::North, K_X),
            (GamepadButton::West, K_Y),
            (GamepadButton::LeftShoulder, K_L),
            (GamepadButton::RightShoulder, K_R),
            (GamepadButton::Start, K_PLUS),
            (GamepadButton::Back, K_MINUS),
            (GamepadButton::LeftStick, K_STICK_L),
            (GamepadButton::RightStick, K_STICK_R),
            (GamepadButton::DpadLeft, K_LEFT),
            (GamepadButton::DpadUp, K_UP),
            (GamepadButton::DpadRight, K_RIGHT),
            (GamepadButton::DpadDown, K_DOWN),
        ];
        for (button, bit) in cases {
            let got = pad_buttons(|b| b == button, 0, 0, false, false);
            assert_eq!(got, bit, "{button:?} alone");
        }
    }

    #[test]
    fn confirm_swaps_by_layout() {
        // Xbox layout: the bottom (south) button is A, the east one B.
        assert_eq!(
            pad_buttons(|b| b == GamepadButton::South, 0, 0, true, false),
            K_A
        );
        assert_eq!(
            pad_buttons(|b| b == GamepadButton::East, 0, 0, true, false),
            K_B
        );
        // Console/Nintendo layout: east is A, south is B.
        assert_eq!(
            pad_buttons(|b| b == GamepadButton::East, 0, 0, false, false),
            K_A
        );
        assert_eq!(
            pad_buttons(|b| b == GamepadButton::South, 0, 0, false, false),
            K_B
        );
    }

    #[test]
    fn bottom_confirm_resolution() {
        assert!(bottom_confirm(true, false, false)); // auto, not Nintendo's own
        assert!(!bottom_confirm(true, false, true)); // auto, Nintendo's own
        assert!(!bottom_confirm(true, true, true)); // auto still looks at the pad
        assert!(bottom_confirm(false, true, false)); // forced xbox
        assert!(!bottom_confirm(false, false, false)); // forced console
        assert!(!bottom_confirm(false, false, true)); // forced console, Nintendo's own
    }

    #[test]
    fn auto_layout_agrees_with_the_glyph_layout() {
        let cases = [
            ("xbox360", GAMEPAD_TYPE_XBOX360, 0x045e),
            ("xboxone", GAMEPAD_TYPE_XBOXONE, 0x045e),
            ("ps4", GAMEPAD_TYPE_PS4, 0x054c),
            ("ps5", GAMEPAD_TYPE_PS5, 0x054c),
            ("standard", 1, 0),
            ("switchpro", 7, 0x057e),
            ("joyconleft", 8, 0x057e),
            ("standard", 1, 0x057e),
        ];
        for (name, id, vendor) in cases {
            let confirm = bottom_confirm(true, false, nintendo_pad_by(name, vendor));
            assert_eq!(
                confirm,
                kind_of_type(name, id, vendor) != "switch",
                "{name} ({id:#x}, {vendor:#06x})"
            );
        }
    }

    #[test]
    fn auto_bottom_and_east_by_pad() {
        // Xbox 360: the bottom button confirms and the east one cancels.
        assert_eq!(
            pad_buttons(
                |b| b == GamepadButton::South,
                0,
                0,
                bottom_confirm(true, false, false),
                false
            ),
            K_A
        );
        assert_eq!(
            pad_buttons(
                |b| b == GamepadButton::East,
                0,
                0,
                bottom_confirm(true, false, false),
                false
            ),
            K_B
        );
        // Switch Pro keeps its positional mapping: south is B, east is A.
        assert_eq!(
            pad_buttons(
                |b| b == GamepadButton::South,
                0,
                0,
                bottom_confirm(true, false, true),
                false
            ),
            K_B
        );
        assert_eq!(
            pad_buttons(
                |b| b == GamepadButton::East,
                0,
                0,
                bottom_confirm(true, false, true),
                false
            ),
            K_A
        );
    }

    #[test]
    fn guide_is_a_settings_chord_only_when_enabled() {
        assert_eq!(
            pad_buttons(|b| b == GamepadButton::Guide, 0, 0, false, true),
            K_PLUS | K_MINUS
        );
        assert_eq!(
            pad_buttons(|b| b == GamepadButton::Guide, 0, 0, false, false),
            0
        );
    }

    #[test]
    fn trigger_threshold() {
        assert_eq!(pad_buttons(|_| false, 12000, 0, false, false), 0);
        assert_eq!(pad_buttons(|_| false, 12001, 0, false, false), K_ZL);
        assert_eq!(pad_buttons(|_| false, 0, 12000, false, false), 0);
        assert_eq!(pad_buttons(|_| false, 0, 12001, false, false), K_ZR);
    }

    #[test]
    fn stick_axis_deadzone_clamp_and_invert() {
        let dz = 7849;
        assert_eq!(stick_axis(0, dz, false), 0);
        assert_eq!(stick_axis(dz - 1, dz, false), 0);
        assert_eq!(stick_axis(-(dz - 1), dz, false), 0);
        assert_eq!(stick_axis(dz, dz, false), dz);
        assert_eq!(stick_axis(-dz, dz, false), -dz);
        assert_eq!(stick_axis(40000, dz, false), K_STICK_MAX);
        assert_eq!(stick_axis(-40000, dz, false), -K_STICK_MAX);
        assert_eq!(stick_axis(10000, dz, false), 10000);
        assert_eq!(stick_axis(10000, dz, true), -10000);
        assert_eq!(stick_axis(-10000, dz, true), 10000);
        assert_eq!(stick_axis(40000, dz, true), -K_STICK_MAX);
    }

    #[test]
    fn deadzone_percent() {
        assert_eq!(deadzone_from_percent(24), 7864);
        assert_eq!(deadzone_from_percent(4), 1638); // clamped up to 5
        assert_eq!(deadzone_from_percent(60), 16383); // clamped down to 50
    }

    #[test]
    fn key_table_and_button_bits() {
        let expected = [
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
        assert_eq!(KEY_NAMES, expected);
        assert_eq!(
            KEY_BUTTONS,
            [
                K_A, K_B, K_X, K_Y, K_L, K_R, K_ZL, K_ZR, K_PLUS, K_MINUS, K_UP, K_DOWN, K_LEFT,
                K_RIGHT
            ]
        );
    }

    fn binding_keys() -> [usize; 22] {
        let mut keys = [0usize; 22];
        for (i, key) in keys.iter_mut().enumerate() {
            *key = 100 + i;
        }
        keys
    }

    #[test]
    fn keyboard_pad_typing_keeps_only_the_seven_keys() {
        let keys = [0usize; 22];
        let keys2 = [0usize; 22];
        // Every key is a button: while typing only the seven pad keys remain.
        let pad = keyboard_pad(|_| true, |_| true, &keys, &keys2, true, false);
        assert_eq!(pad.buttons, K_UP | K_DOWN | K_LEFT | K_RIGHT | K_PLUS | K_B);
        assert_eq!((pad.lx, pad.ly, pad.rx, pad.ry), (0, 0, 0, 0));

        // A key outside the seven stays off the pad.
        let pad = keyboard_pad(
            |_| true,
            |key| key == SCANCODE_ESCAPE,
            &keys,
            &keys2,
            true,
            false,
        );
        assert_eq!(pad.buttons, 0);
    }

    #[test]
    fn keyboard_pad_typing_keys_by_literal_usage() {
        let keys = [0usize; 22];
        let keys2 = [0usize; 22];
        // USB HID usages written out, so a wrong constant above cannot hide here.
        let cases = [
            (79usize, K_RIGHT),
            (80, K_LEFT),
            (81, K_DOWN),
            (82, K_UP),
            (40, K_PLUS),
            (88, K_PLUS),
            (42, K_B),
        ];
        for (usage, bit) in cases {
            let pad = keyboard_pad(|_| false, |k| k == usage, &keys, &keys2, true, false);
            assert_eq!(pad.buttons, bit, "usage {usage} while typing");
        }
    }

    #[test]
    fn keyboard_pad_sticks() {
        let keys = binding_keys();
        let keys2 = [0usize; 22];
        let cases: [(usize, (i32, i32, i32, i32)); 8] = [
            (0, (0, K_STICK_MAX, 0, 0)),
            (1, (0, -K_STICK_MAX, 0, 0)),
            (2, (-K_STICK_MAX, 0, 0, 0)),
            (3, (K_STICK_MAX, 0, 0, 0)),
            (4, (0, 0, 0, K_STICK_MAX)),
            (5, (0, 0, 0, -K_STICK_MAX)),
            (6, (0, 0, -K_STICK_MAX, 0)),
            (7, (0, 0, K_STICK_MAX, 0)),
        ];
        for (index, direction) in cases {
            let key = keys[index];
            let pad = keyboard_pad(|k| k == key, |_| false, &keys, &keys2, false, false);
            assert_eq!(
                (pad.lx, pad.ly, pad.rx, pad.ry),
                direction,
                "stick binding {index}"
            );
        }
        // The second binding of a stick works too.
        let mut keys2 = keys;
        keys2[3] = 300;
        let pad = keyboard_pad(|k| k == 300, |_| false, &keys, &keys2, false, false);
        assert_eq!(pad.lx, K_STICK_MAX);
    }

    #[test]
    fn keyboard_pad_buttons() {
        let keys = binding_keys();
        let keys2 = [0usize; 22];
        for (i, &want) in KEY_BUTTONS.iter().enumerate() {
            let key = keys[8 + i];
            let pad = keyboard_pad(|_| false, |k| k == key, &keys, &keys2, false, false);
            assert_eq!(pad.buttons, want, "button binding {i}");
        }
        // The second binding of a button works too.
        let mut keys2 = [0usize; 22];
        keys2[8 + 3] = 400;
        let pad = keyboard_pad(|_| false, |k| k == 400, &keys, &keys2, false, false);
        assert_eq!(pad.buttons, K_Y);
    }

    #[test]
    fn keyboard_pad_escape_backspace_and_text_field() {
        let keys = binding_keys();
        let keys2 = [0usize; 22];

        // Minus bound to Escape: Backspace is Minus as well.
        let mut escape_minus = keys;
        escape_minus[17] = SCANCODE_ESCAPE;
        let pad = keyboard_pad(
            |_| false,
            |key| key == SCANCODE_BACKSPACE,
            &escape_minus,
            &keys2,
            false,
            false,
        );
        assert_eq!(pad.buttons, K_MINUS);

        // Minus elsewhere: Backspace presses no Minus here.
        let mut other_minus = keys;
        other_minus[17] = 200;
        let pad = keyboard_pad(
            |_| false,
            |key| key == SCANCODE_BACKSPACE,
            &other_minus,
            &keys2,
            false,
            false,
        );
        assert_eq!(pad.buttons, 0);

        // An open text field takes the keys: the pad bindings are off.
        let pad = keyboard_pad(|_| true, |_| true, &keys, &keys2, false, true);
        assert_eq!(pad, KeyboardPad::default());
    }

    fn report_bit(report: &[u8; 32], usage: usize) -> u8 {
        (report[usage / 8] >> (usage % 8)) & 1
    }

    #[test]
    fn usb_report_usages_and_typing_exclusions() {
        // Usages 4 and 231 are in the report; 3 and 232 are outside it.
        let report = usb_report(|_| true, false);
        assert_eq!(report_bit(&report, 4), 1);
        assert_eq!(report_bit(&report, 3), 0);
        assert_eq!(report_bit(&report, 231), 1);
        assert_eq!(report_bit(&report, 232), 0);

        // Neither usage 3 nor 232 appears even when "held".
        assert_eq!(usb_report(|u| u == 3 || u == 232, false), [0u8; 32]);

        // While typing the seven pad keys are left out, and the rest stays.
        let report = usb_report(|_| true, true);
        for key in [
            SCANCODE_UP,
            SCANCODE_DOWN,
            SCANCODE_LEFT,
            SCANCODE_RIGHT,
            SCANCODE_RETURN,
            SCANCODE_KP_ENTER,
            SCANCODE_BACKSPACE,
        ] {
            assert_eq!(report_bit(&report, key), 0, "pad key {key} while typing");
        }
        assert_eq!(report_bit(&report, 4), 1);
    }

    #[test]
    fn modifier_bits_each_flag() {
        assert_eq!(
            modifier_bits(true, false, false, false, false, false, false, false),
            1
        );
        assert_eq!(
            modifier_bits(false, true, false, false, false, false, false, false),
            2
        );
        assert_eq!(
            modifier_bits(false, false, true, false, false, false, false, false),
            4
        );
        assert_eq!(
            modifier_bits(false, false, false, true, false, false, false, false),
            8
        );
        assert_eq!(
            modifier_bits(false, false, false, false, true, false, false, false),
            16
        );
        assert_eq!(
            modifier_bits(false, false, false, false, false, true, false, false),
            256
        );
        assert_eq!(
            modifier_bits(false, false, false, false, false, false, true, false),
            512
        );
        assert_eq!(
            modifier_bits(false, false, false, false, false, false, false, true),
            1024
        );
        assert_eq!(
            modifier_bits(true, false, true, false, true, false, true, false),
            1 | 4 | 16 | 512
        );
    }

    // ---- PadKeys, ported from tests/pad_keys_test.cpp ----

    const KEY_X: usize = 27; // USB usages: two keys that type, one that does not
    const KEY_ENTER: usize = 40;
    const KEY_SPACE: usize = 44;

    /// The platform loop samples each 2 ms and the game reads input once a frame, right after it
    /// presented the last. Its text entry types from the first key turned into a character until
    /// 250 ms after one that was not, as `input/` sees it.
    struct Host {
        keys: PadKeys,
        game: Game,
        held: [bool; PAD_KEYS],
        key: usize,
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
                keys: PadKeys::new(),
                game: Game::default(),
                held: [false; PAD_KEYS],
                key: KEY_SPACE,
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
            self.keys.update(
                if focused {
                    Some(self.held.as_slice())
                } else {
                    None
                },
                self.ms,
                self.game,
            );
            if self.held[self.key] && !self.was_held {
                self.down_ms = self.ms;
                if self.game.typing && !self.game.known && self.probe == 0 {
                    self.probe = self.ms;
                }
            }
            self.was_held = self.held[self.key];
            if self.probe != 0 && self.ms - self.probe > 250 {
                self.probe = 0;
                self.game.typing = self.game.known && self.game.typing;
            }
            self.ms += 2;
            if self.ms < self.next_frame {
                return;
            }
            self.next_frame = self.ms + self.frame_ms;
            self.game.frame += 1;
            let b = self.keys.button(self.key) && !self.game.typing;
            let d = self.held[self.key];
            if b && !self.saw_button {
                if self.buttons == 0 {
                    self.pressed_for = self.ms - self.down_ms;
                }
                self.buttons += 1;
            }
            if d && !self.saw_key && self.text_entry && !self.full {
                self.chars += 1;
                self.game.typing = true;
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

        /// The frame that begins now takes this long.
        fn stall(&mut self, time: u64) {
            self.next_frame = self.ms + time;
        }

        fn tap(&mut self, time: u64, after: u64) {
            self.held[self.key] = true;
            self.run(time);
            self.held[self.key] = false;
            self.run(after);
        }
    }

    #[test]
    fn pad_keys_playing() {
        for frame_ms in [16u64, 33, 50] {
            let mut start = 0u64;
            while start < 50 {
                for key in [KEY_SPACE, KEY_ENTER] {
                    for known in [false, true] {
                        let mut h = Host::new();
                        h.key = key;
                        h.frame_ms = frame_ms;
                        h.game.known = known;
                        h.run(100 + start);
                        h.tap(300, 300);
                        assert_eq!(h.buttons, 1);
                        // At the game's next frame; a key that may type after 120 ms, or two
                        // frames if they take longer.
                        let wait = if key == KEY_SPACE && !known { 120 } else { 0 };
                        assert!(
                            h.pressed_for >= wait && h.pressed_for <= wait + frame_ms + 6,
                            "key {key} known {known} frame {frame_ms}: {}",
                            h.pressed_for
                        );
                    }
                }
                let mut h = Host::new(); // a stick direction, at once
                h.frame_ms = frame_ms;
                h.run(100 + start);
                h.held[KEY_X] = true;
                h.sample(true);
                assert!(h.keys.held(KEY_X) && !h.keys.button(KEY_X));
                start += 3;
            }
        }
    }

    #[test]
    fn pad_keys_typing() {
        for key in [KEY_SPACE, KEY_X] {
            for frame_ms in [16u64, 33, 66, 100] {
                let mut start = 0u64;
                while start < 100 {
                    for time in [30u64, 60, 90, 200, 400] {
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
                    start += 7;
                }
            }
        }
    }

    #[test]
    fn pad_keys_typing_stall() {
        for key in [KEY_SPACE, KEY_X] {
            for frame_ms in [16u64, 33, 66, 100] {
                for stall in [150u64, 200, 300, 1000, 5000] {
                    for time in [20u64, 60, 90, 150, 250, 400, 1200, 6000] {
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
    fn pad_keys_typing_full() {
        for key in [KEY_SPACE, KEY_X] {
            for frame_ms in [16u64, 33, 66] {
                for time in [30u64, 80, 110] {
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

                    // Already full when it opened: no sign of it at all.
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

        // Pressed while it typed and held longer than those 250 ms: still no button; the next
        // press is one again.
        let mut h = Host::new();
        h.text_entry = true;
        h.run(200);
        h.tap(60, 200);
        h.text_entry = false;
        h.tap(1500, 100);
        assert_eq!(h.chars, 1);
        assert_eq!(h.buttons, 0);
        assert!(!h.game.typing);
        h.tap(300, 100);
        assert_eq!(h.buttons, 1);

        // The same for a game that reports its text entry, which closes while the key is held.
        let mut k = Host::new();
        k.game.known = true;
        k.game.typing = true;
        k.held[KEY_SPACE] = true;
        k.run(100);
        k.game.typing = false;
        k.run(500);
        assert_eq!(k.buttons, 0);
    }

    #[test]
    fn pad_keys_third_tap() {
        for frame_ms in [16u64, 33, 50] {
            for gap in [2u64, 20, 60] {
                let mut h = Host::new();
                h.frame_ms = frame_ms;
                h.run(100);
                for _ in 0..8 {
                    h.tap(80, gap); // 80 ms each: together long enough, but none of them is
                }
                assert_eq!(h.buttons, 0);
            }
        }
        for gap in [60u64, 100] {
            let mut h = Host::new();
            h.key = KEY_ENTER;
            h.run(100);
            for _ in 0..6 {
                h.tap(60, gap);
            }
            assert_eq!(h.buttons, 6);
        }
    }

    #[test]
    fn pad_keys_focus() {
        let mut h = Host::new();
        h.held[KEY_SPACE] = true;
        h.run(300);
        assert!(h.keys.held(KEY_SPACE) && h.keys.button(KEY_SPACE));
        h.sample(false);
        assert!(!h.keys.held(KEY_SPACE) && !h.keys.button(KEY_SPACE));
        h.sample(true);
        // Counted from now.
        assert!(h.keys.held(KEY_SPACE) && !h.keys.button(KEY_SPACE));
        assert!(!h.keys.held(0) && !h.keys.button(PAD_KEYS));
    }

    // ---- the kinds, the join rule, rumble and the merge ----

    #[test]
    fn nintendo_pad_by_type_name_and_vendor() {
        assert!(nintendo_pad_by("switchpro", 0));
        assert!(nintendo_pad_by("joyconleft", 0));
        assert!(nintendo_pad_by("standard", 0x057e));
        assert!(!nintendo_pad_by("xbox360", 0x045e));
        assert!(!nintendo_pad_by("", 0));
    }

    #[test]
    fn kind_of_type_by_sdl_type() {
        // Nintendo first: its vendor id wins over the type.
        assert_eq!(kind_of_type("switchpro", 7, 0x057e), "switch");
        assert_eq!(kind_of_type("standard", 1, 0x057e), "switch");
        assert_eq!(kind_of_type("xbox360", 2, 0x045e), "xbox");
        assert_eq!(kind_of_type("xboxone", 3, 0x045e), "xbox");
        assert_eq!(kind_of_type("ps3", 4, 0x054c), "playstation");
        assert_eq!(kind_of_type("ps4", 5, 0x054c), "playstation");
        assert_eq!(kind_of_type("ps5", 6, 0x054c), "playstation");
        assert_eq!(kind_of_type("standard", 1, 0), "generic");
    }

    #[test]
    fn join_rule_first_free_slot_on_a_press() {
        assert_eq!(join_slot([false; K_MAX_PLAYERS], K_A), Some(0));
        assert_eq!(join_slot([true, false, false, false], K_A), Some(1));
        assert_eq!(join_slot([true, true, false, false], K_A), Some(2));
        // Nothing pressed: no join. All slots taken: no join.
        assert_eq!(join_slot([false; K_MAX_PLAYERS], 0), None);
        assert_eq!(join_slot([true; K_MAX_PLAYERS], K_A), None);
    }

    #[test]
    fn a_joining_press_is_held_until_released() {
        // Just joined with a press: the game sees nothing, and the pad keeps joining.
        assert_eq!(hold_joined_press(true, K_A), (true, true));
        // Still held: still hidden.
        assert_eq!(hold_joined_press(true, K_A | K_B), (true, true));
        // Released: shown, and no longer joining; the next press is a real one.
        assert_eq!(hold_joined_press(true, 0), (false, false));
        assert_eq!(hold_joined_press(false, K_A), (false, false));
    }

    #[test]
    fn prompts_follow_the_lowest_joined_player_then_a_waiting_pad() {
        // Player 1 in hand: theirs.
        assert_eq!(prompt_pad(&[11, 22, 0, 0], &[33]), 11);
        // Player 1's pad left, player 2's stays: player 2's, not the waiting pad's or none.
        assert_eq!(prompt_pad(&[0, 22, 0, 0], &[33]), 22);
        // Nobody joined yet: the first pad connected.
        assert_eq!(prompt_pad(&[0; K_MAX_PLAYERS], &[33, 44]), 33);
        // No controller at all.
        assert_eq!(prompt_pad(&[0; K_MAX_PLAYERS], &[]), 0);
    }

    #[test]
    fn prompt_change_is_logged_once_per_change() {
        // Start with no controller: silent. Start with one: said.
        assert_eq!(prompt_change_line(None, "", ""), None);
        assert_eq!(
            prompt_change_line(None, "xbox", "Xbox Wireless Controller").as_deref(),
            Some("input: button prompts follow Xbox Wireless Controller (xbox)")
        );
        // The same pad every turn: silent.
        let xbox = Some(("xbox", "Xbox Wireless Controller"));
        assert_eq!(
            prompt_change_line(xbox, "xbox", "Xbox Wireless Controller"),
            None
        );
        // Unplugged mid-game, then another kind plugged in.
        assert_eq!(
            prompt_change_line(xbox, "", "").as_deref(),
            Some("input: button prompts follow the keyboard (no controller)")
        );
        assert_eq!(
            prompt_change_line(
                Some(("", "")),
                "playstation",
                "DualSense Wireless Controller"
            )
            .as_deref(),
            Some("input: button prompts follow DualSense Wireless Controller (playstation)")
        );
    }

    #[test]
    fn sdl_driver_from_guid_byte_14() {
        // SDL_CreateJoystickGUID layout: bus, crc, vendor, 0, product, 0, version, signature, data.
        // A wired Xbox pad through GameController ('m' = 0x6d), bus Bluetooth (MFi hardcodes it).
        assert_eq!(
            sdl_driver_of_guid("050000005e040000130b000000016d00"),
            "GameController"
        );
        // A DualSense through HIDAPI ('h' = 0x68).
        assert_eq!(
            sdl_driver_of_guid("030000004c050000e60c000000016800"),
            "HIDAPI"
        );
        // The test pad: SDL's virtual joystick ('v' = 0x76), driver data = joystick type 1.
        assert_eq!(
            sdl_driver_of_guid("ff000000000000000000000000007601"),
            "virtual"
        );
        // IOKit writes no signature.
        assert_eq!(
            sdl_driver_of_guid("030000005e0400008e02000000000000"),
            "IOKit"
        );
        assert_eq!(sdl_driver_of_guid("short"), "other");
        assert_eq!(
            sdl_driver_of_guid("0300000000000000000000000000zz00"),
            "other"
        );
    }

    #[test]
    fn rumble_clamps_to_sixteen_bits() {
        assert_eq!(rumble_value(-1.0), 0);
        assert_eq!(rumble_value(0.0), 0);
        assert_eq!(rumble_value(0.5), 32767);
        assert_eq!(rumble_value(1.0), 65535);
        assert_eq!(rumble_value(2.0), 65535);
    }

    #[test]
    fn read_pad_merges_buttons_and_nonzero_sticks() {
        let sample = AcnhPadState {
            buttons: K_A | K_PLUS,
            lx: 0,
            ly: 100,
            rx: -5,
            ry: 0,
        };
        let mut p = AcnhPadState {
            buttons: K_B,
            lx: 10,
            ly: 0,
            rx: 0,
            ry: 0,
        };
        merge_pad(sample, &mut p);
        assert_eq!(p.buttons, K_A | K_B | K_PLUS);
        assert_eq!((p.lx, p.ly, p.rx, p.ry), (10, 100, -5, 0));
    }
}
