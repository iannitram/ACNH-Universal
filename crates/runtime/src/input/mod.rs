//! `nn::hid` HLE, scripted/recorded input, and drawn touch-control layout, ported from
//! `runtime/src/hle_hid.cpp`, `runtime/src/input_script.cpp`, and `runtime/src/touch_layout.cpp`.
//!
//! `runtime/src/input_wrapper.cpp` provides the thin C++ host callbacks (`frame`, `data_root`,
//! `log`, `describe`, `hle_current_name`, `live_files`, `read_pad`, `read_player_pad`, `rumble`,
//! `monotonic_ns`, `game_id`, `touch_y_bias`), registers the `NX_HLE` entries, and forwards the
//! `nx::` / `nx::plat::` C++ entry points.

#[cfg(test)]
use crate::sync::LockExt;
#[allow(unused_imports)]
use std::collections::{HashSet, VecDeque};
#[allow(unused_imports)]
use std::ffi::{c_char, CStr};
#[allow(unused_imports)]
use std::fs::File;
#[allow(unused_imports)]
use std::io::Write;
#[allow(unused_imports)]
use std::path::PathBuf;
#[allow(unused_imports)]
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU64, Ordering};
#[allow(unused_imports)]
use std::sync::{Mutex, OnceLock};
#[allow(unused_imports)]
use std::time::Instant;

#[allow(unused_imports)]
use crate::config::{config_get, config_get_bool, config_get_int, config_set};
use crate::ffi::host_log;

// ---- NpadButton bits & constants (platform.h / hle_hid.cpp) ----

pub const K_A: u64 = 1 << 0;
pub const K_B: u64 = 1 << 1;
pub const K_X: u64 = 1 << 2;
pub const K_Y: u64 = 1 << 3;
pub const K_STICK_L: u64 = 1 << 4;
pub const K_STICK_R: u64 = 1 << 5;
pub const K_L: u64 = 1 << 6;
pub const K_R: u64 = 1 << 7;
pub const K_ZL: u64 = 1 << 8;
pub const K_ZR: u64 = 1 << 9;
pub const K_PLUS: u64 = 1 << 10;
pub const K_MINUS: u64 = 1 << 11;
pub const K_LEFT: u64 = 1 << 12;
pub const K_UP: u64 = 1 << 13;
pub const K_RIGHT: u64 = 1 << 14;
pub const K_DOWN: u64 = 1 << 15;
pub const K_STICK_L_LEFT: u64 = 1 << 16;
pub const K_STICK_L_UP: u64 = 1 << 17;
pub const K_STICK_L_RIGHT: u64 = 1 << 18;
pub const K_STICK_L_DOWN: u64 = 1 << 19;
pub const K_STICK_R_LEFT: u64 = 1 << 20;
pub const K_STICK_R_UP: u64 = 1 << 21;
pub const K_STICK_R_RIGHT: u64 = 1 << 22;
pub const K_STICK_R_DOWN: u64 = 1 << 23;
pub const K_SETTINGS_BUTTON: u64 = 1 << 63;

pub const K_STICK_MAX: i32 = 0x7FFF;
pub const K_MAX_PLAYERS: usize = 4;
pub const K_STYLE_FULL_KEY: u32 = 1 << 0;
pub(crate) const K_TYPING_PROBE_MS: i64 = 250;

// ---- C-ABI structs ----

/// Host pad state (`nx::plat::PadState`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AcnhPadState {
    pub buttons: u64,
    pub lx: i32,
    pub ly: i32,
    pub rx: i32,
    pub ry: i32,
}

/// Drawn touch button (`nx::plat::TouchButton`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AcnhTouchButton {
    pub x: f32,
    pub y: f32,
    pub r: f32,
    pub button: u64,
}

/// Drawn overlay circle (`nx::plat::OverlayShape`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AcnhOverlayShape {
    pub x: f32,
    pub y: f32,
    pub r: f32,
    pub alpha: f32,
    pub label: u32,
}

/// Host callbacks provided by `runtime/src/input_wrapper.cpp`.
///
/// When unset (e.g. in standalone Rust unit tests), `frame` defaults to `0`, `monotonic_ns`
/// uses a process-local `Instant`, `game_id` defaults to `"acnh"`, and `read_pad` leaves the
/// pad zeroed.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AcnhInputHost {
    pub frame: Option<extern "C" fn() -> u64>,
    pub data_root: Option<extern "C" fn(out: *mut c_char, cap: usize) -> usize>,
    pub log: Option<extern "C" fn(msg: *const c_char)>,
    pub describe: Option<extern "C" fn(addr: u64, out: *mut c_char, cap: usize) -> usize>,
    pub hle_current_name: Option<extern "C" fn(out: *mut c_char, cap: usize) -> usize>,
    pub live_files: Option<extern "C" fn() -> bool>,
    pub read_pad: Option<extern "C" fn(out: *mut AcnhPadState)>,
    pub read_player_pad: Option<extern "C" fn(index: i32, out: *mut AcnhPadState) -> bool>,
    pub rumble: Option<extern "C" fn(low_freq: f32, high_freq: f32, duration_ms: u32)>,
    pub monotonic_ns: Option<extern "C" fn() -> u64>,
    pub game_id: Option<extern "C" fn(out: *mut c_char, cap: usize) -> usize>,
    pub touch_y_bias: Option<extern "C" fn() -> u32>,
    pub uw_factor: Option<extern "C" fn() -> f32>,
}

// SAFETY: `AcnhInputHost` only holds plain function pointers.
unsafe impl Send for AcnhInputHost {}
// SAFETY: `AcnhInputHost` only holds plain function pointers.
unsafe impl Sync for AcnhInputHost {}

pub(crate) static HOST: OnceLock<Mutex<AcnhInputHost>> = OnceLock::new();
pub(crate) static MONO_START: OnceLock<Instant> = OnceLock::new();

pub(crate) fn host_copy() -> AcnhInputHost {
    HOST.get()
        .and_then(|m| m.lock().ok().map(|g| *g))
        .unwrap_or_default()
}

pub(crate) fn host_frame() -> u64 {
    host_copy().frame.map(|f| f()).unwrap_or(0)
}

pub(crate) fn call_string_cb(
    cb: Option<extern "C" fn(*mut c_char, usize) -> usize>,
) -> Option<String> {
    let f = cb?;
    let mut buf = vec![0u8; 512];
    let n = f(buf.as_mut_ptr().cast::<c_char>(), buf.len());
    if n >= buf.len() {
        buf.resize(n + 1, 0);
        let _ = f(buf.as_mut_ptr().cast::<c_char>(), buf.len());
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}

pub(crate) fn host_data_root() -> String {
    call_string_cb(host_copy().data_root).unwrap_or_default()
}

pub(crate) fn host_describe(addr: u64) -> String {
    let h = host_copy();
    if let Some(f) = h.describe {
        let mut buf = vec![0u8; 256];
        let n = f(addr, buf.as_mut_ptr().cast::<c_char>(), buf.len());
        if n >= buf.len() {
            buf.resize(n + 1, 0);
            let _ = f(addr, buf.as_mut_ptr().cast::<c_char>(), buf.len());
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end]).into_owned()
    } else {
        format!("{addr:#x}")
    }
}

pub(crate) fn host_hle_current_name() -> String {
    call_string_cb(host_copy().hle_current_name).unwrap_or_default()
}

pub(crate) fn host_live_files() -> bool {
    host_copy().live_files.map(|f| f()).unwrap_or(false)
}

pub(crate) fn host_read_pad(p: &mut AcnhPadState) {
    if let Some(f) = host_copy().read_pad {
        f(p as *mut AcnhPadState);
    }
}

pub(crate) fn host_read_player_pad(index: i32, p: &mut AcnhPadState) -> bool {
    host_copy()
        .read_player_pad
        .map(|f| f(index, p as *mut AcnhPadState))
        .unwrap_or(false)
}

pub(crate) fn host_rumble(low: f32, high: f32, duration_ms: u32) {
    if let Some(f) = host_copy().rumble {
        f(low, high, duration_ms);
    }
}

pub(crate) fn host_monotonic_ns() -> u64 {
    if let Some(f) = host_copy().monotonic_ns {
        f()
    } else {
        let start = MONO_START.get_or_init(Instant::now);
        start.elapsed().as_nanos() as u64
    }
}

pub(crate) fn host_game_id() -> String {
    call_string_cb(host_copy().game_id).unwrap_or_else(|| String::from("acnh"))
}

pub(crate) fn host_touch_y_bias() -> u32 {
    host_copy().touch_y_bias.map(|f| f()).unwrap_or(0)
}

pub(crate) fn host_uw_factor() -> f32 {
    host_copy().uw_factor.map(|f| f()).unwrap_or(1.0)
}

pub(crate) fn now_ms() -> i64 {
    let start = MONO_START.get_or_init(Instant::now);
    start.elapsed().as_millis() as i64
}

pub(crate) fn key_types(usage: i32) -> bool {
    (4..=39).contains(&usage) || (44..=56).contains(&usage)
}

pub(crate) fn env_int(name: &str, fallback: i32) -> i32 {
    std::env::var(name)
        .ok()
        .filter(|s| !s.is_empty())
        .and_then(|s| parse_c_int(&s))
        .unwrap_or(fallback)
}

pub(crate) fn parse_c_int(s: &str) -> Option<i32> {
    let s = s.trim_start();
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let digits_end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits_end == 0 {
        return None;
    }
    let val: i64 = rest[..digits_end].parse().ok()?;
    Some((if neg { -val } else { val }) as i32)
}

pub(crate) fn parse_c_u64(s: &str) -> u64 {
    let s = s.trim_start();
    let digits_end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    if digits_end == 0 {
        return 0;
    }
    s[..digits_end].parse().unwrap_or(0)
}

pub(crate) fn parse_two_i32_x(s: &str) -> Option<(i32, i32)> {
    let (a, b) = s.split_once('x')?;
    Some((parse_c_int(a)?, parse_c_int(b)?))
}

pub(crate) unsafe fn write_u32(ptr: *mut u8, off: usize, val: u32) {
    ptr.add(off).cast::<u32>().write_unaligned(val);
}

pub(crate) unsafe fn write_i32(ptr: *mut u8, off: usize, val: i32) {
    ptr.add(off).cast::<i32>().write_unaligned(val);
}

pub(crate) unsafe fn write_u64(ptr: *mut u8, off: usize, val: u64) {
    ptr.add(off).cast::<u64>().write_unaligned(val);
}

pub(crate) unsafe fn write_i64(ptr: *mut u8, off: usize, val: i64) {
    ptr.add(off).cast::<i64>().write_unaligned(val);
}

pub(crate) unsafe fn write_i8(ptr: *mut u8, off: usize, val: i8) {
    ptr.add(off).cast::<i8>().write_unaligned(val);
}

mod finger;
mod pad;
#[allow(unused_imports)]
pub use pad::*;
mod script_touch;
#[allow(unused_imports)]
pub use script_touch::*;
mod api;
#[allow(unused_imports)]
pub use api::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    static TEST_LOCK: StdMutex<()> = StdMutex::new(());
    static TEST_FRAME: AtomicU64 = AtomicU64::new(0);

    extern "C" fn test_frame() -> u64 {
        TEST_FRAME.load(Ordering::Relaxed)
    }

    extern "C" fn test_game_id(out: *mut c_char, cap: usize) -> usize {
        let s = b"acnh";
        if !out.is_null() && cap > 0 {
            let n = s.len().min(cap - 1);
            // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
            unsafe {
                std::ptr::copy_nonoverlapping(s.as_ptr(), out.cast::<u8>(), n);
                *out.add(n) = 0;
            }
        }
        s.len()
    }

    fn install_test_host() {
        let host = AcnhInputHost {
            frame: Some(test_frame),
            game_id: Some(test_game_id),
            ..Default::default()
        };
        // SAFETY: test-only: the host table lives on this test's stack and outlives every call that reads it.
        unsafe { acnh_input_set_host(&host as *const AcnhInputHost) };
    }

    #[test]
    fn parse_script_buttons_sticks_and_touch() {
        let parsed = parse_script("10:A,20:LUp,30:T640x360,40:M100x200\n", 100);
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].frame, 110);
        assert_eq!(parsed[0].buttons, K_A);
        assert_eq!(parsed[1].frame, 120);
        assert_eq!(parsed[1].ly, K_STICK_MAX);
        assert_eq!(parsed[2].frame, 130);
        assert!(parsed[2].touch);
        assert_eq!((parsed[2].tx, parsed[2].ty), (640, 360));
        assert_eq!(parsed[3].frame, 140);
        assert!(parsed[3].move_mouse);
        assert_eq!((parsed[3].tx, parsed[3].ty), (100, 200));
    }

    #[test]
    fn parse_input_script_semicolon_format() {
        let parsed = parse_input_script("1.5:A:0.25;2.0:LEFT:0.5;bad;3.0:UNKNOWN:1.0;");
        assert_eq!(parsed.len(), 2);
        assert!((parsed[0].at - 1.5).abs() < 1e-6);
        assert!((parsed[0].hold - 0.25).abs() < 1e-6);
        assert_eq!(parsed[0].bits, K_A);
        assert_eq!(parsed[1].bits, K_LEFT);
        assert_eq!(parsed[1].lx, -K_STICK_MAX);
    }

    #[test]
    fn stick_buttons_thresholds() {
        let mut p = AcnhPadState {
            buttons: 0,
            lx: -K_STICK_MAX,
            ly: K_STICK_MAX,
            rx: K_STICK_MAX,
            ry: -K_STICK_MAX,
        };
        stick_buttons(&mut p);
        assert_ne!(p.buttons & K_STICK_L_LEFT, 0);
        assert_ne!(p.buttons & K_STICK_L_UP, 0);
        assert_ne!(p.buttons & K_STICK_R_RIGHT, 0);
        assert_ne!(p.buttons & K_STICK_R_DOWN, 0);
    }

    #[test]
    fn npad_state_and_histories() {
        let _g = TEST_LOCK.lock_or_recover();
        install_test_host();
        TEST_FRAME.store(10, Ordering::Relaxed);

        let mut buf = [0u8; 0x28 * 4];
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        let count = unsafe { acnh_input_get_npad_states_full_key(buf.as_mut_ptr(), 4, 0, 0) };
        assert!(count >= 1);
        let is_connected = u32::from_le_bytes(buf[32..36].try_into().unwrap());
        assert_eq!(is_connected, 1);

        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        let other = unsafe { acnh_input_get_npad_states_other(buf.as_mut_ptr(), 2, 0) };
        assert_eq!(other, 1);
        assert_eq!(
            acnh_input_get_npad_style_set(0),
            u64::from(K_STYLE_FULL_KEY)
        );
        assert_eq!(acnh_input_get_npad_style_set(1), 0);
    }

    #[test]
    fn touch_tap_and_mouse_hover_lifecycle() {
        let _g = TEST_LOCK.lock_or_recover();
        install_test_host();
        acnh_input_set_picture_box(0.0, 0.0, 1.0, 1.0);

        TEST_FRAME.store(100, Ordering::Relaxed);
        acnh_input_set_mouse_touch(true, 0.5, 0.5);
        let mut ts = [0u8; 0x10 + 0x28];
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        unsafe { acnh_input_get_touch_screen_state1(ts.as_mut_ptr(), 0) };
        assert_eq!(i32::from_le_bytes(ts[8..12].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(ts[0x18..0x1C].try_into().unwrap()), 1); // Start

        TEST_FRAME.store(101, Ordering::Relaxed);
        acnh_input_set_mouse_touch(false, 0.6, 0.6);
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        unsafe { acnh_input_get_touch_screen_state1(ts.as_mut_ptr(), 0) };
        assert_eq!(i32::from_le_bytes(ts[8..12].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(ts[0x18..0x1C].try_into().unwrap()), 2); // End

        let (mut tx, mut ty, mut tf) = (0, 0, 0);
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        assert!(unsafe { acnh_input_touch_take_tap(&mut tx, &mut ty, &mut tf) });
        assert_eq!((tx, ty, tf), (640, 360, 101));
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        assert!(!unsafe { acnh_input_touch_take_tap(&mut tx, &mut ty, &mut tf) });

        let (mut hx, mut hy) = (0, 0);
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        assert!(unsafe { acnh_input_mouse_take_hover(&mut hx, &mut hy) });
        assert_eq!((hx, hy), (768, 432));
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        assert!(!unsafe { acnh_input_mouse_take_hover(&mut hx, &mut hy) });
    }

    #[test]
    fn touch_layout_and_hit_testing() {
        let _g = TEST_LOCK.lock_or_recover();
        install_test_host();

        let mut count = 0usize;
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        let ptr = unsafe { acnh_input_touch_buttons(&mut count, 16.0 / 9.0) };
        assert!(count == K_ACNH_COUNT || count == K_ACNH_RIGHT_STICK);
        assert!(!ptr.is_null());

        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        let first = unsafe { *ptr };
        assert_eq!(acnh_input_touch_hit(first.x, first.y, 16.0 / 9.0), K_A);
        assert_eq!(acnh_input_touch_hit(0.5, 0.5, 16.0 / 9.0), 0);

        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        let group = unsafe { CStr::from_ptr(acnh_input_touch_group(0)) }
            .to_str()
            .unwrap();
        assert_eq!(group, "FACE");
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        let label = unsafe { CStr::from_ptr(acnh_input_touch_label(0)) }
            .to_str()
            .unwrap();
        assert_eq!(label, "A");
    }

    // ---- The right stick and the game's touch screen (upstream's tests/touch_layout_test.cpp, ported) ----

    fn set(key: &str, value: &str) {
        crate::config::config_set(key, value);
    }
    fn unset(key: &str) {
        crate::config::config_remove(key);
    }
    fn buttons(aspect: f32) -> Vec<AcnhTouchButton> {
        let mut n = 0usize;
        // SAFETY: test-only: `n` is a live local; the table holds `n` buttons.
        unsafe {
            let p = acnh_input_touch_buttons(&mut n, aspect);
            std::slice::from_raw_parts(p, n).to_vec()
        }
    }
    fn right_stick(b: &[AcnhTouchButton]) -> Option<AcnhTouchButton> {
        b.iter().copied().find(|b| b.button == K_TOUCH_RIGHT_STICK)
    }
    /// What the buttons alone answer at (x, y): touch_hit as it was before the right stick.
    fn button_hit(x: f32, y: f32, aspect: f32) -> u64 {
        let b = buttons(aspect);
        let mut best = 0;
        let mut best_d = 1e9f32;
        for b in b.iter().take(15) {
            let d = ((x - b.x) * aspect).hypot(y - b.y) / b.r;
            if d < 1.35 && d < best_d {
                best = b.button;
                best_d = d;
            }
        }
        best
    }
    /// Every point that hit a button, or (the left half) the stick, still does; the right stick takes only the rest.
    fn check_hits(aspect: f32, left_half: bool) {
        let (mut stolen, mut half) = (0, 0);
        let mut y = 0.005f32;
        while y < 1.0 {
            let mut x = 0.0025f32;
            while x < 1.0 {
                let was = button_hit(x, y, aspect);
                let is = acnh_input_touch_hit(x, y, aspect);
                if if was != 0 {
                    is != was
                } else {
                    is != 0 && is != K_TOUCH_RIGHT_STICK
                } {
                    stolen += 1;
                }
                if was == 0 && is != 0 && x < 0.5 {
                    half += 1;
                }
                x += 0.02;
            }
            y += 0.02;
        }
        assert_eq!(stolen, 0, "aspect {aspect}");
        if left_half {
            assert_eq!(half, 0, "aspect {aspect}");
        }
    }
    fn count(aspect: f32) -> usize {
        buttons(aspect).len()
    }
    fn mv(group: &str, dx: f32, dy: f32, aspect: f32) {
        let g = std::ffi::CString::new(group).unwrap();
        // SAFETY: test-only: a live C string.
        unsafe { acnh_input_touch_layout_move(g.as_ptr(), dx, dy, aspect) };
    }
    fn get(key: &str, fallback: &str) -> String {
        crate::config::config_get(key, fallback)
    }

    #[test]
    fn right_stick_and_touch_screen() {
        let _g = TEST_LOCK.lock_or_recover();
        let _c = crate::test_lock::lock();
        install_test_host();
        let _ = get("", ""); // the settings loaded (empty) before any is set
        for key in [
            "input.touch_size",
            "input.touch_rstick",
            "input.touch_layout",
            "input.touch_rstick_kept",
            "input.touch_rstick_half",
            "input.touch_screen",
            "input.touch_stick_small",
            "input.touch_stick_hide",
        ] {
            unset(key);
        }
        let a = 16.0f32 / 9.0;
        let aspects = [
            1.1f32,
            4.0 / 3.0,
            16.0 / 10.0,
            a,
            2.0,
            20.0 / 9.0,
            21.0 / 9.0,
        ];

        // Not set: the right stick is there exactly where it fits, and then it takes nothing from a button or the stick.
        for size in ["50", "100", "150"] {
            for &aspect in &aspects {
                set("input.touch_size", size);
                let b = buttons(aspect);
                let fits = acnh_input_touch_right_stick_fits(aspect);
                assert_eq!(b.len(), if fits { 16 } else { 15 });
                let rs = right_stick(&b);
                assert_eq!(rs.is_some(), fits);
                check_hits(aspect, true);
                let Some(rs) = rs else { continue };
                assert_eq!(
                    acnh_input_touch_hit(rs.x, rs.y, aspect),
                    K_TOUCH_RIGHT_STICK
                );
                assert!((1.0 - rs.x) * aspect >= rs.r && rs.y - rs.r >= 0.0 && rs.y + rs.r <= 1.0);
                for o in b.iter().filter(|o| o.button != K_TOUCH_RIGHT_STICK) {
                    assert!(((o.x - rs.x) * aspect).hypot(o.y - rs.y) >= o.r + rs.r);
                    assert_eq!(acnh_input_touch_hit(o.x, o.y, aspect), o.button);
                }
            }
        }
        unset("input.touch_size");
        for &aspect in &aspects {
            assert_eq!(
                acnh_input_touch_right_stick_fits(aspect),
                aspect > 1.3,
                "aspect {aspect}"
            );
        }
        set("input.touch_size", "150");
        assert!(!acnh_input_touch_right_stick_fits(a));
        unset("input.touch_size");

        // The setting decides over that; off, the layout ends before the right stick and nothing answers there.
        let at = right_stick(&buttons(a)).unwrap();
        set("input.touch_rstick", "0");
        assert_eq!(count(a), 15);
        assert_eq!(acnh_input_touch_hit(at.x, at.y, a), 0);
        unset("input.touch_rstick");

        // A layout saved before the right stick, its face buttons where the right stick goes: no right stick, unless
        // it is turned on: then a button it overlaps comes first.
        set("input.touch_layout", "FACE:-0.3000,0.0000;L:0.1000,0.2000");
        let b = buttons(a);
        assert_eq!(b.len(), 15);
        assert!(((b[0].x - 0.915) * a + 0.3).abs() < 1e-3 && (b[0].y - 0.700).abs() < 1e-4);
        assert!((b[6].y - 0.290).abs() < 1e-4);
        check_hits(a, true);
        set("input.touch_rstick", "1");
        assert_eq!(count(a), 16);
        check_hits(a, false);
        unset("input.touch_rstick");
        unset("input.touch_layout");

        // Every group in the layout editor, the right stick its own.
        for k in 0..count(a) {
            assert!(!acnh_input_touch_group(k).is_null());
        }
        mv("RSTICK", -0.1, -0.1, a);
        let b = buttons(a);
        let moved = right_stick(&b).unwrap();
        assert!(((moved.x - at.x) * a + 0.1).abs() < 1e-3 && (moved.y - at.y + 0.1).abs() < 1e-3);
        assert!((b[0].x - 0.915).abs() < 1e-4); // A stays
        mv("FACE", -0.3, 0.0, a); // dragged over it, the face buttons do not make it vanish
        assert_eq!(count(a), 16);
        mv("RSTICK", 5.0, 0.9, a); // not off the screen
        let moved = right_stick(&buttons(a)).unwrap();
        assert!((1.0 - moved.x) * a - moved.r >= -1e-4 && moved.y + moved.r <= 1.0 + 1e-4);
        acnh_input_touch_layout_reset();

        // Its edits never write the player's setting; reset takes away what they kept.
        assert_eq!(get("input.touch_rstick", "unset"), "unset");
        assert!(
            !acnh_input_touch_right_stick_default(1.1) && acnh_input_touch_right_stick_default(a)
        );
        for group in ["L", "FACE", "RSTICK"] {
            mv(group, -0.3, 0.0, a);
            assert_eq!(count(a), 16, "{group}: in view while it is arranged");
            acnh_input_touch_layout_reset();
            set("input.touch_size", "150");
            assert_eq!(count(a), 15);
            check_hits(a, true);
            unset("input.touch_size");
            assert_eq!(count(a), 16);
        }
        mv("FACE", -0.3, 0.0, a); // over it and back
        assert!(acnh_input_touch_right_stick_default(a) && !acnh_input_touch_right_stick_fits(a));
        mv("FACE", 0.3, 0.0, a);
        assert!(get("input.touch_rstick_kept", "").is_empty());
        acnh_input_touch_layout_reset();
        mv("FACE", -0.3, 0.0, a);
        assert!(get("input.touch_rstick_kept", "") == "1" && count(a) == 16);
        set("input.touch_size", "150");
        assert!(count(a) == 15 && !acnh_input_touch_right_stick_default(a));
        unset("input.touch_size");
        acnh_input_touch_layout_reset();
        mv("RSTICK", -0.4, -0.1, a); // onto the left half: there, at any size
        assert!(acnh_input_touch_right_stick_default(a) && !acnh_input_touch_right_stick_fits(a));
        assert_eq!(count(a), 16);
        set("input.touch_size", "150");
        assert_eq!(count(a), 16);
        unset("input.touch_size");
        mv("RSTICK", 0.4, 0.1, a); // and back: not any more
        assert!(acnh_input_touch_right_stick_fits(a) && count(a) == 16);
        set("input.touch_size", "150");
        assert_eq!(count(a), 15);
        unset("input.touch_size");
        acnh_input_touch_layout_reset();

        // Saved layouts without the note: with an RSTICK offset, its place at 100 % tells a move onto that half.
        for (layout, at_100, at_150) in [
            ("", 16, 15),
            ("L:0.1000,0.2000;DPAD:0.0500,-0.0500", 16, 15),
            ("RSTICK:-0.0100,0.0000", 16, 15),
            ("RSTICK:-0.4000,-0.1000", 16, 16),
        ] {
            set("input.touch_layout", layout);
            assert!(get("input.touch_rstick_half", "").is_empty());
            assert_eq!(count(a), at_100, "{layout}");
            set("input.touch_size", "150");
            assert_eq!(count(a), at_150, "{layout}");
            unset("input.touch_size");
        }
        acnh_input_touch_layout_reset();
        for chosen in ["0", "1"] {
            set("input.touch_rstick", chosen);
            mv("FACE", -0.3, 0.0, a);
            acnh_input_touch_layout_reset();
            assert_eq!(get("input.touch_rstick", ""), chosen);
            set("input.touch_size", "150");
            assert_eq!(count(a), if chosen == "1" { 16 } else { 15 });
            unset("input.touch_size");
        }
        unset("input.touch_rstick");
        assert_eq!(count(a), 16);

        // A touch on no control: the stick's half is all of it; beyond it the game's screen, but nothing just beside a
        // button, the middle of the diamond included. Touch the game's screen off: nothing there.
        for on in ["1", "0"] {
            for &aspect in &aspects {
                set("input.touch_screen", on);
                assert_eq!(acnh_input_touch_screen_enabled(), on == "1");
                assert_eq!(acnh_input_touch_stick_zone(aspect), 0.5);
                let mut y = 0.01f32;
                while y < 1.0 {
                    let mut x = 0.005f32;
                    while x < 0.5 {
                        assert_eq!(acnh_input_touch_zone(x, y, aspect), 1);
                        x += 0.04;
                    }
                    let mut x = 0.505f32;
                    while x < 1.0 {
                        let z = acnh_input_touch_zone(x, y, aspect);
                        assert_eq!(
                            z,
                            if acnh_input_touch_screen_at(x, y, aspect) {
                                2
                            } else {
                                0
                            }
                        );
                        if on == "0" || acnh_input_touch_hit(x, y, aspect) != 0 {
                            assert_eq!(z, 0);
                        }
                        x += 0.04;
                    }
                    y += 0.04;
                }
                let b = buttons(aspect);
                assert!(!acnh_input_touch_screen_at(
                    (b[0].x + b[3].x) / 2.0,
                    b[0].y,
                    aspect
                ));
                assert!(!acnh_input_touch_screen_at(
                    (b[13].x + b[14].x) / 2.0,
                    b[13].y,
                    aspect
                ));
            }
        }
        set("input.touch_screen", "1");
        assert_eq!(acnh_input_touch_zone(0.6, 0.4, a), 2);
        assert!(acnh_input_touch_screen_at(0.4, 0.5, a));
        // Smaller stick area: its ring still in it, at least a third of the screen; only with the touch screen on.
        set("input.touch_stick_small", "1");
        for &aspect in &aspects {
            let zone = acnh_input_touch_stick_zone(aspect);
            let (mut sx, mut sy, mut sr) = (0.0f32, 0.0f32, 0.0f32);
            // SAFETY: test-only: live locals.
            unsafe { acnh_input_touch_stick_rest(aspect, false, &mut sx, &mut sy, &mut sr) };
            assert!(zone > 0.333 && zone <= 0.5);
            assert!(sx + sr / aspect <= zone);
            assert_eq!(acnh_input_touch_zone(zone - 0.01, 0.5, aspect), 1);
        }
        assert!(acnh_input_touch_stick_zone(a) < 0.48 && acnh_input_touch_zone(0.48, 0.5, a) == 2);
        set("input.touch_screen", "0");
        assert_eq!(acnh_input_touch_stick_zone(a), 0.5);
        unset("input.touch_screen");
        unset("input.touch_stick_small");
        assert!(acnh_input_touch_screen_enabled());

        // Hide the stick at rest: off unless set.
        assert!(!acnh_input_touch_stick_hidden());
        set("input.touch_stick_hide", "1");
        assert!(acnh_input_touch_stick_hidden());
        unset("input.touch_stick_hide");
    }

    #[test]
    fn fingers_reach_the_touch_screen_in_order() {
        let _g = TEST_LOCK.lock_or_recover();
        install_test_host();
        acnh_input_set_picture_box(0.0, 0.0, 1.0, 1.0);
        acnh_input_fingers_clear();
        let mut frame = 1000u64;
        let mut sample = || {
            frame += 1;
            TEST_FRAME.store(frame, Ordering::Relaxed);
            let (mut x, mut y) = (0i32, 0i32);
            // SAFETY: test-only: live locals.
            let held = unsafe { acnh_input_touch_held(&mut x, &mut y) };
            (held, x, y)
        };
        assert!(!sample().0);
        assert!(
            !acnh_input_finger_down(1.5, 0.5),
            "beside the picture: no touch"
        );
        assert!(acnh_input_finger_down(0.5, 0.5));
        acnh_input_finger_up(); // a whole tap between two samples still reaches the game
        assert_eq!(sample(), (true, 640, 360)); // its start
        assert!(!sample().0); // its end: listed, but not held
        let (mut tx, mut ty, mut tf) = (0, 0, 0);
        // SAFETY: test-only: live locals.
        assert!(unsafe { acnh_input_touch_take_tap(&mut tx, &mut ty, &mut tf) });
        assert_eq!((tx, ty), (640, 360));
        assert!(!sample().0);

        // A drag ends with no tap; the finger's moves follow it along the picture's edge.
        assert!(acnh_input_finger_down(0.25, 0.25));
        assert_eq!(sample(), (true, 320, 180));
        acnh_input_finger_move(2.0, 0.25, true);
        assert_eq!(sample(), (true, 1279, 180));
        acnh_input_finger_up();
        assert!(!sample().0);
        // SAFETY: test-only: live locals.
        assert!(!unsafe { acnh_input_touch_take_tap(&mut tx, &mut ty, &mut tf) });

        // Cancelled: the game drops it.
        assert!(acnh_input_finger_down(0.5, 0.5));
        assert!(sample().0);
        acnh_input_finger_cancel();
        assert!(!sample().0);
        acnh_input_finger_tap(0.75, 0.5);
        assert_eq!(sample(), (true, 960, 360));
        assert!(!sample().0);
        acnh_input_fingers_clear();
    }

    #[test]
    fn a_finger_touch_lands_in_the_1280x720_frame() {
        let _g = TEST_LOCK.lock_or_recover();
        extern "C" fn uw_150() -> f32 {
            1.5
        }
        let host = AcnhInputHost {
            frame: Some(test_frame),
            game_id: Some(test_game_id),
            uw_factor: Some(uw_150),
            ..Default::default()
        };
        // SAFETY: test-only: the host table lives on this test's stack and outlives every call that reads it.
        unsafe { acnh_input_set_host(&host as *const AcnhInputHost) };
        acnh_input_set_picture_box(0.0, 0.0, 1.0, 1.0);
        acnh_input_fingers_clear();
        let mut frame = 400u64;
        let mut sample = || {
            frame += 1;
            TEST_FRAME.store(frame, Ordering::Relaxed);
            let (mut x, mut y) = (0i32, 0i32);
            // SAFETY: test-only: live locals.
            let held = unsafe { acnh_input_touch_held(&mut x, &mut y) };
            (held, x, y)
        };

        // Three quarters across an ultrawide picture is 1120 of the 16:9 UI's 1280, not 960 of the whole picture.
        assert!(acnh_input_finger_down(0.75, 0.5));
        assert_eq!(sample(), (true, 1120, 360));
        acnh_input_finger_up();
        assert!(!sample().0);

        // A bar beside the 16:9 UI keeps its negative place in the 1280x720 frame, as a mouse touch does.
        assert!(acnh_input_finger_down(0.0, 0.5));
        assert_eq!(sample(), (true, -320, 360));
        acnh_input_finger_up();
        assert!(!sample().0);

        // Beside the picture there is no touch at all, so it does not block the game's screen for the next finger.
        acnh_input_set_picture_box(0.1, 0.1, 0.8, 0.8);
        assert!(!acnh_input_finger_down(0.05, 0.5));
        assert!(!sample().0);
        assert!(acnh_input_finger_down(0.5, 0.5));
        assert_eq!(sample(), (true, 640, 360));
        acnh_input_finger_up();
        assert!(!sample().0);
        acnh_input_fingers_clear();
        install_test_host();
    }

    #[test]
    fn keyboard_typing_state_transitions() {
        let _g = TEST_LOCK.lock_or_recover();
        install_test_host();

        TEST_FRAME.store(50, Ordering::Relaxed);
        acnh_input_keyboard_text_entry(true);
        assert!(acnh_input_keyboard_state_known());
        assert!(acnh_input_keyboard_typing());

        TEST_FRAME.store(54, Ordering::Relaxed);
        assert!(!acnh_input_keyboard_typing());
    }

    #[test]
    fn to_touch_and_ultrawide_mouse() {
        assert_eq!(to_touch(0.25, 1280.0, 1.0), 320);
        assert_eq!(to_touch(0.5, 1280.0, 1.5), 640);
        assert_eq!(to_touch(0.75, 1280.0, 1.5), 1120);
        assert_eq!(to_touch(0.0, 1280.0, 1.5), -320);

        let _g = TEST_LOCK.lock_or_recover();
        extern "C" fn uw_150() -> f32 {
            1.5
        }
        let host = AcnhInputHost {
            frame: Some(test_frame),
            game_id: Some(test_game_id),
            uw_factor: Some(uw_150),
            ..Default::default()
        };
        // SAFETY: test-only: the host table lives on this test's stack and outlives every call that reads it.
        unsafe { acnh_input_set_host(&host as *const AcnhInputHost) };
        acnh_input_set_picture_box(0.0, 0.0, 1.0, 1.0);
        TEST_FRAME.store(200, Ordering::Relaxed);
        acnh_input_set_mouse_touch(true, 0.75, 0.5);
        let (mut x, mut y) = (0i32, 0i32);
        // SAFETY: test-only: live locals.
        assert!(unsafe { acnh_input_touch_held(&mut x, &mut y) });
        assert_eq!((x, y), (1120, 360));

        // Left side outside the 16:9 UI on an ultrawide picture maps to negative touch x.
        TEST_FRAME.store(201, Ordering::Relaxed);
        acnh_input_set_mouse_touch(true, 0.0, 0.5);
        // SAFETY: test-only: live locals.
        assert!(unsafe { acnh_input_touch_held(&mut x, &mut y) });
        assert_eq!((x, y), (-320, 360));
        acnh_input_set_mouse_touch(false, 0.0, 0.5);
        TEST_FRAME.store(202, Ordering::Relaxed);
        // SAFETY: test-only: live locals.
        assert!(!unsafe { acnh_input_touch_held(&mut x, &mut y) });
        let (mut tx, mut ty, mut tf) = (0, 0, 0);
        // SAFETY: test-only: live locals.
        let _ = unsafe { acnh_input_touch_take_tap(&mut tx, &mut ty, &mut tf) };
    }

    #[test]
    fn ultrawide_bar_tap_stays_negative() {
        let _g = TEST_LOCK.lock_or_recover();
        extern "C" fn uw_150() -> f32 {
            1.5
        }
        let host = AcnhInputHost {
            frame: Some(test_frame),
            game_id: Some(test_game_id),
            uw_factor: Some(uw_150),
            ..Default::default()
        };
        // SAFETY: test-only: the host table lives on this test's stack and outlives every call that reads it.
        unsafe { acnh_input_set_host(&host as *const AcnhInputHost) };
        acnh_input_set_picture_box(0.0, 0.0, 1.0, 1.0);
        acnh_input_fingers_clear();

        // A click on the black bar left of the 16:9 UI: x = -320, as touch_held reports it.
        TEST_FRAME.store(300, Ordering::Relaxed);
        acnh_input_set_mouse_touch(true, 0.0, 0.5);
        let (mut x, mut y) = (0i32, 0i32);
        // SAFETY: test-only: live locals.
        assert!(unsafe { acnh_input_touch_held(&mut x, &mut y) });
        assert_eq!((x, y), (-320, 360));

        TEST_FRAME.store(301, Ordering::Relaxed);
        acnh_input_set_mouse_touch(false, 0.0, 0.5);
        // SAFETY: test-only: live locals.
        assert!(!unsafe { acnh_input_touch_held(&mut x, &mut y) });

        // The tap ends with the sample that sees the release; the game reads it as int32, so it stays -320.
        let (mut tx, mut ty, mut tf) = (0u32, 0u32, 0u64);
        // SAFETY: test-only: live locals.
        assert!(unsafe { acnh_input_touch_take_tap(&mut tx, &mut ty, &mut tf) });
        assert_eq!((tx as i32, ty as i32, tf), (-320, 360, 301));
        // SAFETY: test-only: live locals.
        assert!(!unsafe { acnh_input_touch_take_tap(&mut tx, &mut ty, &mut tf) });
    }

    #[test]
    fn moves_touches_up_finds_a_sub_before_the_ret() {
        const NOP: u32 = 0xD503_201F;
        const RET: u32 = 0xD65F_03C0;
        const SUB_W0_W0_15: u32 = 0x5100_0000 | (15 << 10); // sub w0, w0, #15
                                                            // guiTouchManager's caller: moves the touch up, then returns.
        let subtracts: [u32; 3] = [NOP, SUB_W0_W0_15, RET];
        // The bulletin board's handwriting: returns before any sub.
        let handwriting: [u32; 3] = [NOP, RET, SUB_W0_W0_15];
        let a = subtracts.as_ptr() as u64;
        let b = handwriting.as_ptr() as u64;
        assert!(api::touches_up_before_ret(a, a + 12, 15));
        assert!(!api::touches_up_before_ret(b, b + 12, 15));
        // A different amount, or none: not this caller.
        assert!(!api::touches_up_before_ret(a, a + 12, 16));
        assert!(!api::touches_up_before_ret(a, a + 12, 0));
    }
}
