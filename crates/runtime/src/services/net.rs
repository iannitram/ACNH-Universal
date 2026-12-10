//! Horizon network, social, and content stubs (`nifm`, `nsd` environment FQDN expansion,
//! `sfdnsres`, `friends` presence records, `bcat` delivery cache, `ngc` profanity filter, `ro`
//! dynamic NRO refusal, and `web` share applet; split from `services.rs` in issue #356).

#[allow(unused_imports)]
use super::*;

// ---- 7. Networking & Friends (hle_net.cpp, hle_friends.cpp) ---------------------------------------------------------

pub(crate) static NET_LAST_AVAIL: AtomicI32 = AtomicI32::new(-1);

/// The network is never up: online play is not supported in this build (#720).
pub(crate) fn net_up() -> bool {
    false
}

#[no_mangle]
pub extern "C" fn acnh_net_is_network_available() -> u64 {
    if NET_LAST_AVAIL.swap(0, Ordering::Relaxed) != 0 {
        if let Some(Some(f)) = with_host(|h| h.time_refresh_clocks) {
            // SAFETY: f is a host callback installed through acnh_services_set_host; the C++ host keeps it valid for the process lifetime, and every argument is a plain value or a live local buffer sized as passed.
            unsafe { f() };
        }
        host_log("nifm: network unavailable");
    }
    0
}

#[no_mangle]
pub extern "C" fn acnh_net_is_any_internet_request_accepted() -> u64 {
    0
}

#[no_mangle]
///
/// # Safety
/// Called only by the C++ runtime. Every pointer argument must be null (where the function checks) or valid
/// for the reads and writes the function makes, and every `u64` address must lie in mapped guest memory.
pub unsafe extern "C" fn acnh_net_get_current_proxy_setting(_out_ptr: u64) -> u32 {
    NIFM_ERR_NO_NETWORK
}

#[no_mangle]
pub extern "C" fn acnh_net_handle_request_error() -> u32 {
    NIFM_ERR_NO_NETWORK
}

pub fn expand_nsd_fqdn(input: &str) -> String {
    let mut out = String::new();
    for ch in input.chars() {
        if out.len() >= 0xF0 {
            break;
        }
        if ch == '%' {
            out.push_str("lp1");
        } else {
            out.push(ch);
        }
    }
    out
}

#[no_mangle]
///
/// # Safety
/// Called only by the C++ runtime. Every pointer argument must be null (where the function checks) or valid
/// for the reads and writes the function makes, and every `u64` address must lie in mapped guest memory.
pub unsafe extern "C" fn acnh_net_resolve_ex(_out_ptr: u64, _in_ptr: u64) -> u32 {
    NET_ERR_GENERIC_FAIL
}

#[no_mangle]
///
/// # Safety
/// Called only by the C++ runtime. Every pointer argument must be null (where the function checks) or valid
/// for the reads and writes the function makes, and every `u64` address must lie in mapped guest memory.
pub unsafe extern "C" fn acnh_net_get_current_primary_ip(_out_ptr: u64) -> u32 {
    NIFM_ERR_NO_NETWORK
}

#[no_mangle]
///
/// # Safety
/// Called only by the C++ runtime. Every pointer argument must be null (where the function checks) or valid
/// for the reads and writes the function makes, and every `u64` address must lie in mapped guest memory.
pub unsafe extern "C" fn acnh_net_get_current_ip_config_info(
    _out0: u64,
    _out1: u64,
    _out2: u64,
    _out3: u64,
    _out4: u64,
) -> u32 {
    NIFM_ERR_NO_NETWORK
}

pub(crate) const ACNH_TITLE_ID: u64 = 0x0100_6F80_0232_6000;

pub(crate) fn friend_announced_id(f: &AcnhFriendInfo, own_nsa: u64) -> u64 {
    if f.nsa != 0 && own_nsa != 0 {
        f.nsa
    } else {
        f.pid
    }
}

pub(crate) fn friend_same_game(f: &AcnhFriendInfo) -> bool {
    if f.status == 0 {
        return false;
    }
    // SAFETY: the buffer is NUL-terminated: it is a fixed-size array we zero-initialised and the host callback filled, or a C string the caller passed.
    let app = unsafe { CStr::from_ptr(f.app_id.as_ptr()) }.to_string_lossy();
    u64::from_str_radix(app.trim().trim_start_matches("0x"), 16).unwrap_or(0) == ACNH_TITLE_ID
}

pub(crate) unsafe fn write_friend_record(out: u64, uid: u64, f: &AcnhFriendInfo, own_nsa: u64) {
    std::ptr::write_bytes(out as *mut u8, 0, FRIENDS_RECORD_SIZE);
    if uid != 0 {
        std::ptr::copy_nonoverlapping(uid as *const u8, out as *mut u8, 16);
        std::ptr::copy_nonoverlapping(uid as *const u8, (out + 0x40) as *mut u8, 16);
    }
    std::ptr::write_unaligned((out + 0x10) as *mut u64, friend_announced_id(f, own_nsa));
    let name = CStr::from_ptr(f.name.as_ptr()).to_bytes();
    let n = name.len().min(0x20);
    std::ptr::copy_nonoverlapping(name.as_ptr(), (out + 0x18) as *mut u8, n);
    let status = match f.status {
        2 => 2u32,
        1 => 1u32,
        _ => 0u32,
    };
    std::ptr::write_unaligned((out + 0x58) as *mut u32, status);
    std::ptr::write_unaligned((out + 0x5C) as *mut u8, u8::from(friend_same_game(f)));
    std::ptr::write_unaligned((out + 0x120) as *mut u8, u8::from(f.favorite != 0));
    std::ptr::write_unaligned((out + 0x128) as *mut u8, 1);
}

pub(crate) unsafe fn friend_passes_filter(filter: u64, f: &AcnhFriendInfo) -> bool {
    if filter == 0 {
        return true;
    }
    let presence = std::ptr::read_unaligned(filter as *const u32);
    if presence == 1 && f.status != 1 {
        return false;
    }
    if presence == 2 && f.status != 2 {
        return false;
    }
    if presence == 3 && f.status == 0 {
        return false;
    }
    if std::ptr::read_unaligned((filter + 4) as *const u8) != 0 && f.favorite == 0 {
        return false;
    }
    if std::ptr::read_unaligned((filter + 5) as *const u8) != 0 && !friend_same_game(f) {
        return false;
    }
    true
}

/// Online play is gone, so there are no friends and no own account.
pub(crate) fn collect_friends() -> (u64, Vec<AcnhFriendInfo>) {
    (0, Vec::new())
}

#[no_mangle]
///
/// # Safety
/// Called only by the C++ runtime. Every pointer argument must be null (where the function checks) or valid
/// for the reads and writes the function makes, and every `u64` address must lie in mapped guest memory.
pub unsafe extern "C" fn acnh_hle_friends_get_list(
    out_count: u64,
    out: u64,
    uid: u64,
    offset: i32,
    max: i32,
    filter: u64,
) -> u32 {
    if !net_up() {
        if out_count != 0 {
            std::ptr::write_unaligned(out_count as *mut i32, 0);
        }
        return SVC_OK;
    }
    let off = offset.max(0) as usize;
    let mx = max.max(0) as usize;
    let (own_nsa, all) = collect_friends();
    let filtered: Vec<&AcnhFriendInfo> = all
        .iter()
        .filter(|f| friend_passes_filter(filter, f))
        .collect();
    let mut written = 0usize;
    for f in filtered.into_iter().skip(off).take(mx) {
        if out != 0 {
            write_friend_record(
                out + (written * FRIENDS_RECORD_SIZE) as u64,
                uid,
                f,
                own_nsa,
            );
        }
        written += 1;
    }
    if out_count != 0 {
        std::ptr::write_unaligned(out_count as *mut i32, written as i32);
    }
    SVC_OK
}

#[no_mangle]
///
/// # Safety
/// Called only by the C++ runtime. Every pointer argument must be null (where the function checks) or valid
/// for the reads and writes the function makes, and every `u64` address must lie in mapped guest memory.
pub unsafe extern "C" fn acnh_hle_friends_update_info(
    out: u64,
    uid: u64,
    ids: u64,
    count: i32,
) -> u32 {
    if out == 0 || ids == 0 || count <= 0 {
        return SVC_OK;
    }
    let (own_nsa, list) = if net_up() {
        collect_friends()
    } else {
        (0, Vec::new())
    };
    for i in 0..(count as usize) {
        let id = std::ptr::read_unaligned((ids + (i as u64) * 8) as *const u64);
        let dst = out + (i * FRIENDS_RECORD_SIZE) as u64;
        std::ptr::write_bytes(dst as *mut u8, 0, FRIENDS_RECORD_SIZE);
        for f in &list {
            if friend_announced_id(f, own_nsa) == id {
                write_friend_record(dst, uid, f, own_nsa);
            }
        }
    }
    SVC_OK
}

#[no_mangle]
pub extern "C" fn acnh_hle_friends_ensure_available() -> u32 {
    FRIENDS_ERR_NOT_LINKED
}

#[no_mangle]
pub extern "C" fn acnh_hle_friends_online_ok() -> u32 {
    FRIENDS_ERR_NOT_LINKED
}

#[no_mangle]
pub extern "C" fn acnh_hle_friends_declare_playing(_playing: bool) -> u32 {
    SVC_OK
}

// ---- The error code the game shows for online play (upstream's hle_net.cpp, online_error) -------------------------

/// The last code the game showed while online ("2618-0513"); empty without one.
pub(crate) static NET_LAST_ERROR: Mutex<String> = Mutex::new(String::new());

/// An error code the game shows, "2618-0513": its two numbers, else "" when they are not a code's.
pub(crate) fn error_code_text(category: u32, number: u32) -> String {
    if !(2000..=9999).contains(&category) || number > 9999 {
        return String::new();
    }
    format!("{category:04}-{number:04}")
}

/// A Result as the code the console shows for it: `"2<module>-<description>"` (`2219-3004`), or `""` for success.
pub(crate) fn result_code_text(result: u32) -> String {
    let module = result & 0x1ff;
    let description = (result >> 9) & 0x1fff;
    if module == 0 {
        String::new()
    } else {
        error_code_text(2000 + module, description)
    }
}

/// The online code an `nn::err::ShowError*` call carries, "" when it carries none: `name` is the HLE entry's mangled
/// name, `code` its first argument, `variant` the four words an `ErrorResultVariant` argument points at.
pub(crate) fn show_error_code(name: &str, code: u64, variant: Option<[u32; 4]>) -> String {
    if code <= 0xffff_ffff && (code & 0x1ff) == 115 {
        return String::new(); // an nfp error (amiibo), not online play
    }
    if name.contains("ErrorResultVariant") && code > 0xffff_ffff {
        let Some(w) = variant else {
            return String::new();
        };
        if w[0] == 2 {
            return error_code_text(w[1], w[2]); // as in players' logs: 2, 2618, 513
        }
        // 1: a Result. Module 219 is ens, the game's own online requests (Orville, the design portal); other modules'
        // Results can be about something else.
        if w[0] == 1 && (w[1] & 0x1ff) == 219 {
            return result_code_text(w[1]);
        }
        return String::new();
    }
    if name.contains("ShowErrorENS_6Result") && (code & 0x1ff) == 219 {
        return result_code_text(code as u32); // the same, given as a Result alone
    }
    if name.contains("9ErrorCode") {
        return error_code_text(code as u32, (code >> 32) as u32);
    }
    String::new()
}

/// The online code of a ShowError call (see `show_error_code`), handed to `cb`; nothing when there is none.
///
/// # Safety
/// `name` is null or a NUL-terminated string; `variant` is null or points at 4 readable `u32`s.
#[no_mangle]
pub unsafe extern "C" fn acnh_net_show_error_code(
    name: *const c_char,
    code: u64,
    variant: *const u32,
    cb: Option<extern "C" fn(*const c_char, usize, *mut c_void)>,
    ctx: *mut c_void,
) {
    let name = crate::ffi::cstr_lossy(name);
    let words = if variant.is_null() {
        None
    } else {
        // SAFETY: the caller passes 4 readable words.
        Some(unsafe { std::ptr::read_unaligned(variant.cast::<[u32; 4]>()) })
    };
    let text = show_error_code(&name, code, words);
    if let (Some(cb), false) = (cb, text.is_empty()) {
        if let Ok(c) = CString::new(text.as_str()) {
            cb(c.as_ptr(), text.len(), ctx);
        }
    }
}

/// The game showed this online code (the caller has checked it is about online play, not Local Play).
///
/// # Safety
/// `code` is null or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn acnh_net_set_online_error(code: *const c_char) {
    let code = crate::ffi::cstr_lossy(code);
    if code.is_empty() {
        return;
    }
    *NET_LAST_ERROR.lock_or_recover() = code;
}

/// The last code the game showed while online, "" without one.
#[no_mangle]
pub extern "C" fn acnh_net_online_last_error(
    cb: Option<extern "C" fn(*const c_char, usize, *mut c_void)>,
    ctx: *mut c_void,
) {
    let text = NET_LAST_ERROR.lock_or_recover().clone();
    if let (Some(cb), Ok(c)) = (cb, CString::new(text.as_str())) {
        cb(c.as_ptr(), text.len(), ctx);
    }
}

#[cfg(test)]
mod online_error_tests {
    use super::*;

    #[test]
    fn code_texts() {
        assert_eq!(error_code_text(2618, 513), "2618-0513");
        assert_eq!(error_code_text(1999, 1), "");
        assert_eq!(error_code_text(2618, 10000), "");
        // module 219 (ens), description 3004
        assert_eq!(result_code_text((3004 << 9) | 219), "2219-3004");
        assert_eq!(result_code_text(0), "");
    }

    #[test]
    fn which_show_error_calls_carry_an_online_code() {
        let variant = "_ZN2nn3err9ShowErrorERKNS0_18ErrorResultVariantE";
        let big = 0x1_0000_0000u64;
        assert_eq!(
            show_error_code(variant, big, Some([2, 2618, 513, 0])),
            "2618-0513"
        );
        assert_eq!(
            show_error_code(variant, big, Some([1, (3004 << 9) | 219, 0, 0])),
            "2219-3004"
        );
        assert_eq!(
            show_error_code(variant, big, Some([1, (5 << 9) | 100, 0, 0])),
            ""
        );
        let result = "_ZN2nn3err9ShowErrorENS_6ResultE";
        assert_eq!(
            show_error_code(result, (3004 << 9) | 219, None),
            "2219-3004"
        );
        assert_eq!(show_error_code(result, (3004 << 9) | 100, None), "");
        assert_eq!(
            show_error_code(result, (7 << 9) | 115, None),
            "",
            "an amiibo error"
        );
        let error_code = "_ZN2nn3err9ShowErrorENS0_9ErrorCodeE";
        assert_eq!(
            show_error_code(error_code, (802u64 << 32) | 2306, None),
            "2306-0802"
        );
    }

    extern "C" fn keep(data: *const c_char, len: usize, ctx: *mut c_void) {
        // SAFETY: test-only: ctx is the String below and data holds len bytes for the call.
        unsafe {
            let out = &mut *ctx.cast::<String>();
            *out = String::from_utf8_lossy(std::slice::from_raw_parts(data.cast::<u8>(), len))
                .into_owned();
        }
    }

    #[test]
    fn last_error_is_kept() {
        // SAFETY: test-only: a literal C string.
        unsafe { acnh_net_set_online_error(c"2618-0513".as_ptr()) };
        let mut out = String::from("unset");
        acnh_net_online_last_error(Some(keep), (&mut out as *mut String).cast());
        assert_eq!(out, "2618-0513");
        // SAFETY: test-only: an empty C string changes nothing.
        unsafe { acnh_net_set_online_error(c"".as_ptr()) };
        acnh_net_online_last_error(Some(keep), (&mut out as *mut String).cast());
        assert_eq!(out, "2618-0513");
    }
}
