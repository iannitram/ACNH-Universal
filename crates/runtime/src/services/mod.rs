//! Horizon OS High-Level Emulation (HLE) System Services (issues #57, #852).
//!
//! Replaces upstream's `svc_am.cpp`, `svc_set.cpp`, `svc_misc.cpp`, `svc_process.cpp`,
//! `svc_hid.cpp`, `svc_nfp.cpp`, `hle_ro.cpp`, `hle_vi.cpp`, `hle_hid_system_nfc.cpp`,
//! `hle_net.cpp`, `hle_web.cpp`, `hle_pl.cpp`, `hle_album.cpp`, `hle_jpeg.cpp`, `hle_nfp.cpp`,
//! `hle_bcat.cpp`, `hle_movie.cpp`, `hle_friends.cpp`, `hle_ngc.cpp`, and `hle_ldn.cpp`.
//!
//! # Two HLE Interception Strategies (`NX_SERVICE` vs `NX_HLE`)
//!
//! Horizon games invoke OS services through Nintendo's statically linked `nn::*` SDK (`sdk` /
//! `subsdk0`). Depending on how self-contained a subsystem is, ACNH Universal intercepts it at one
//! of two boundaries:
//!
//! 1. **IPC Service Emulation (`NX_SERVICE`, e.g. `am`, `set:sys`, `hid`, `vi:m`, `nfp:user`)**:
//!    Lets the unmodified guest `nn::*` SDK serialize real HIPC/CMIF commands and answers them on
//!    the host side. Ideal when the wire protocol is compact and stateful (such as `appletOE`'s
//!    focus/operation-mode message queue in `am_set.rs` or rumble mixing in `hid`).
//! 2. **SDK Symbol Interception (`NX_HLE`, e.g. `nn::ro`, `nn::album`, `nn::ngc`, `nn::web`,
//!    `nn::image::JpegDecoder`, `movie::Decoder`)**:
//!    Replaces high-level C++ SDK functions directly at dynamic-link time (`loader`). Ideal when
//!    emulating the underlying hardware/NVDEC/DSP protocol would require thousands of lines of
//!    low-level driver state (such as VP8/VP9/Vorbis video playback in `movie.rs` or screenshot
//!    encoding in `fonts_vi.rs`).
//!
//! # Submodule Map
//!
//! - `process`: `svcGetInfo` capability queries, thread core-mask selection, and transfer memory.
//! - `am_set`: Applet Manager (`appletOE`) lifecycle messages, render resolution, and `set:sys`
//!   18-language / region tables.
//! - `fonts_vi` & `vblank_rate`: Shared system fonts (`pl:u`), `vi:*` display vsync event loop
//!   with adaptive display refresh-rate measurement, and `nn::album` screenshot saving.
//! - `net`: Offline-safe stubs and local overrides for `nifm`, `nsd` FQDN expansion, `bcat`,
//!   `friends`, `ngc` profanity checks, `ro` dynamic NRO checks, and `web` applets.
//! - `nfp`: Virtual Amiibo / NFC tag mounting, AES-128-CTR app-area persistence, and NTAG215 binary
//!   parsing.
//! - `ldn`: Local Wireless (`nn::ldn`) island multiplayer discovery and virtual LAN link state.
//! - `movie`: Hardware-accelerated / host-codec `movie::Decoder` bridge for in-game videos.
//!
//! # Lock-Free / Read-Shared Host Dispatch
//!
//! `HOST` uses a poison-tolerant [`RwLock`] so concurrent service calls across the vsync thread,
//! HID vibration thread, and main game thread copy the immutable [`AcnhServicesHost`] function
//! pointer table under a shared read lock and release it *before* invoking any potentially
//! blocking host callback (such as `wait_vblank`).

use crate::ffi::host_log;
#[allow(unused_imports)]
use crate::sync::{LockExt, RwLockExt};
#[allow(unused_imports)]
use std::collections::{BTreeMap, VecDeque};
#[allow(unused_imports)]
use std::ffi::{c_char, c_void, CStr, CString};
#[allow(unused_imports)]
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
#[allow(unused_imports)]
use std::sync::{Condvar, Mutex, OnceLock, RwLock};
#[allow(unused_imports)]
use std::time::{Duration, Instant};

// ---- Constants ------------------------------------------------------------------------------------------------------

pub const SVC_OK: u32 = 0;
pub const SVC_ERR_GENERIC: u32 = 0xF001;
pub const SVC_ERR_INVALID_HANDLE: u32 = 0xE401;

pub const AM_ERR_NO_MESSAGE: u32 = 0x680;
pub const AM_ERR_NO_STORAGE: u32 = 0x2A80;
pub const AM_MSG_FOCUS_STATE_CHANGED: u32 = 15;
pub const AM_MSG_OPERATION_MODE_CHANGED: u32 = 30;
pub const AM_MSG_PERFORMANCE_MODE_CHANGED: u32 = 31;

pub const SET_LANGUAGE_COUNT: i32 = 18;

pub const BCAT_ERR_NOT_FOUND: u32 = 122 | (30 << 9);
pub const BCAT_ERR_NO_INTERNET: u32 = 122 | (2 << 9);

pub const RO_ERR_NOT_LOADED: u32 = (2 << 9) | 22;

pub const NIFM_ERR_NO_NETWORK: u32 = (3400 << 9) | 110;
pub const NET_ERR_GENERIC_FAIL: u32 = (1 << 9) | 110;
pub const NET_EAI_FAIL: u32 = 4;

pub const FRIENDS_ERR_NOT_LINKED: u32 = 121 | (4 << 9);
pub const FRIENDS_RECORD_SIZE: usize = 0x200;

pub const HID_ERR_INVALID_ARGUMENT: u32 = 124 | (10 << 9);

pub const NFP_ERR_DEVICE_NOT_FOUND: u32 = 115 | (64 << 9);
pub const NFP_ERR_WRONG_DEVICE_STATE: u32 = 115 | (73 << 9);
pub const NFP_ERR_WRONG_ARGUMENT: u32 = 115 | (10 << 9);
pub const NFP_ERR_APP_AREA_MISSING: u32 = 115 | (128 << 9);
pub const NFP_VIRTUAL_DEVICE_HANDLE: u64 = 0;
pub const NFP_VIRTUAL_NPAD_ID: u32 = 0;
pub const NFP_APP_AREA_SIZE: u32 = 0xD8;

pub const LDN_ERR_DEVICE_DISABLED: u32 = (22 << 9) | 203;
pub const LDN_ERR_INVALID_STATE: u32 = (22 << 9) | 32;
pub const LDN_INFO_SIZE: usize = 0x480;
pub const LDN_ADVERTISE_MAX: usize = 0x180;

pub const MOVIE_OK: u32 = 0;
pub const MOVIE_ERR_INVALID: u32 = 0x100b;
pub const MOVIE_ERR_NO_OUTPUT_BUFFER: u32 = 0x100e;
pub const MOVIE_ERR_NO_BUFFER: u32 = 0x1011;
pub const MOVIE_FLAG_EOS: u32 = 4;
// movie::DecoderType, as the game passes it to movie::Decoder's constructor (upstream's hle_movie.cpp): 1 is AVC and 4
// AAC, which only the game's own (hardware) decoder plays.
pub const MOVIE_CODEC_VP8: i32 = 2;
pub const MOVIE_CODEC_VP9: i32 = 3;
pub const MOVIE_CODEC_VORBIS: i32 = 5;

// ---- Host Callback Table --------------------------------------------------------------------------------------------

#[repr(C)]
pub struct AcnhFriendInfo {
    pub nsa: u64,
    pub pid: u64,
    pub status: u32,
    pub favorite: u8,
    pub _pad: [u8; 3],
    pub app_id: [c_char; 32],
    pub name: [c_char; 33],
    pub _pad2: [u8; 7],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AcnhServicesHost {
    pub log: Option<extern "C" fn(*const c_char)>,
    pub config_is_handheld: Option<unsafe extern "C" fn() -> bool>,
    pub config_get_bool: Option<unsafe extern "C" fn(*const c_char, bool) -> bool>,
    pub desired_language: Option<unsafe extern "C" fn() -> u64>,
    pub language_code_for_enum: Option<unsafe extern "C" fn(u32) -> u64>,

    pub monotonic_ns: Option<unsafe extern "C" fn() -> u64>,
    pub sleep_ns: Option<unsafe extern "C" fn(i64)>,
    pub wait_vblank: Option<unsafe extern "C" fn() -> u64>,
    pub display_generation: Option<unsafe extern "C" fn() -> u64>,
    pub display_refresh_hz: Option<unsafe extern "C" fn() -> i32>,
    pub create_window: Option<unsafe extern "C" fn() -> *mut c_void>,
    pub release_window: Option<unsafe extern "C" fn(*mut c_void)>,
    pub game_root: Option<unsafe extern "C" fn(*mut c_char, usize) -> usize>,
    pub data_root: Option<unsafe extern "C" fn(*mut c_char, usize) -> usize>,
    pub rumble: Option<unsafe extern "C" fn(f32, f32, u32)>,
    pub wifi_multicast: Option<unsafe extern "C" fn(bool)>,

    pub kernel_alloc: Option<unsafe extern "C" fn(u64) -> u64>,
    pub mem_commit: Option<unsafe extern "C" fn(u64, u64)>,
    pub mem_decommit: Option<unsafe extern "C" fn(u64, u64)>,
    pub vm_set: Option<unsafe extern "C" fn(u64, u64, u32, u32)>,
    pub heap_size: Option<unsafe extern "C" fn() -> u64>,
    pub get_mem_layout: Option<unsafe extern "C" fn(*mut u64, usize)>,
    pub get_game_info: Option<unsafe extern "C" fn(*mut u64, *mut u64)>,

    pub set_thread_core: Option<unsafe extern "C" fn(u32, i32) -> bool>,
    pub get_transfer_memory: Option<unsafe extern "C" fn(u32, *mut u64, *mut u64) -> bool>,

    pub event_create: Option<unsafe extern "C" fn(bool) -> u32>,
    pub event_signal: Option<unsafe extern "C" fn(u32, bool)>,
    pub notify_all: Option<unsafe extern "C" fn()>,
    pub attach_system_event: Option<unsafe extern "C" fn(*mut c_void, u64, u32)>,

    pub user_create_storage: Option<unsafe extern "C" fn(u32, *mut u8, usize) -> u32>,
    pub preselected_user_storage: Option<unsafe extern "C" fn() -> u32>,

    pub nvn_wait_finish: Option<unsafe extern "C" fn()>,
    pub nvn_worker_finish: Option<unsafe extern "C" fn()>,
    pub nvn_cpu_read_after_write_backs: Option<unsafe extern "C" fn(*const u8, u64) -> bool>,
    pub nvn_album_capture: Option<unsafe extern "C" fn(u64, *const c_char)>,
    pub nvn_screenshot_save_rgba: Option<unsafe extern "C" fn(*const u8, u32, u32, *const c_char)>,
    pub nvn_texture_at_memory: Option<unsafe extern "C" fn(u64) -> u64>,
    pub nvn_textures_written: Option<unsafe extern "C" fn(u64, usize)>,

    pub save_island_display_name: Option<unsafe extern "C" fn(*mut c_char, usize) -> usize>,

    pub nfp_has_tag: Option<unsafe extern "C" fn() -> bool>,
    pub nfp_device_state: Option<unsafe extern "C" fn() -> u32>,
    pub nfp_on_initialize: Option<unsafe extern "C" fn()>,
    pub nfp_on_finalize: Option<unsafe extern "C" fn()>,
    pub nfp_on_start_detection: Option<unsafe extern "C" fn()>,
    pub nfp_on_stop_detection: Option<unsafe extern "C" fn()>,
    pub nfp_on_mount: Option<unsafe extern "C" fn()>,
    pub nfp_on_unmount: Option<unsafe extern "C" fn()>,
    pub nfp_tag_has_app_area: Option<unsafe extern "C" fn() -> bool>,
    pub nfp_on_open_app_area: Option<unsafe extern "C" fn(u32) -> bool>,
    pub nfp_read_app_area: Option<unsafe extern "C" fn(*mut c_void, u32) -> bool>,
    pub nfp_write_app_area: Option<unsafe extern "C" fn(*const c_void, u32)>,
    pub nfp_fill_info: Option<unsafe extern "C" fn(u32, *mut c_void)>,
    pub nfp_tag_path: Option<unsafe extern "C" fn(*mut c_char, usize) -> usize>,
    // The two that take the guest CPU call guest code, which can unwind (a C++ guest longjmp).
    pub nfp_bind_system_event: Option<unsafe extern "C-unwind" fn(*mut c_void, u64, i32)>,
    pub nfp_signal_availability: Option<unsafe extern "C" fn()>,
    pub nfp_ensure_ready: Option<unsafe extern "C-unwind" fn(*mut c_void)>,

    pub ldn_wanted: Option<unsafe extern "C" fn() -> bool>,
    pub time_refresh_clocks: Option<unsafe extern "C" fn()>,
    pub ui_open_online: Option<unsafe extern "C" fn()>,

    pub ldn_link_host_start: Option<unsafe extern "C" fn()>,
    pub ldn_link_stop: Option<unsafe extern "C" fn()>,
    pub ldn_link_scan: Option<unsafe extern "C" fn(*mut u8, i32, *const u8) -> i32>,
    pub ldn_link_join: Option<unsafe extern "C" fn(*const u8, *const u8, *mut u8) -> i32>,
    pub ldn_local_address: Option<unsafe extern "C" fn() -> u32>,
    pub ldn_island_name: Option<unsafe extern "C" fn(*const u8, *mut c_char, usize) -> usize>,
    pub vsock_reset: Option<unsafe extern "C" fn()>,

    pub movie_codec_open: Option<unsafe extern "C" fn(i32, i32, *const u8, usize) -> *mut c_void>,
    pub movie_codec_close: Option<unsafe extern "C" fn(*mut c_void, i32)>,
    pub movie_codec_decode_video: Option<
        unsafe extern "C" fn(
            *mut c_void,
            i32,
            *const u8,
            usize,
            *mut u8,
            *mut usize,
            *mut i32,
            *mut i32,
        ) -> bool,
    >,
    pub movie_codec_decode_audio: Option<
        unsafe extern "C" fn(
            *mut c_void,
            *const u8,
            usize,
            *mut u8,
            *mut usize,
            *mut i32,
            *mut i32,
        ) -> bool,
    >,
}

// SAFETY: host function pointers are thread-safe C callbacks set once at boot.
unsafe impl Send for AcnhServicesHost {}
// SAFETY: the host table holds only plain function pointers installed once and never mutated afterwards, so sharing it across threads is sound.
unsafe impl Sync for AcnhServicesHost {}

pub(crate) static HOST: RwLock<Option<AcnhServicesHost>> = RwLock::new(None);

#[no_mangle]
///
/// # Safety
/// Called only by the C++ runtime. Every pointer argument must be null (where the function checks) or valid
/// for the reads and writes the function makes, and every `u64` address must lie in mapped guest memory.
pub unsafe extern "C" fn acnh_services_set_host(host: *const AcnhServicesHost) {
    if host.is_null() {
        return;
    }
    let h = std::ptr::read(host);
    crate::ffi::set_log(h.log);
    *HOST.write_or_recover() = Some(h);
}

/// Runs `f` against a stack copy of the installed host table, releasing the shared read lock on
/// `HOST` before `f` executes.
///
/// Never holds `HOST` across a host callback: a blocking callback such as `wait_vblank` would
/// otherwise delay re-installation in tests, and using `RwLock::read_or_recover` ensures multiple
/// guest threads querying `host_monotonic_ns` or `host_config_bool` never serialize on a mutex.
pub(crate) fn with_host<R>(f: impl FnOnce(&AcnhServicesHost) -> R) -> Option<R> {
    let host = *HOST.read_or_recover();
    host.as_ref().map(f)
}

pub(crate) fn host_is_handheld() -> bool {
    with_host(|h| {
        h.config_is_handheld
            // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, and every argument is a plain value or a live local buffer sized as passed.
            .map(|f| unsafe { f() })
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

pub(crate) fn host_config_bool(key: &str, default: bool) -> bool {
    with_host(|h| {
        if let Some(f) = h.config_get_bool {
            if let Ok(c) = CString::new(key) {
                // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, and every argument is a plain value or a live local buffer sized as passed.
                return unsafe { f(c.as_ptr(), default) };
            }
        }
        default
    })
    .unwrap_or(default)
}

pub(crate) fn host_monotonic_ns() -> u64 {
    // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, and every argument is a plain value or a live local buffer sized as passed.
    with_host(|h| h.monotonic_ns.map(|f| unsafe { f() }))
        .flatten()
        .unwrap_or_else(|| {
            static START: OnceLock<Instant> = OnceLock::new();
            START.get_or_init(Instant::now).elapsed().as_nanos() as u64
        })
}

pub(crate) fn host_sleep_ns(ns: i64) {
    if ns <= 0 {
        return;
    }
    if let Some(Some(f)) = with_host(|h| h.sleep_ns) {
        // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, and every argument is a plain value or a live local buffer sized as passed.
        unsafe { f(ns) };
    } else {
        std::thread::sleep(Duration::from_nanos(ns as u64));
    }
}

pub(crate) fn host_display_generation() -> u64 {
    // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime.
    with_host(|h| h.display_generation.map(|f| unsafe { f() }))
        .flatten()
        .unwrap_or(0)
}

pub(crate) fn host_display_refresh_hz() -> i32 {
    // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime.
    with_host(|h| h.display_refresh_hz.map(|f| unsafe { f() }))
        .flatten()
        .unwrap_or(0)
}

pub(crate) fn host_kernel_alloc(size: u64) -> u64 {
    // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, and every argument is a plain value or a live local buffer sized as passed.
    with_host(|h| h.kernel_alloc.map(|f| unsafe { f(size) }))
        .flatten()
        .unwrap_or(0)
}

pub(crate) fn host_event_create(signaled: bool) -> u32 {
    // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, and every argument is a plain value or a live local buffer sized as passed.
    with_host(|h| h.event_create.map(|f| unsafe { f(signaled) }))
        .flatten()
        .unwrap_or(0)
}

pub(crate) fn host_event_signal(ev: u32, signaled: bool) {
    if ev == 0 {
        return;
    }
    if let Some(Some(f)) = with_host(|h| h.event_signal) {
        // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, and every argument is a plain value or a live local buffer sized as passed.
        unsafe { f(ev, signaled) };
    }
}

pub(crate) fn host_notify_all() {
    if let Some(Some(f)) = with_host(|h| h.notify_all) {
        // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, and every argument is a plain value or a live local buffer sized as passed.
        unsafe { f() };
    }
}

mod process;
#[allow(unused_imports)]
pub use process::*;
mod am_set;
#[allow(unused_imports)]
pub use am_set::*;
mod fonts_vi;
#[allow(unused_imports)]
pub use fonts_vi::*;
mod net;
mod vblank_rate;
#[allow(unused_imports)]
pub use net::*;
mod nfp;
#[allow(unused_imports)]
pub use nfp::*;
mod ldn;
#[allow(unused_imports)]
pub use ldn::*;
mod movie;
#[allow(unused_imports)]
pub use movie::*;

// ---- Unit Tests -----------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_get_info_constants_and_entropy() {
        let _g = crate::test_lock::lock();
        let mut rc = 1u32;
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        unsafe {
            assert_eq!(acnh_svc_get_info(0, 0, 0, &mut rc), 0xF);
            assert_eq!(rc, SVC_OK);
            assert_eq!(acnh_svc_get_info(23, 0, 0, &mut rc), 1);
            assert_eq!(acnh_svc_get_info(24, 0, 0, &mut rc), 512);
            assert_eq!(
                acnh_svc_get_info(11, 0, 0x55, &mut rc),
                0x1234_5678_90AB_CDEF ^ 0x55
            );
            assert_eq!(acnh_svc_get_info(999, 0, 0, &mut rc), 0);
            assert_eq!(rc, SVC_ERR_GENERIC);
        }
    }

    #[test]
    fn thread_core_mask_picks_valid_core() {
        assert_eq!(pick_ideal_core(-3, 0xF), None);
        assert_eq!(pick_ideal_core(-2, 0xF), Some(0));
        assert_eq!(pick_ideal_core(2, 0xF), Some(2));
        assert_eq!(pick_ideal_core(0, 0b1100), Some(2));
    }

    #[test]
    fn set_language_table_and_region() {
        assert_eq!(acnh_svc_set_language_count(), 18);
        assert_eq!(acnh_svc_set_region_code(), 1);
        let mut buf = [0u64; 18];
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        let count = unsafe {
            acnh_svc_set_push_available_languages(
                buf.as_mut_ptr() as u64,
                std::mem::size_of_val(&buf),
            )
        };
        assert_eq!(count, 18);
        assert_eq!(buf[0], pack_lang_code_ascii("ja"));
        assert_eq!(buf[1], pack_lang_code_ascii("en-US"));
    }

    #[test]
    fn am_render_res_and_message_queue() {
        assert_eq!(parse_render_res(None, false), (1920, 1080));
        assert_eq!(parse_render_res(None, true), (1280, 720));
        assert_eq!(parse_render_res(Some("2560x1440"), false), (2560, 1440));
        assert_eq!(parse_render_res(Some("100x100"), false), (1920, 1080));

        let mut msg = 0u32;
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        assert_eq!(unsafe { acnh_svc_am_receive_message(&mut msg) }, SVC_OK);
        assert_eq!(msg, AM_MSG_FOCUS_STATE_CHANGED);
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        assert_eq!(unsafe { acnh_svc_am_receive_message(&mut msg) }, SVC_OK);
        assert_eq!(msg, AM_MSG_OPERATION_MODE_CHANGED);
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        assert_eq!(unsafe { acnh_svc_am_receive_message(&mut msg) }, SVC_OK);
        assert_eq!(msg, AM_MSG_PERFORMANCE_MODE_CHANGED);
        assert_eq!(
            // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
            unsafe { acnh_svc_am_receive_message(&mut msg) },
            AM_ERR_NO_MESSAGE
        );
    }

    #[test]
    fn hid_vibration_mixing_combines_and_clamps() {
        let mut devs = [Vibration::default(); 3];
        devs[VIB_LEFT] = Vibration {
            low: 0.2,
            high: 0.4,
            until_ns: 100,
        };
        devs[VIB_RIGHT] = Vibration {
            low: 0.4,
            high: 0.2,
            until_ns: 100,
        };
        let (low, high) = mix_vibrations_at(&devs, 50);
        assert!((low - 1.0).abs() < 1e-5);
        assert!((high - 1.0).abs() < 1e-5);
        let (low_expired, high_expired) = mix_vibrations_at(&devs, 150);
        assert_eq!(low_expired, 0.0);
        assert_eq!(high_expired, 0.0);
    }

    #[test]
    fn small_services_bcat_ngc_ro_web_album() {
        let _g = crate::test_lock::lock();
        let mut count = -1i32;
        assert_eq!(
            // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
            unsafe { acnh_hle_bcat_directory_read(&mut count as *mut i32 as u64) },
            BCAT_ERR_NOT_FOUND
        );
        assert_eq!(count, 0);

        let mut results = [99u32; 3];
        assert_eq!(
            // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
            unsafe { acnh_hle_ngc_check_words(results.as_mut_ptr() as u64, 3) },
            SVC_OK
        );
        assert_eq!(results, [0, 0, 0]);

        let mut sz = 0u64;
        assert_eq!(
            // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
            unsafe { acnh_hle_ro_get_buffer_size(&mut sz as *mut u64 as u64) },
            SVC_OK
        );
        assert_eq!(sz, 0x1000);
        assert_eq!(acnh_hle_ro_load_module(), RO_ERR_NOT_LOADED);

        let mut ret = 0u64;
        assert_eq!(
            // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
            unsafe { acnh_hle_web_show_share_page(&mut ret as *mut u64 as u64) },
            SVC_OK
        );
        assert_eq!(ret, 1);

        assert_eq!(
            sanitize_file_name_part("  My/Island:Name? . "),
            "  MyIslandName"
        );
        assert_eq!(sanitize_file_name_part("..."), "Island");
    }

    #[test]
    fn vi_display_period_parsing() {
        assert_eq!(parse_display_period_ns(None), 16_666_667);
        assert_eq!(parse_display_period_ns(Some("120")), 8_333_333);
        assert_eq!(parse_display_period_ns(Some("10")), 16_666_667);
        assert_eq!(parse_display_period_ns(Some("999")), 16_666_667);
    }

    #[test]
    fn nsd_fqdn_expansion() {
        assert_eq!(
            expand_nsd_fqdn("api.hac.%.acbaa.srv.nintendo.net"),
            "api.hac.lp1.acbaa.srv.nintendo.net"
        );
    }

    #[test]
    fn ldn_info_validation() {
        let mut info = [0u8; LDN_INFO_SIZE];
        info[NI_SSID] = 4;
        info[NI_NODE_MAX] = 8;
        info[NI_NODE_COUNT] = 1;
        info[NI_NODES + NODE_CONNECTED] = 1;
        assert!(ldn_info_is_valid(&mut info));
        info[NI_NODE_COUNT] = 0;
        assert!(!ldn_info_is_valid(&mut info));
    }

    struct HostGuard(Option<AcnhServicesHost>);

    impl HostGuard {
        fn install(host: AcnhServicesHost) -> Self {
            let mut slot = HOST.write_or_recover();
            let prev = *slot;
            *slot = Some(host);
            Self(prev)
        }
    }

    impl Drop for HostGuard {
        fn drop(&mut self) {
            *HOST.write_or_recover() = self.0;
        }
    }

    #[test]
    fn services_calls_do_not_block_while_wait_vblank_is_waiting() {
        use crate::sync::CondvarExt;

        let _g = crate::test_lock::lock();

        struct VblankGate {
            entered: bool,
            release: bool,
            timed_out: bool,
        }

        static GATE: (Mutex<VblankGate>, Condvar) = (
            Mutex::new(VblankGate {
                entered: false,
                release: false,
                timed_out: false,
            }),
            Condvar::new(),
        );
        static RUMBLE_CALLS: AtomicU32 = AtomicU32::new(0);
        const MOCK_NOW_NS: u64 = 123_456_789;
        const MOCK_VBLANK_NS: u64 = 987_654_321;

        unsafe extern "C" fn mock_wait_vblank() -> u64 {
            let mut g = GATE.0.lock_or_recover();
            g.entered = true;
            GATE.1.notify_all();
            let deadline = Instant::now() + Duration::from_secs(2);
            while !g.release {
                let now = Instant::now();
                if now >= deadline {
                    g.timed_out = true;
                    break;
                }
                let (guard, res) = GATE.1.wait_timeout_or_recover(g, deadline - now);
                g = guard;
                if res.timed_out() && !g.release {
                    g.timed_out = true;
                    break;
                }
            }
            MOCK_VBLANK_NS
        }

        unsafe extern "C" fn mock_monotonic_ns() -> u64 {
            MOCK_NOW_NS
        }

        unsafe extern "C" fn mock_config_bool(_key: *const c_char, _default: bool) -> bool {
            true
        }

        unsafe extern "C" fn mock_rumble(_low: f32, _high: f32, _dur_ms: u32) {
            RUMBLE_CALLS.fetch_add(1, Ordering::SeqCst);
        }

        {
            let mut g = GATE.0.lock_or_recover();
            *g = VblankGate {
                entered: false,
                release: false,
                timed_out: false,
            };
        }
        RUMBLE_CALLS.store(0, Ordering::SeqCst);

        let _host_guard = HostGuard::install(AcnhServicesHost {
            monotonic_ns: Some(mock_monotonic_ns),
            config_get_bool: Some(mock_config_bool),
            wait_vblank: Some(mock_wait_vblank),
            rumble: Some(mock_rumble),
            ..AcnhServicesHost::default()
        });

        let vblank_thread = std::thread::spawn(wait_vblank);

        {
            let mut g = GATE.0.lock_or_recover();
            while !g.entered {
                g = GATE.1.wait_or_recover(g);
            }
        }

        // While the vsync thread is blocked inside `wait_vblank`, other threads calling into
        // `services` (including `host_monotonic_ns` and `hid` cmd 206) must proceed at once.
        assert_eq!(host_monotonic_ns(), MOCK_NOW_NS);
        assert!(host_config_bool("input.rumble", false));

        // Exercise `acnh_svc_hid_send_vibration` while `wait_vblank` is still parked.
        let prev_devs = *VIB_DEVICES.lock_or_recover();
        let prev_last = *LAST_SENT.lock_or_recover();
        *VIB_DEVICES.lock_or_recover() = [Vibration::default(); 3];
        *LAST_SENT.lock_or_recover() = SentVibration::default();
        let handle: u32 = 0; // player 0, device 0
        let value: [f32; 4] = [0.5, 160.0, 0.5, 320.0];
        // SAFETY: local stack buffers valid for the exact byte sizes passed.
        let rc = unsafe {
            acnh_svc_hid_send_vibration(
                std::ptr::addr_of!(handle) as u64,
                std::mem::size_of_val(&handle) as u64,
                value.as_ptr() as u64,
                std::mem::size_of_val(&value) as u64,
            )
        };
        *VIB_DEVICES.lock_or_recover() = prev_devs;
        *LAST_SENT.lock_or_recover() = prev_last;
        assert_eq!(rc, SVC_OK);
        assert_eq!(RUMBLE_CALLS.load(Ordering::SeqCst), 1);

        // Confirm `wait_vblank` was still parked throughout and did not time out.
        let timed_out = {
            let mut g = GATE.0.lock_or_recover();
            let to = g.timed_out;
            g.release = true;
            GATE.1.notify_all();
            to
        };
        assert!(
            !timed_out,
            "wait_vblank timed out instead of being released"
        );
        assert_eq!(vblank_thread.join().unwrap(), MOCK_VBLANK_NS);
    }

    #[test]
    fn with_host_allows_reentrant_host_lookup_inside_callback() {
        let _g = crate::test_lock::lock();
        const MOCK_NOW_NS: u64 = 42_000_000;

        unsafe extern "C" fn mock_monotonic_ns() -> u64 {
            MOCK_NOW_NS
        }

        let _host_guard = HostGuard::install(AcnhServicesHost {
            monotonic_ns: Some(mock_monotonic_ns),
            ..AcnhServicesHost::default()
        });

        let nested = with_host(|_| host_monotonic_ns());
        assert_eq!(nested, Some(MOCK_NOW_NS));
    }
}
