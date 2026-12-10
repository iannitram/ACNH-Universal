//! Public `extern "C"` `acnh_input_*` boundary implementing `nn::hid` Npad state ring buffers,
//! keyboard/mouse/touch-screen polling, vibration pass-through, and touch-overlay layout editor
//! hooks (split from `input.rs` in issue #356).

#[allow(unused_imports)]
use super::*;

// ---- Public extern "C" API ----

/// Installs the host callback table from `runtime/src/input_wrapper.cpp`.
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_set_host(host: *const AcnhInputHost) {
    let new_host = if host.is_null() {
        AcnhInputHost::default()
    } else {
        // SAFETY: Caller passes a valid pointer to `AcnhInputHost`.
        unsafe { *host }
    };
    crate::ffi::set_log(new_host.log);
    let mu = HOST.get_or_init(|| Mutex::new(new_host));
    if let Ok(mut guard) = mu.lock() {
        *guard = new_host;
    }
}

/// Fills an `NpadFullKeyState` / `NpadJoyDualState` / `NpadHandheldState` (0x28 bytes).
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_get_npad_state(out: *mut u8, id: u32) {
    get_npad_state_inner(out, id);
}

/// Fills up to `count` `NpadFullKeyState` entries (0x28 bytes each), newest first.
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_get_npad_states_full_key(
    out: *mut u8,
    n: i32,
    id: u32,
    lr: u64,
) -> u64 {
    let calls = FULL_KEY_CALLS.fetch_add(1, Ordering::Relaxed) + 1;
    if calls.is_multiple_of(3000) {
        let desc = host_describe(lr);
        host_log(&format!("hid: {calls} full-key reads (lr {desc})"));
    }
    if n < 1 || out.is_null() {
        return 0;
    }
    let mu = HISTORIES_MU.get_or_init(|| {
        Mutex::new([
            VecDeque::new(),
            VecDeque::new(),
            VecDeque::new(),
            VecDeque::new(),
        ])
    });
    let mut histories = mu.lock().unwrap_or_else(|e| e.into_inner());
    get_npad_state_inner(out, id);
    if (id as usize) >= K_MAX_PLAYERS || !connected(id) {
        if (id as usize) < K_MAX_PLAYERS {
            histories[id as usize].clear();
        }
        return 1;
    }
    let mut now = [0u8; 0x28];
    // SAFETY: `out` is non-null and holds 0x28 bytes written by `get_npad_state_inner`.
    unsafe {
        std::ptr::copy_nonoverlapping(out, now.as_mut_ptr(), 0x28);
    }
    let history = &mut histories[id as usize];
    history.push_front(now);
    if history.len() > 16 {
        history.pop_back();
    }
    let count = (n as usize).min(history.len());
    for (k, entry) in history.iter().enumerate().take(count).skip(1) {
        // SAFETY: `out` has room for `count` 0x28-byte entries.
        unsafe {
            std::ptr::copy_nonoverlapping(entry.as_ptr(), out.add(0x28 * k), 0x28);
        }
    }
    count as u64
}

/// Fills one disconnected `Npad*State` entry (0x28 bytes) for non-full-key styles.
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_get_npad_states_other(out: *mut u8, n: i32, id: u32) -> u64 {
    let cur_name = host_hle_current_name();
    {
        let mu = SEEN_OTHER_READS.get_or_init(|| Mutex::new(HashSet::new()));
        let mut seen = mu.lock().unwrap_or_else(|e| e.into_inner());
        if seen.insert((id, cur_name.clone())) {
            host_log(&format!(
                "hid: reads id {id:#x} via {cur_name} (not connected)"
            ));
        }
    }
    if n < 1 || out.is_null() {
        return 0;
    }
    let sampling = G_SAMPLING.load(Ordering::Relaxed) as i64;
    // SAFETY: `out` is non-null and points to 0x28 bytes.
    unsafe {
        std::ptr::write_bytes(out, 0, 0x28);
        write_i64(out, 0, sampling);
    }
    1
}

/// Fills one disconnected `MouseState` entry (0x28 bytes).
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_get_mouse_states(out: *mut u8, n: i32) -> u64 {
    if n < 1 || out.is_null() {
        return 0;
    }
    let sampling = G_SAMPLING.load(Ordering::Relaxed) as i64;
    // SAFETY: `out` is non-null and points to 0x28 bytes.
    unsafe {
        std::ptr::write_bytes(out, 0, 0x28);
        write_i64(out, 0, sampling);
    }
    1
}

/// Zeroes a `DebugPadState` (0x20 bytes).
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_get_debug_pad_state(out: *mut u8) {
    if out.is_null() {
        return;
    }
    // SAFETY: `out` is non-null and points to 0x20 bytes.
    unsafe {
        std::ptr::write_bytes(out, 0, 0x20);
    }
}

/// Fills a `KeyboardState` (0x30 bytes).
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_get_keyboard_state(out: *mut u8) {
    if out.is_null() {
        return;
    }
    let kbd = kbd_lock().lock().unwrap_or_else(|e| e.into_inner());
    let sampling = G_SAMPLING.load(Ordering::Relaxed) as i64;
    // SAFETY: `out` is non-null and points to 0x30 bytes.
    unsafe {
        write_i64(out, 0, sampling);
        write_u32(out, 8, kbd.mods as u32);
        write_u32(out, 12, 1);
        std::ptr::copy_nonoverlapping(kbd.keys.as_ptr(), out.add(16), 32);
    }
}

/// Records that the game called `nn::hid::GetKeyCode`.
#[no_mangle]
pub extern "C" fn acnh_input_note_keycode() {
    G_KEYCODE_MS.store(now_ms(), Ordering::Relaxed);
    if !G_TYPING_KNOWN.load(Ordering::Relaxed) && !G_TYPING.swap(true, Ordering::Relaxed) {
        host_log("hid: the game types with the keyboard: its keys no longer drive the pad");
    }
}

/// Returns `kStyleFullKey` (`1`) when `id` is connected, `0` otherwise.
#[no_mangle]
pub extern "C" fn acnh_input_get_npad_style_set(id: u32) -> u64 {
    if STYLE_SET_LOGGED.fetch_add(1, Ordering::Relaxed) < 4 {
        host_log(&format!("hid: GetNpadStyleSet id {id:#x}"));
    }
    if connected(id) {
        u64::from(K_STYLE_FULL_KEY)
    } else {
        0
    }
}

/// Writes player 1's vibration device handle when `id == 0` and `count > 0`.
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_get_vibration_device_handles(
    out: *mut u8,
    count: i32,
    id: u32,
) -> u64 {
    if id == 0 && !out.is_null() && count > 0 {
        // SAFETY: `out` is non-null.
        unsafe {
            write_u32(out, 0, 1);
        }
        return 1;
    }
    0
}

/// Fills `VibrationDeviceInfo` (LRA, Left).
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_get_vibration_device_info(out: *mut u8) {
    if out.is_null() {
        return;
    }
    // SAFETY: `out` is non-null and holds 8 bytes.
    unsafe {
        write_u32(out, 0, 1);
        write_u32(out, 4, 1);
    }
}

/// Forwards rumble to the host when `input.rumble` is enabled.
#[no_mangle]
pub extern "C" fn acnh_input_send_vibration_value(amp_low: f32, amp_high: f32) {
    if config_get_bool("input.rumble", true) {
        if amp_low > 0.001 || amp_high > 0.001 {
            host_rumble(amp_low, amp_high, 60);
        } else {
            host_rumble(0.0, 0.0, 0);
        }
    }
}

/// Fills `ControllerSupportResultInfo` with the number of connected players.
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_show_controller_support(out: *mut u8) {
    let mut players: i8 = 0;
    for id in 0..K_MAX_PLAYERS as u32 {
        if connected(id) {
            players += 1;
        }
    }
    host_log(&format!("hid: controller applet: {players} player(s)"));
    if !out.is_null() {
        // SAFETY: `out` is non-null and holds 8 bytes.
        unsafe {
            write_i8(out, 0, players);
            write_u32(out, 4, 0);
        }
    }
}

/// Fills `TouchScreenState<1>`.
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_get_touch_screen_state1(out: *mut u8, lr: u64) {
    if acnh_envflag::flag("NX_TRACE_TOUCH") && TRACE_TOUCH_1.fetch_add(1, Ordering::Relaxed) < 3 {
        let desc = host_describe(lr);
        host_log(&format!("hid: GetTouchScreenState<1> from {desc}"));
    }
    if out.is_null() {
        return;
    }
    // SAFETY: `out` is non-null and points to `TouchScreenState<1>`.
    unsafe {
        fill_touch(out, 0);
    }
}

/// Whether the caller moves touches up by `by`: `sub wN, wN, #by` in its code, from the call to
/// its first `ret`. Of ACNH's two callers `guiTouchManager` does, the bulletin board's handwriting
/// does not.
fn moves_touches_up(lr: u64, by: u32) -> bool {
    if by == 0 {
        return false;
    }
    let Some(m) = crate::loader::module_at_internal(lr) else {
        return false;
    };
    let end = lr.saturating_add(0x800).min(m.base.saturating_add(m.size));
    touches_up_before_ret(lr, end, by)
}

/// Whether the code in `[pc, end)` subtracts `by` (`sub wN, wN, #by`) before its first `ret`.
pub(crate) fn touches_up_before_ret(mut pc: u64, end: u64, by: u32) -> bool {
    if by == 0 {
        return false;
    }
    while pc + 4 <= end {
        // SAFETY: `pc` is within the code being scanned: a loaded module, or a buffer in a test.
        let w = unsafe { (pc as *const u32).read_unaligned() };
        if w == 0xD65F_03C0 {
            return false; // ret
        }
        if (w & 0xFFFF_FC00) == (0x5100_0000 | (by << 10)) {
            return true;
        }
        pc += 4;
    }
    false
}

/// Fills `TouchScreenState<16>` (returns 1 on success, 0 when `count < 1`).
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_get_touch_screen_states16(
    out: *mut u8,
    count: i32,
    lr: u64,
) -> u64 {
    if acnh_envflag::flag("NX_TRACE_TOUCH") && TRACE_TOUCH_16.fetch_add(1, Ordering::Relaxed) < 3 {
        let desc = host_describe(lr);
        host_log(&format!(
            "hid: GetTouchScreenStates<16>(count {count}) from {desc}"
        ));
    }
    if count < 1 || out.is_null() {
        return 0;
    }
    let bias = host_touch_y_bias();
    let y_bias = if moves_touches_up(lr, bias) { bias } else { 0 };
    // SAFETY: `out` is non-null and points to `TouchScreenState<16>`.
    unsafe {
        std::ptr::write_bytes(out, 0, 0x10 + 0x28 * 16);
        fill_touch(out, y_bias);
    }
    1
}

/// Fills `NpadControllerColor` (dark grey body, black buttons).
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_get_npad_controller_color(p0: *mut u8, p1: *mut u8) {
    for p in [p0, p1] {
        if !p.is_null() {
            // SAFETY: `p` is non-null and holds 8 bytes.
            unsafe {
                write_u32(p, 0, 0xFF2D_2D2D);
                write_u32(p, 4, 0xFF0F_0F0F);
            }
        }
    }
}

/// Returns `true` and the hovered position when a new hover event occurred.
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_mouse_take_hover(out_x: *mut u32, out_y: *mut u32) -> bool {
    let frame = host_frame();
    let mut ti = touch_lock().lock().unwrap_or_else(|e| e.into_inner());
    let scripted_until = ti.hover.scripted_until;
    let moves: Vec<Scripted> = {
        let st = script_lock().lock().unwrap_or_else(|e| e.into_inner());
        st.entries
            .iter()
            .copied()
            .filter(|s| s.move_mouse && s.frame <= frame && s.frame >= scripted_until)
            .collect()
    };
    for s in moves {
        if s.frame >= ti.hover.scripted_until {
            ti.hover.x = s.tx;
            ti.hover.y = s.ty;
            ti.hover.moves += 1;
            ti.hover.scripted_until = s.frame + 1;
        }
    }
    if ti.hover.moves == ti.hover.taken {
        return false;
    }
    ti.hover.taken = ti.hover.moves;
    if !out_x.is_null() {
        // SAFETY: Caller passes valid output pointers.
        unsafe { *out_x = ti.hover.x as u32 };
    }
    if !out_y.is_null() {
        // SAFETY: Caller passes valid output pointers.
        unsafe { *out_y = ti.hover.y as u32 };
    }
    true
}

/// Returns `true` and the tap coordinates/frame when a touch recently ended.
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_touch_take_tap(
    out_x: *mut u32,
    out_y: *mut u32,
    out_frame: *mut u64,
) -> bool {
    let mu = TAP_MU.get_or_init(|| Mutex::new(TapState::default()));
    let mut tap = mu.lock().unwrap_or_else(|e| e.into_inner());
    if !tap.pending {
        return false;
    }
    tap.pending = false;
    // SAFETY: Caller passes valid output pointers (or null, guarded).
    unsafe {
        // Signed as upstream: a tap left of the 16:9 UI is negative; the game reads it as int32.
        if !out_x.is_null() {
            *out_x = tap.x as u32;
        }
        if !out_y.is_null() {
            *out_y = tap.y as u32;
        }
        if !out_frame.is_null() {
            *out_frame = tap.frame;
        }
    }
    true
}

/// Holds `buttons` down for `frames` frames starting on the next frame (or 2 frames after any active hold).
#[no_mangle]
pub extern "C" fn acnh_input_hid_hold_buttons(buttons: u64, frames: u32) {
    let mut from = host_frame() + 1;
    let until = G_HELD_UNTIL.load(Ordering::Relaxed);
    if until + 2 > from {
        from = until + 2;
    }
    G_HELD_UNTIL.store(0, Ordering::Relaxed);
    G_HELD_BUTTONS.store(buttons, Ordering::Relaxed);
    G_HELD_FROM.store(from, Ordering::Relaxed);
    G_HELD_UNTIL.store(from + u64::from(frames), Ordering::Relaxed);
}

/// Updates the USB keyboard state (`modifiers` and 32-byte key bitmap).
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_set_keyboard(modifiers: u64, keys: *const u8) {
    if keys.is_null() {
        return;
    }
    // SAFETY: Caller passes a 32-byte array.
    let new_keys = unsafe { std::slice::from_raw_parts(keys, 32) };
    let mut kbd = kbd_lock().lock().unwrap_or_else(|e| e.into_inner());
    let now = now_ms();
    for u in 0..256 {
        let was = (kbd.keys[u / 8] >> (u % 8)) & 1 != 0;
        let is = (new_keys[u / 8] >> (u % 8)) & 1 != 0;
        if is
            && !was
            && key_types(u as i32)
            && G_TYPING.load(Ordering::Relaxed)
            && kbd.probe_ms == 0
        {
            kbd.probe_ms = now;
        }
    }
    if G_TYPING_KNOWN.load(Ordering::Relaxed) {
        kbd.probe_ms = 0;
    }
    if kbd.probe_ms != 0 && G_KEYCODE_MS.load(Ordering::Relaxed) >= kbd.probe_ms {
        kbd.probe_ms = 0;
    }
    if kbd.probe_ms != 0 && now - kbd.probe_ms > K_TYPING_PROBE_MS {
        kbd.probe_ms = 0;
        if G_TYPING.swap(false, Ordering::Relaxed) {
            host_log("hid: the game no longer types with the keyboard: its keys drive the pad");
        }
    }
    kbd.mods = modifiers;
    kbd.keys.copy_from_slice(new_keys);
}

/// Returns `true` while the game is actively typing with the keyboard.
#[no_mangle]
pub extern "C" fn acnh_input_keyboard_typing() -> bool {
    if G_TYPING_KNOWN.load(Ordering::Relaxed)
        && G_TYPING.load(Ordering::Relaxed)
        && host_frame() > G_ENTRY_FRAME.load(Ordering::Relaxed) + 3
    {
        set_text_entry(false);
    }
    G_TYPING.load(Ordering::Relaxed)
}

/// Reports whether the game's text entry UI is currently open.
#[no_mangle]
pub extern "C" fn acnh_input_keyboard_text_entry(open: bool) {
    G_TYPING_KNOWN.store(true, Ordering::Relaxed);
    G_ENTRY_FRAME.store(host_frame(), Ordering::Relaxed);
    set_text_entry(open);
}

/// Returns `true` once `acnh_input_keyboard_text_entry` has been called.
#[no_mangle]
pub extern "C" fn acnh_input_keyboard_state_known() -> bool {
    G_TYPING_KNOWN.load(Ordering::Relaxed)
}

/// A position across the picture (0..1) on the touch screen, whose 1280x720 are the 16:9 UI in
/// the picture's middle: `size` of its pixels span `1 / wider` of the picture.
pub(crate) fn to_touch(pos: f32, size: f32, wider: f32) -> i32 {
    (size / 2.0 + (pos - 0.5) * size * wider) as i32
}

/// Updates mouse touch / hover state from normalized window coordinates `(u, v)`.
#[no_mangle]
pub extern "C" fn acnh_input_set_mouse_touch(down: bool, u: f32, v: f32) {
    let mut ti = touch_lock().lock().unwrap_or_else(|e| e.into_inner());
    let x = (u - ti.box_rect[0]) / ti.box_rect[2];
    let y = (v - ti.box_rect[1]) / ti.box_rect[3];
    let inside = (0.0..1.0).contains(&x) && (0.0..1.0).contains(&y);
    let k = host_uw_factor();
    let px = to_touch(x, 1280.0, k.max(1.0));
    let py = to_touch(y, 720.0, if k > 0.0 { (1.0 / k).max(1.0) } else { 1.0 });
    if down && inside {
        if !ti.mouse.down {
            ti.mouse_tap = true;
        }
        ti.mouse = TouchState {
            down: true,
            x: px,
            y: py,
        };
    } else {
        ti.mouse.down = false;
        let dx = px - ti.hover.x;
        let dy = py - ti.hover.y;
        if inside && dx * dx + dy * dy >= 4 {
            ti.hover.x = px;
            ti.hover.y = py;
            ti.hover.moves += 1;
        }
    }
}

/// Where (u, v) across the window falls on the game's 1280x720 touch screen; false outside the picture. As the mouse,
/// a point on an ultrawide picture's bar is outside the 16:9 UI but still in the 1280x720 frame (`to_touch`).
fn touch_point(ti: &TouchInputState, u: f32, v: f32) -> (bool, i32, i32) {
    let x = (u - ti.box_rect[0]) / ti.box_rect[2];
    let y = (v - ti.box_rect[1]) / ti.box_rect[3];
    let k = host_uw_factor();
    let px = to_touch(x, 1280.0, k.max(1.0));
    let py = to_touch(y, 720.0, if k > 0.0 { (1.0 / k).max(1.0) } else { 1.0 });
    ((0.0..1.0).contains(&x) && (0.0..1.0).contains(&y), px, py)
}

/// A finger on the touch screen (Android), one at a time: false beside the picture (no touch). Cancels one still
/// down. Touches reach the game in order (`finger.rs`).
#[no_mangle]
pub extern "C" fn acnh_input_finger_down(u: f32, v: f32) -> bool {
    let mut ti = touch_lock().lock().unwrap_or_else(|e| e.into_inner());
    let (inside, px, py) = touch_point(&ti, u, v);
    if !inside {
        return false;
    }
    ti.fingers.begin(px, py);
    true
}

/// The finger moved; it may leave the picture and comes along its edge meanwhile. `drag`: from now on it is one,
/// whose end clicks nothing.
#[no_mangle]
pub extern "C" fn acnh_input_finger_move(u: f32, v: f32, drag: bool) {
    let mut ti = touch_lock().lock().unwrap_or_else(|e| e.into_inner());
    let b = ti.box_rect;
    let u = u.clamp(b[0], b[0] + b[2] * 0.9999);
    let v = v.clamp(b[1], b[1] + b[3] * 0.9999);
    let (_, px, py) = touch_point(&ti, u, v);
    ti.fingers.move_to(px, py, drag);
}

/// The finger lifted where it is.
#[no_mangle]
pub extern "C" fn acnh_input_finger_up() {
    let now = host_monotonic_ns();
    let mut ti = touch_lock().lock().unwrap_or_else(|e| e.into_inner());
    ti.fingers.end(now);
}

/// It was no touch (the system took the gesture): the game drops what it held.
#[no_mangle]
pub extern "C" fn acnh_input_finger_cancel() {
    let mut ti = touch_lock().lock().unwrap_or_else(|e| e.into_inner());
    ti.fingers.cancel();
}

/// Another finger's whole tap.
#[no_mangle]
pub extern "C" fn acnh_input_finger_tap(u: f32, v: f32) {
    let now = host_monotonic_ns();
    let mut ti = touch_lock().lock().unwrap_or_else(|e| e.into_inner());
    let (inside, px, py) = touch_point(&ti, u, v);
    if inside {
        ti.fingers.tap(px, py, now);
    }
}

/// The touch down is cancelled, and what the game has not seen yet is dropped.
#[no_mangle]
pub extern "C" fn acnh_input_fingers_clear() {
    let mut ti = touch_lock().lock().unwrap_or_else(|e| e.into_inner());
    ti.fingers.clear();
}

/// Where the finger (the mouse's left button) is down on the 1280x720 screen; false while it is up
/// (`games/acnh/pointer.cpp`'s `touch_held`).
///
/// # Safety
/// `out_x` and `out_y` are null or valid for a write.
#[no_mangle]
pub unsafe extern "C" fn acnh_input_touch_held(out_x: *mut i32, out_y: *mut i32) -> bool {
    let s = touch_sample();
    if !s.listed || (s.attributes & 2) != 0 {
        return false;
    }
    // SAFETY: the caller passes null or valid pointers.
    unsafe {
        if !out_x.is_null() {
            *out_x = s.x;
        }
        if !out_y.is_null() {
            *out_y = s.y;
        }
    }
    true
}

/// Sets the picture box in normalized window coordinates `(x, y, w, h)`.
#[no_mangle]
pub extern "C" fn acnh_input_set_picture_box(x: f32, y: f32, w: f32, h: f32) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let mut ti = touch_lock().lock().unwrap_or_else(|e| e.into_inner());
    ti.box_rect = [x, y, w, h];
}

/// Applies `NX_INPUT_SCRIPT` and/or records `NX_INPUT_RECORD` on `p`.
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_script(p: *mut AcnhPadState) {
    if p.is_null() {
        return;
    }
    let mu = INPUT_SCRIPT_MU.get_or_init(|| {
        let env = std::env::var("NX_INPUT_SCRIPT").ok();
        let recording = std::env::var_os("NX_INPUT_RECORD").is_some();
        let script = env.as_deref().map(parse_input_script).unwrap_or_default();
        Mutex::new(InputScriptRunner {
            has_env: env.is_some(),
            recording,
            start_ns: None,
            script,
            rec_down: [-1.0; 14],
            rec_init: false,
            rec_file: None,
        })
    });
    let mut runner = mu.lock().unwrap_or_else(|e| e.into_inner());
    if !runner.has_env && !runner.recording {
        return;
    }
    let now_ns = host_monotonic_ns();
    let start_ns = *runner.start_ns.get_or_insert(now_ns);
    let t = (now_ns.saturating_sub(start_ns)) as f64 / 1e9;
    // SAFETY: `p` is non-null.
    let pad = unsafe { &mut *p };
    if runner.recording {
        record_input(&mut runner, pad, t);
    }
    if !runner.has_env {
        return;
    }
    for s in &runner.script {
        if t >= s.at && t < s.at + s.hold {
            pad.buttons |= s.bits;
            if s.lx != 0 {
                pad.lx = s.lx;
            }
            if s.ly != 0 {
                pad.ly = s.ly;
            }
        }
    }
}

/// Returns `true` when on-screen touch controls are enabled.
#[no_mangle]
pub extern "C" fn acnh_input_touch_enabled() -> bool {
    static ENV_ON: OnceLock<bool> = OnceLock::new();
    let env_on = *ENV_ON.get_or_init(|| acnh_envflag::flag_or("NX_TOUCH_SHOW", true));
    env_on && config_get_bool("input.touch_controls", true)
}

/// Returns `true` when `NX_TOUCH_MIRROR` is on (`NX_TOUCH_MIRROR=1`).
#[no_mangle]
pub extern "C" fn acnh_input_touch_mirrored() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| acnh_envflag::flag("NX_TOUCH_MIRROR"))
}

/// Returns the touch overlay brightness scale relative to 85% baseline.
#[no_mangle]
pub extern "C" fn acnh_input_touch_opacity_scale() -> f32 {
    static ENV: OnceLock<i32> = OnceLock::new();
    let env = *ENV.get_or_init(|| env_int("NX_TOUCH_OPACITY", 0));
    let pct = if env != 0 {
        env
    } else {
        parse_c_int(&config_get("input.touch_opacity", "60")).unwrap_or(0)
    };
    pct.clamp(10, 100) as f32 / 85.0
}

/// Returns the game's touch button array and writes its length to `out_count`.
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_touch_buttons(
    out_count: *mut usize,
    aspect: f32,
) -> *const AcnhTouchButton {
    let (wonder, acnh) = current_game_kind();
    if acnh {
        let b = acnh_buttons(aspect);
        let on = RIGHT_STICK_HOST
            && config_get_bool(
                "input.touch_rstick",
                acnh_input_touch_right_stick_default(aspect),
            );
        if !out_count.is_null() {
            // The right stick is the last one: left out when it is off.
            // SAFETY: Caller passes a valid output pointer.
            unsafe { *out_count = if on { K_ACNH_COUNT } else { K_ACNH_RIGHT_STICK } };
        }
        return b;
    }
    if wonder {
        let v = wonder_buttons();
        if !out_count.is_null() {
            // SAFETY: Caller passes a valid output pointer.
            unsafe { *out_count = v.len() };
        }
        return v.as_ptr();
    }
    if !out_count.is_null() {
        // SAFETY: Caller passes a valid output pointer.
        unsafe { *out_count = 0 };
    }
    std::ptr::null()
}

/// Computes the resting position and radius of the virtual stick.
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_touch_stick_rest(
    mut aspect: f32,
    mirrored: bool,
    out_x: *mut f32,
    out_y: *mut f32,
    out_r: *mut f32,
) {
    let (_, acnh) = current_game_kind();
    let r = 0.12f32;
    if !(aspect > 0.5 && aspect < 5.0) {
        aspect = K_ACNH_ASPECT;
    }
    let mut dx = 0.15 * K_ACNH_ASPECT;
    let mut cy = 0.72f32;
    if acnh {
        let ptr = acnh_buttons(aspect);
        // Beside the d-pad, not over it: its right arrow's outer edge, then the stick's radius and a gap.
        // SAFETY: `acnh_buttons` returns a pointer to `K_ACNH_COUNT` elements.
        let right = unsafe { *ptr.add(K_ACNH_DPAD_RIGHT) };
        dx = right.x * aspect + right.r + r + 0.04;
        cy = (right.y - 0.14).clamp(r, 1.0 - r);
    }
    let x = if mirrored {
        1.0 - dx / aspect
    } else {
        dx / aspect
    };
    // SAFETY: Caller passes valid output pointers (or null, guarded).
    unsafe {
        if !out_x.is_null() {
            *out_x = x;
        }
        if !out_y.is_null() {
            *out_y = cy;
        }
        if !out_r.is_null() {
            *out_r = r;
        }
    }
}

/// Returns the static group name for touch button `index`, or null if unavailable.
#[no_mangle]
pub extern "C" fn acnh_input_touch_group(index: usize) -> *const c_char {
    let (_, acnh) = current_game_kind();
    if acnh && index < K_ACNH_COUNT {
        K_ACNH_GROUP_CSTRS[index]
    } else {
        std::ptr::null()
    }
}

/// Returns the static label string for touch button `index`.
#[no_mangle]
pub extern "C" fn acnh_input_touch_label(index: usize) -> *const c_char {
    if index >= K_ACNH_COUNT {
        return c"".as_ptr();
    }
    if index < 2 && G_FACE_SWAPPED.load(Ordering::Relaxed) {
        return K_ACNH_LABEL_CSTRS[1 - index];
    }
    K_ACNH_LABEL_CSTRS[index]
}

/// Moves `group` by `(dx, dy)` screen heights and persists `input.touch_layout`.
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_touch_layout_move(
    group: *const c_char,
    dx: f32,
    dy: f32,
    mut aspect: f32,
) {
    if group.is_null() {
        return;
    }
    // SAFETY: Caller passes a valid NUL-terminated string.
    let Ok(group_str) = (unsafe { CStr::from_ptr(group) }).to_str() else {
        return;
    };
    if !(aspect > 0.5 && aspect < 5.0) {
        aspect = K_ACNH_ASPECT;
    }
    let shown = acnh_input_touch_right_stick_default(aspect);
    let was_off_half = G_RSTICK_OFF_HALF.load(Ordering::Relaxed);
    let mut offsets = parse_layout(&config_get("input.touch_layout", ""));
    let mut found = false;
    for o in &mut offsets {
        if o.group == group_str {
            o.dx += dx;
            o.dy += dy;
            found = true;
        }
    }
    if !found {
        offsets.push(TouchOffset {
            group: group_str.to_string(),
            dx,
            dy,
        });
    }
    let scale = touch_size_scale();
    for o in &mut offsets {
        if o.group == group_str {
            clamp_offset(group_str, aspect, scale, &mut o.dx, &mut o.dy);
        }
    }
    let mut all = String::new();
    for o in &offsets {
        if !all.is_empty() {
            all.push(';');
        }
        all.push_str(&format!("{}:{:.4},{:.4}", o.group, o.dx, o.dy));
    }
    config_set("input.touch_layout", &all);
    if !RIGHT_STICK_HOST {
        return; // no right stick here: nothing of it to note
    }
    // A right stick shown by default does not vanish when a group and it overlap, which takes nothing from the buttons
    // (touch_hit); apart again, nothing is kept. On the left stick's half only its own move from outside shows it, until
    // one brings it out: a move that stays there, where larger controls put it, says nothing.
    acnh_buttons(aspect);
    let off_half = G_RSTICK_OFF_HALF.load(Ordering::Relaxed);
    if group_str == K_ACNH_GROUPS[K_ACNH_RIGHT_STICK] && (off_half || was_off_half) {
        let on = if off_half { "0" } else { "1" };
        if config_get("input.touch_rstick_half", "") != on {
            config_set("input.touch_rstick_half", on);
        }
    }
    if !shown {
        return;
    }
    let kept = if G_RSTICK_OFF_BUTTONS.load(Ordering::Relaxed) {
        ""
    } else {
        "1"
    };
    if config_get("input.touch_rstick_kept", "") != kept {
        config_set("input.touch_rstick_kept", kept);
    }
}

/// Every group back to its place; the player's Right stick setting stays.
#[no_mangle]
pub extern "C" fn acnh_input_touch_layout_reset() {
    config_set("input.touch_layout", "");
    for key in ["input.touch_rstick_kept", "input.touch_rstick_half"] {
        if !config_get(key, "").is_empty() {
            config_set(key, "");
        }
    }
}

/// Settings > Controls > Hide the stick at rest (`input.touch_stick_hide`).
#[no_mangle]
pub extern "C" fn acnh_input_touch_stick_hidden() -> bool {
    config_get_bool("input.touch_stick_hide", false)
}

/// Whether ACNH's right stick has its place free on a screen of that shape: clear of the buttons and of the left
/// stick's half.
#[no_mangle]
pub extern "C" fn acnh_input_touch_right_stick_fits(aspect: f32) -> bool {
    if !RIGHT_STICK_HOST {
        return false;
    }
    acnh_buttons(aspect);
    G_RSTICK_OFF_BUTTONS.load(Ordering::Relaxed) && G_RSTICK_OFF_HALF.load(Ordering::Relaxed)
}

// Whether the player's own move put the right stick on the left stick's half (after acnh_buttons): what
// touch_layout_move noted, or, for a layout saved without that note, where its offset puts it at 100 %.
fn right_stick_put_on_half() -> bool {
    config_get_bool(
        "input.touch_rstick_half",
        G_RSTICK_MOVED_ON_HALF.load(Ordering::Relaxed),
    )
}

/// Whether the right stick is on unless the player chose: it fits, or what keeps it from fitting is the player's
/// doing in the layout editor (a button moved over it while it was on, or its own move onto the left stick's half).
#[no_mangle]
pub extern "C" fn acnh_input_touch_right_stick_default(aspect: f32) -> bool {
    if !RIGHT_STICK_HOST {
        return false;
    }
    acnh_buttons(aspect);
    (G_RSTICK_OFF_HALF.load(Ordering::Relaxed) || right_stick_put_on_half())
        && (G_RSTICK_OFF_BUTTONS.load(Ordering::Relaxed)
            || config_get_bool("input.touch_rstick_kept", false))
}

/// Settings > Controls > Touch the game's screen (`input.touch_screen`): ACNH only, whose UI answers touches.
#[no_mangle]
pub extern "C" fn acnh_input_touch_screen_enabled() -> bool {
    let (_, acnh) = current_game_kind();
    acnh && config_get_bool("input.touch_screen", true)
}

/// Whether a touch at `(x, y)` may go to the game's screen: on no drawn control, and not so close to a button that
/// the thumb meant it (the middle of the face buttons' diamond too).
#[no_mangle]
pub extern "C" fn acnh_input_touch_screen_at(x: f32, y: f32, aspect: f32) -> bool {
    if !acnh_input_touch_screen_enabled() || acnh_input_touch_hit(x, y, aspect) != 0 {
        return false;
    }
    let mut n = 0usize;
    // SAFETY: `n` is a live local the callee writes to; the returned table is static.
    let ptr = unsafe { acnh_input_touch_buttons(&mut n as *mut usize, aspect) };
    if ptr.is_null() || n == 0 {
        return true;
    }
    // SAFETY: `ptr` points to `n` `AcnhTouchButton` elements.
    let buttons = unsafe { std::slice::from_raw_parts(ptr, n) };
    !buttons.iter().any(|b| {
        b.button != K_TOUCH_RIGHT_STICK
            && ((x - b.x) * aspect).hypot(y - b.y) < b.r * K_BUTTON_REACH + (0.5 * b.r).max(0.04)
    })
}

/// How far across the screen the stick's zone goes (0..1; from the right edge when mirrored): half of it, or less with
/// Settings > Controls > Smaller stick area (`input.touch_stick_small`), a little past the stick's ring, from a third of
/// the screen to half of it.
#[no_mangle]
pub extern "C" fn acnh_input_touch_stick_zone(mut aspect: f32) -> f32 {
    if !acnh_input_touch_screen_enabled() || !config_get_bool("input.touch_stick_small", false) {
        return 0.5;
    }
    if !(aspect > 0.5 && aspect < 5.0) {
        aspect = K_ACNH_ASPECT;
    }
    const BEYOND_RING: f32 = 0.18; // screen heights
    let (mut x, mut y, mut r) = (0.0f32, 0.0f32, 0.0f32);
    // SAFETY: the three outputs are live locals.
    unsafe { acnh_input_touch_stick_rest(aspect, false, &mut x, &mut y, &mut r) };
    ((x * aspect + r + BEYOND_RING) / aspect).clamp(1.0 / 3.0, 0.5)
}

/// Where a finger that landed on no drawn control goes: 0 nowhere, 1 the (left) stick, 2 the game's touch screen
/// (`touch_layout.h`'s `TouchZone`).
#[no_mangle]
pub extern "C" fn acnh_input_touch_zone(x: f32, y: f32, aspect: f32) -> i32 {
    let zone = acnh_input_touch_stick_zone(aspect);
    let stick = if acnh_input_touch_mirrored() {
        x > 1.0 - zone
    } else {
        x < zone
    };
    if stick {
        1
    } else if acnh_input_touch_screen_at(x, y, aspect) {
        2
    } else {
        0
    }
}

/// Returns the button under normalized coordinates `(x, y)` on a screen of `aspect`, or `0`.
#[no_mangle]
pub extern "C" fn acnh_input_touch_hit(x: f32, y: f32, aspect: f32) -> u64 {
    let mut n = 0usize;
    // SAFETY: `n` is a live local the callee writes to; the returned table is static.
    let ptr = unsafe { acnh_input_touch_buttons(&mut n as *mut usize, aspect) };
    if ptr.is_null() || n == 0 {
        return 0;
    }
    // SAFETY: `ptr` points to `n` `AcnhTouchButton` elements.
    let buttons = unsafe { std::slice::from_raw_parts(ptr, n) };
    let mut best = 0u64;
    let mut best_d = 1e9f32;
    // The right stick answers only where no button does: those answer as without it, wherever the player put them.
    let mut right_stick = false;
    for b in buttons {
        let d = ((x - b.x) * aspect).hypot(y - b.y) / b.r;
        if b.button == K_TOUCH_RIGHT_STICK {
            right_stick = d < K_STICK_REACH;
        } else if d < K_BUTTON_REACH && d < best_d {
            best = b.button;
            best_d = d;
        }
    }
    if best != 0 {
        best
    } else if right_stick {
        K_TOUCH_RIGHT_STICK
    } else {
        0
    }
}

/// Fills `out` with up to `max` demo overlay circles when `NX_OVERLAY_DEMO` is set.
#[no_mangle]
///
/// # Safety
///
/// All non-null pointers passed from C++ must be valid for the expected size.
pub unsafe extern "C" fn acnh_input_touch_overlay(out: *mut AcnhOverlayShape, max: usize) -> usize {
    static DEMO: OnceLock<bool> = OnceLock::new();
    if !*DEMO.get_or_init(|| acnh_envflag::flag("NX_OVERLAY_DEMO")) {
        return 0;
    }
    if out.is_null() || max == 0 {
        return 0;
    }
    let mut n = 0usize;
    let ptr = acnh_input_touch_buttons(&mut n as *mut usize, K_ACNH_ASPECT);
    let mut k = 0usize;
    if !ptr.is_null() && n > 0 {
        // SAFETY: `ptr` points to `n` `AcnhTouchButton` elements and `out` holds `max`.
        let buttons = unsafe { std::slice::from_raw_parts(ptr, n) };
        // The buttons as before the right stick (Android's, drawn by its host): the desktop demo as it was.
        for b in buttons.iter().filter(|b| b.button != K_TOUCH_RIGHT_STICK) {
            if k >= max {
                break;
            }
            // SAFETY: `k < max`.
            unsafe {
                *out.add(k) = AcnhOverlayShape {
                    x: b.x,
                    y: b.y,
                    r: b.r,
                    alpha: 0.22,
                    label: 0,
                };
            }
            k += 1;
        }
    }
    let (mut sx, mut sy, mut sr) = (0.0f32, 0.0f32, 0.0f32);
    acnh_input_touch_stick_rest(
        K_ACNH_ASPECT,
        false,
        &mut sx as *mut f32,
        &mut sy as *mut f32,
        &mut sr as *mut f32,
    );
    if k < max {
        // SAFETY: `k < max`.
        unsafe {
            *out.add(k) = AcnhOverlayShape {
                x: sx,
                y: sy,
                r: sr,
                alpha: 0.10,
                label: 0,
            };
        }
        k += 1;
    }
    k
}
