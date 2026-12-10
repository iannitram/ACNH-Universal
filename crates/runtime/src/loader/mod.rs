//! Module loader and dynamic linker (Horizon `rtld`), lock-free indirect-call dispatch, HLE
//! thunks, logging, and boot sequence, ported from `runtime/src/loader.cpp`,
//! `runtime/src/main.cpp`, and `runtime/src/game_abi.cpp`.
//!
//! # Indirect-Call Dispatch & HLE Thunk Architecture
//!
//! Static AOT recompilation turns direct AArch64 `BL #imm` branches into direct C function calls,
//! but virtual method calls (`BLR xN`), C++ vtables, and function pointers still carry **guest
//! virtual addresses** in registers at runtime. To resolve `target_pc -> host fn(*mut AcnhCpu)` at
//! near-native speed:
//!
//! - **Synthetic HLE Thunk Window (`thunk_base + idx * 16`)**: Every host HLE function registered
//!   via `NX_HLE` receives a unique 16-byte aligned guest address inside `thunk_base..thunk_end`.
//!   When dynamic linking writes that thunk address into a guest GOT/vtable slot, any indirect
//!   `BLR` to that address hits the O(1) `FAST_THUNKS` array directly without touching guest RAM.
//! - **64K Lock-Free Call Cache (`CALL_CACHE`)**: Maps `(guest_pc >> 2) & 0xFFFF` to a single
//!   packed `AtomicU64` encoding both the guest PC tag and the host function-pointer delta from
//!   `CALL_ANCHOR`, allowing multi-threaded vtable dispatch with zero locks on cache hits and
//!   binary-search fallback over `FastModule` tables on misses.

use crate::sync::{CondvarExt, LockExt};
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::{c_char, CStr, CString};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
#[cfg(target_os = "windows")]
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::ffi::cstr_or_empty;
use crate::kernel::AcnhCpu;

mod dispatch;
mod modules;

pub(crate) use dispatch::module_at_internal;
use dispatch::*;
use modules::*;

pub const R_AARCH64_ABS64: u32 = 257;
pub const R_AARCH64_GLOB_DAT: u32 = 1025;
pub const R_AARCH64_JUMP_SLOT: u32 = 1026;
pub const R_AARCH64_RELATIVE: u32 = 1027;

const K_MEM_CODE: u32 = 0x03;
const K_MEM_CODE_DATA: u32 = 0x04;

const K_CALL_CACHE_BITS: usize = 16;
const K_CALL_CACHE_SIZE: usize = 1 << K_CALL_CACHE_BITS;
const K_MAX_FAST_MODULES: usize = 4;

pub type HleFn = extern "C-unwind" fn(*mut AcnhCpu);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AcnhFuncEntry {
    pub offset: u64,
    pub fn_ptr: Option<extern "C-unwind" fn(*mut AcnhCpu)>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AcnhReloc {
    pub offset: u64,
    pub reloc_type: u32,
    pub sym: u32,
    pub addend: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AcnhSymbol {
    pub name: *const c_char,
    pub value: u64,
    pub size: u64,
    pub sym_type: u8,
    pub bind: u8,
    pub imported: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AcnhModuleInfo {
    pub name: *const c_char,
    pub base: u64,
    pub text: u64,
    pub text_size: u64,
    pub ro: u64,
    pub ro_size: u64,
    pub data: u64,
    pub data_size: u64,
    pub bss: u64,
    pub bss_size: u64,
    pub funcs: *const AcnhFuncEntry,
    pub func_count: usize,
    pub relocs: *const AcnhReloc,
    pub reloc_count: usize,
    pub symbols: *const AcnhSymbol,
    pub symbol_count: usize,
    pub init_array: *const u64,
    pub init_count: usize,
    pub fini_array: *const u64,
    pub fini_count: usize,
}

// SAFETY: `AcnhModuleInfo` points to static read-only tables generated at compile time.
unsafe impl Send for AcnhModuleInfo {}
// SAFETY: `AcnhModuleInfo` points to static read-only tables generated at compile time.
unsafe impl Sync for AcnhModuleInfo {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AcnhLoadedModule {
    pub info: *const AcnhModuleInfo,
    pub base: u64,
    pub size: u64,
}

// SAFETY: `AcnhLoadedModule` only holds a pointer to static `AcnhModuleInfo` and addresses.
unsafe impl Send for AcnhLoadedModule {}
// SAFETY: `AcnhLoadedModule` only holds a pointer to static `AcnhModuleInfo` and addresses.
unsafe impl Sync for AcnhLoadedModule {}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AcnhLoaderLayout {
    pub module_base: u64,
    pub thunk_base: u64,
    pub thunk_size: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AcnhLoaderHost {
    pub data_root: Option<extern "C" fn(out: *mut c_char, cap: usize) -> usize>,
    pub game_root: Option<extern "C" fn(out: *mut c_char, cap: usize) -> usize>,
    pub setting: Option<extern "C" fn(key: *const c_char, out: *mut c_char, cap: usize) -> usize>,
    pub log_line: Option<extern "C" fn(line: *const c_char)>,
    pub show_fatal: Option<extern "C" fn(msg: *const c_char)>,
    pub exit_process: Option<extern "C" fn(code: i32)>,
    pub backtrace: Option<extern "C" fn(cpu: *mut AcnhCpu)>,
    pub commit: Option<extern "C" fn(addr: u64, size: u64) -> bool>,
    pub vm_set: Option<extern "C" fn(addr: u64, size: u64, state: u32, perm: u32)>,
    pub memory_init: Option<extern "C" fn()>,
    pub kernel_init: Option<extern "C" fn()>,
    pub set_tls_template: Option<extern "C" fn(start: u64, end: u64)>,
    pub create_main_thread: Option<extern "C" fn(stack_size: u64) -> u32>,
    pub current_cpu: Option<extern "C" fn() -> *mut AcnhCpu>,
    pub system_tick: Option<extern "C" fn() -> u64>,
    pub game_module: Option<extern "C" fn(name: *const c_char) -> *const AcnhModuleInfo>,
    pub game_longjmp: Option<extern "C-unwind" fn(buf: u64, val: u64)>,
    pub game_set_variant: Option<extern "C" fn(on: bool, lo: u64, hi: u64)>,
    pub after_init: Option<extern "C" fn()>,
    pub sync_variant: Option<extern "C" fn(on: bool, lo: u64, hi: u64)>,
    pub sync_trace: Option<extern "C" fn(trace: bool)>,
}

// SAFETY: `AcnhLoaderHost` only holds plain function pointers.
unsafe impl Send for AcnhLoaderHost {}
// SAFETY: `AcnhLoaderHost` only holds plain function pointers.
unsafe impl Sync for AcnhLoaderHost {}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AcnhVariantState {
    pub on: bool,
    pub lo: u64,
    pub hi: u64,
}

static HOST: OnceLock<Mutex<AcnhLoaderHost>> = OnceLock::new();
static LAYOUT: OnceLock<Mutex<AcnhLoaderLayout>> = OnceLock::new();

fn host() -> AcnhLoaderHost {
    *HOST
        .get_or_init(|| Mutex::new(AcnhLoaderHost::default()))
        .lock_or_recover()
}

fn layout() -> AcnhLoaderLayout {
    *LAYOUT
        .get_or_init(|| {
            Mutex::new(AcnhLoaderLayout {
                module_base: 0x0000_0040_0000_0000,
                thunk_base: 0x0000_006F_0000_0000,
                thunk_size: 0x10_0000,
            })
        })
        .lock_or_recover()
}

fn copy_str_to_buf(s: &str, out: *mut c_char, cap: usize) -> usize {
    let bytes = s.as_bytes();
    if !out.is_null() && cap > 0 {
        let n = bytes.len().min(cap - 1);
        // SAFETY: `out` is valid for `cap` bytes per caller contract.
        unsafe {
            if n > 0 {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), n);
            }
            *out.add(n) = 0;
        }
    }
    bytes.len()
}

fn host_call_str(f: Option<extern "C" fn(*mut c_char, usize) -> usize>) -> String {
    let Some(cb) = f else {
        return String::new();
    };
    let mut buf = vec![0u8; 4096];
    let n = cb(buf.as_mut_ptr() as *mut c_char, buf.len());
    let len = n.min(buf.len().saturating_sub(1));
    String::from_utf8_lossy(&buf[..len]).into_owned()
}

fn host_setting(key: &str) -> String {
    let Some(cb) = host().setting else {
        return String::new();
    };
    let Ok(c_key) = CString::new(key) else {
        return String::new();
    };
    let mut buf = vec![0u8; 1024];
    let n = cb(c_key.as_ptr(), buf.as_mut_ptr() as *mut c_char, buf.len());
    let len = n.min(buf.len().saturating_sub(1));
    String::from_utf8_lossy(&buf[..len]).into_owned()
}

// ---- Logging -----------------------------------------------------------------------------------

struct LogState {
    file: Option<File>,
    path: String,
    alias_path: String,
    alias_linked: bool,
    pending: String,
    sync: bool,
    writer_started: bool,
}

impl LogState {
    const fn new() -> Self {
        Self {
            file: None,
            path: String::new(),
            alias_path: String::new(),
            alias_linked: false,
            pending: String::new(),
            sync: !cfg!(target_os = "android"),
            writer_started: false,
        }
    }
}

static WRITE_LOCK: Mutex<()> = Mutex::new(());
static LOG_LOCK: Mutex<LogState> = Mutex::new(LogState::new());
static LOG_CV: Condvar = Condvar::new();
static FATAL_SHOWN: AtomicBool = AtomicBool::new(false);

const MAX_KEPT_RUN_LOGS: usize = 5;

fn log_stem(alias_path: &Path) -> &str {
    alias_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("nx")
}

fn format_utc_stamp(unix_secs: i64) -> String {
    let (cal, _) = crate::time::calendar_from_unix_utc(unix_secs, 0);
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        cal.year, cal.month, cal.day, cal.hour, cal.minute, cal.second
    )
}

fn format_run_log_name(stem: &str, unix_secs: i64, pid: u32) -> String {
    format!("{stem}-{}-{pid}.log", format_utc_stamp(unix_secs))
}

fn parse_run_log_name<'a>(file_name: &'a str, stem: &str) -> Option<(&'a str, u64)> {
    let rest = file_name
        .strip_prefix(stem)?
        .strip_prefix('-')?
        .strip_suffix(".log")?;
    if !rest.is_ascii() || rest.len() < 17 {
        return None;
    }
    let bytes = rest.as_bytes();
    if !bytes[0..8].iter().all(u8::is_ascii_digit)
        || bytes[8] != b'-'
        || !bytes[9..15].iter().all(u8::is_ascii_digit)
        || bytes[15] != b'-'
    {
        return None;
    }
    let pid_str = &rest[16..];
    if pid_str.is_empty() || !pid_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let pid: u64 = pid_str.parse().ok()?;
    Some((&rest[..15], pid))
}

fn list_run_logs_newest_first(dir: &Path, stem: &str) -> Vec<(String, u64, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut runs = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if let Some((stamp, pid)) = parse_run_log_name(name_str, stem) {
            runs.push((stamp.to_owned(), pid, entry.path()));
        }
    }
    runs.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
    });
    runs
}

fn prune_old_run_logs(dir: &Path, stem: &str, keep: usize, own: &Path) {
    let runs = list_run_logs_newest_first(dir, stem);
    for (_, _, path) in runs.into_iter().skip(keep) {
        // A clock set back must never make a run delete its own log.
        if path != own {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn newest_run_log(dir: &Path, stem: &str) -> Option<PathBuf> {
    list_run_logs_newest_first(dir, stem)
        .into_iter()
        .next()
        .map(|(_, _, p)| p)
}

fn previous_run_log(dir: &Path, stem: &str, current: &Path) -> Option<PathBuf> {
    let runs = list_run_logs_newest_first(dir, stem);
    let after = runs
        .iter()
        .position(|r| r.2 == current)
        .map_or(0, |i| i + 1);
    runs.into_iter().nth(after).map(|r| r.2)
}

fn open_run_file(path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(target_os = "windows")]
    {
        // Allow later runs to replace the `nx.log` hard-link while this run is still writing.
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_WRITE: u32 = 2;
        const FILE_SHARE_DELETE: u32 = 4;
        opts.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
    }
    match opts.open(path) {
        Ok(f) => Ok(f),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let mut append_opts = OpenOptions::new();
            append_opts.create(true).append(true);
            #[cfg(target_os = "windows")]
            {
                const FILE_SHARE_READ: u32 = 1;
                const FILE_SHARE_WRITE: u32 = 2;
                const FILE_SHARE_DELETE: u32 = 4;
                append_opts.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
            }
            append_opts.open(path)
        }
        Err(e) => Err(e),
    }
}

fn sync_alias_if_newest(run_path: &Path, alias_path: &Path) -> bool {
    let dir = alias_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = log_stem(alias_path);
    if newest_run_log(dir, stem).as_deref() != Some(run_path) {
        return false;
    }

    match std::fs::remove_file(alias_path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        // Another process holds `nx.log` open without share-delete; never truncate it.
        Err(_) => return false,
    }

    if std::fs::hard_link(run_path, alias_path).is_ok() {
        return true;
    }

    // Never `fs::copy` onto `nx.log` itself: a run that linked it a moment ago would be truncated while writing.
    // Copy beside it and rename over it; a rename never writes into the old file, and fails if it is held open.
    let tmp = alias_path.with_extension(format!("tmp-{}", std::process::id()));
    if std::fs::copy(run_path, &tmp).is_err() || std::fs::rename(&tmp, alias_path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    false
}

struct OpenedLog {
    file: File,
    run_path: PathBuf,
    alias_linked: bool,
}

fn open_run_log_at(alias_path: &Path, unix_secs: i64, pid: u32) -> std::io::Result<OpenedLog> {
    let dir = alias_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let _ = std::fs::create_dir_all(dir);
    let stem = log_stem(alias_path);
    let run_path = dir.join(format_run_log_name(stem, unix_secs, pid));
    let file = open_run_file(&run_path)?;
    prune_old_run_logs(dir, stem, MAX_KEPT_RUN_LOGS, &run_path);
    let alias_linked = sync_alias_if_newest(&run_path, alias_path);
    Ok(OpenedLog {
        file,
        run_path,
        alias_linked,
    })
}

fn finish_run_log(run_path: &Path, alias_path: &Path, alias_linked: &mut bool) {
    if !*alias_linked {
        *alias_linked = sync_alias_if_newest(run_path, alias_path);
    }
}

fn open_log_locked(state: &mut LogState) {
    if state.file.is_some() {
        return;
    }
    let env_path = std::env::var("NX_LOG").ok().filter(|s| !s.is_empty());
    let file_path = match env_path {
        Some(p) => p,
        None => {
            let root = host_call_str(host().data_root);
            if cfg!(target_os = "android") {
                format!("{root}/nx.log")
            } else {
                format!("{root}/../nx.log")
            }
        }
    };
    state.alias_path = file_path.clone();
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let pid = std::process::id();
    match open_run_log_at(Path::new(&file_path), unix_secs, pid) {
        Ok(opened) => {
            state.path = opened.run_path.to_string_lossy().into_owned();
            state.alias_linked = opened.alias_linked;
            state.file = Some(opened.file);
        }
        Err(_) => {
            state.path = file_path;
            state.alias_linked = false;
        }
    }
}

fn write_pending_locked() {
    let (lines, mut file_opt) = {
        let mut state = LOG_LOCK.lock_or_recover();
        if state.pending.is_empty() {
            return;
        }
        let lines = std::mem::take(&mut state.pending);
        let file = state.file.as_ref().and_then(|f| f.try_clone().ok());
        (lines, file)
    };
    if let Some(cb) = host().log_line {
        for line in lines.split('\n') {
            if line.is_empty() {
                continue;
            }
            if let Ok(c) = CString::new(line) {
                cb(c.as_ptr());
            }
        }
    }
    if let Some(f) = file_opt.as_mut() {
        let _ = f.write_all(lines.as_bytes());
        let _ = f.flush();
    }
}

fn log_msg(msg: &str) {
    let now = {
        let mut state = LOG_LOCK.lock_or_recover();
        open_log_locked(&mut state);
        if msg.starts_with("CRASH") || msg.starts_with("FATAL") || msg.contains("GPU hang") {
            state.sync = true;
        }
        state.pending.push_str(msg);
        state.pending.push('\n');
        let now = state.sync;
        if !now && !state.writer_started {
            state.writer_started = true;
            let _ = std::thread::Builder::new()
                .name("nx-log-writer".into())
                .spawn(|| loop {
                    {
                        let state = LOG_LOCK.lock_or_recover();
                        if state.pending.is_empty() {
                            let _ =
                                LOG_CV.wait_timeout_or_recover(state, Duration::from_millis(250));
                        }
                    }
                    let _w = WRITE_LOCK.lock_or_recover();
                    write_pending_locked();
                });
        }
        now
    };
    if now {
        let _w = WRITE_LOCK.lock_or_recover();
        write_pending_locked();
    } else {
        LOG_CV.notify_one();
    }
}

fn fatal_msg(msg: &str) -> ! {
    log_msg(&format!("FATAL: {msg}"));
    {
        let _w = WRITE_LOCK.lock_or_recover();
        write_pending_locked();
        sync_log_alias_locked();
    }
    if !FATAL_SHOWN.swap(true, Ordering::SeqCst) {
        if let Some(cb) = host().show_fatal {
            if let Ok(c) = CString::new(msg) {
                cb(c.as_ptr());
            }
        }
    }
    if let Some(cb) = host().exit_process {
        cb(1);
    }
    std::process::exit(1);
}

// ---- Global runtime state ----------------------------------------------------------------------

static TRACE: AtomicBool = AtomicBool::new(false);
static VARIANT_ON: AtomicBool = AtomicBool::new(false);
static VARIANT_LO: AtomicU64 = AtomicU64::new(0);
static VARIANT_HI: AtomicU64 = AtomicU64::new(u64::MAX);

static MODULES: OnceLock<Mutex<Vec<AcnhLoadedModule>>> = OnceLock::new();
static EXPORTS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
static REGISTRY: OnceLock<Mutex<HashMap<String, HleFn>>> = OnceLock::new();
static HOOKS: OnceLock<Mutex<HashMap<u64, HleFn>>> = OnceLock::new();
static VARIANTS: OnceLock<Mutex<HashMap<String, Vec<u32>>>> = OnceLock::new();
static HLE_CALL_OVERRIDES: OnceLock<Mutex<HashMap<u64, HleFn>>> = OnceLock::new();

struct Thunk {
    name: CString,
    fn_ptr: HleFn,
    leaf: bool,
}

struct ThunkTable {
    list: Vec<Thunk>,
    by_name: HashMap<String, u64>,
}

static THUNKS: OnceLock<Mutex<ThunkTable>> = OnceLock::new();

fn modules() -> &'static Mutex<Vec<AcnhLoadedModule>> {
    MODULES.get_or_init(|| Mutex::new(Vec::new()))
}

fn exports() -> &'static Mutex<HashMap<String, u64>> {
    EXPORTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn registry() -> &'static Mutex<HashMap<String, HleFn>> {
    REGISTRY.get_or_init(|| {
        let mut m: HashMap<String, HleFn> = HashMap::new();
        m.insert("nnMain".into(), hle_nn_main);
        m.insert("longjmp".into(), hle_long_jmp);
        m.insert("_longjmp".into(), hle_long_jmp);
        m.insert("__rtld_init".into(), hle_rtld_noop);
        m.insert("__rtld_fini".into(), hle_rtld_noop);
        m.insert("__rtld_mark".into(), hle_rtld_noop);
        m.insert("__process_return".into(), hle_process_return);
        Mutex::new(m)
    })
}

fn hooks() -> &'static Mutex<HashMap<u64, HleFn>> {
    HOOKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn variants() -> &'static Mutex<HashMap<String, Vec<u32>>> {
    VARIANTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn hle_call_overrides() -> &'static Mutex<HashMap<u64, HleFn>> {
    HLE_CALL_OVERRIDES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn thunks() -> &'static Mutex<ThunkTable> {
    THUNKS.get_or_init(|| {
        let cap = (layout().thunk_size as usize) / 16;
        Mutex::new(ThunkTable {
            list: Vec::with_capacity(cap),
            by_name: HashMap::new(),
        })
    })
}

thread_local! {
    static T_MISSING_NAME: Cell<*const c_char> = const { Cell::new(std::ptr::null()) };
}

// ---- Host libc string routines -----------------------------------------------------------------

extern "C-unwind" fn hle_memmove(c: *mut AcnhCpu) {
    // SAFETY: `c` is a valid guest CPU context; `x[0..3]` hold dst, src, count.
    unsafe {
        let cpu = &*c;
        let n = cpu.x[2] as usize;
        if n != 0 {
            std::ptr::copy(cpu.x[1] as *const u8, cpu.x[0] as *mut u8, n);
        }
    }
}

extern "C-unwind" fn hle_memset(c: *mut AcnhCpu) {
    // SAFETY: `c` is a valid guest CPU context; `x[0..3]` hold dst, val, count.
    unsafe {
        let cpu = &*c;
        let n = cpu.x[2] as usize;
        if n != 0 {
            std::ptr::write_bytes(cpu.x[0] as *mut u8, (cpu.x[1] & 0xFF) as u8, n);
        }
    }
}

extern "C-unwind" fn hle_memcmp(c: *mut AcnhCpu) {
    // SAFETY: `c` is a valid guest CPU context; `x[0..3]` hold a, b, count.
    unsafe {
        let cpu = &mut *c;
        let a = cpu.x[0] as *const u8;
        let b = cpu.x[1] as *const u8;
        let n = cpu.x[2] as usize;
        let mut k = 0usize;
        while k + 8 <= n {
            let x = std::ptr::read_unaligned(a.add(k) as *const u64);
            let y = std::ptr::read_unaligned(b.add(k) as *const u64);
            if x != y {
                break;
            }
            k += 8;
        }
        while k < n {
            let av = *a.add(k);
            let bv = *b.add(k);
            if av != bv {
                cpu.x[0] = ((av as i32) - (bv as i32)) as u32 as u64;
                return;
            }
            k += 1;
        }
        cpu.x[0] = 0;
    }
}

extern "C-unwind" fn hle_strlen(c: *mut AcnhCpu) {
    // SAFETY: `c` is a valid guest CPU context; `x[0]` holds a NUL-terminated string pointer.
    unsafe {
        let cpu = &mut *c;
        let s = CStr::from_ptr(cpu.x[0] as *const c_char);
        cpu.x[0] = s.to_bytes().len() as u64;
    }
}

fn libc_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| acnh_envflag::flag_or("NX_HLE_LIBC", true))
}

fn libc_lookup(name: &str) -> Option<(HleFn, bool)> {
    if !libc_on() {
        return None;
    }
    match name {
        "memcpy" | "memmove" => Some((hle_memmove, true)),
        "memset" => Some((hle_memset, true)),
        "memcmp" => Some((hle_memcmp, true)),
        "strlen" => Some((hle_strlen, true)),
        _ => None,
    }
}

fn is_leaf_fn(fn_ptr: HleFn) -> bool {
    let p = fn_ptr as *const () as usize;
    p == hle_memmove as *const () as usize
        || p == hle_memset as *const () as usize
        || p == hle_memcmp as *const () as usize
        || p == hle_strlen as *const () as usize
}

fn hle_lookup_internal(name: &str) -> Option<HleFn> {
    if let Some((fn_ptr, _)) = libc_lookup(name) {
        return Some(fn_ptr);
    }
    registry().lock_or_recover().get(name).copied()
}

extern "C-unwind" fn missing_stub(c: *mut AcnhCpu) {
    let name_ptr = T_MISSING_NAME.with(|cell| cell.get());
    let name = cstr_or_empty(name_ptr);
    // SAFETY: `c` is a valid guest CPU context.
    let lr = unsafe { (*c).x[30] };
    log_msg(&format!(
        "missing import called: {name} (lr {}) -> 0",
        describe_internal(lr)
    ));
    // SAFETY: `c` is a valid guest CPU context.
    unsafe {
        (*c).x[0] = 0;
    }
}

fn hle_address_or_internal(name: &str, fallback: HleFn) -> u64 {
    let lay = layout();
    let max_thunks = (lay.thunk_size as usize) / 16;
    let mut table = thunks().lock_or_recover();
    if let Some(&addr) = table.by_name.get(name) {
        return addr;
    }
    if table.list.len() >= max_thunks {
        drop(table);
        fatal_msg("out of HLE thunks");
    }
    let fn_opt = hle_lookup_internal(name);
    let fn_ptr = fn_opt.unwrap_or(fallback);
    let leaf = fn_opt.is_some_and(is_leaf_fn);
    let addr = lay.thunk_base + (table.list.len() as u64) * 16;
    let c_name = CString::new(name).unwrap_or_else(|_| c"?".to_owned());
    let name_ptr = c_name.as_ptr(); // the CString's buffer: it stays put when the list grows
    let idx = table.list.len();
    table.list.push(Thunk {
        name: c_name,
        fn_ptr,
        leaf,
    });
    table.by_name.insert(name.to_owned(), addr);
    publish_thunk(
        lay.thunk_base,
        max_thunks,
        idx,
        FastThunk {
            addr,
            fn_ptr,
            leaf,
            name: name_ptr,
        },
    );
    addr
}

// ---- Public `extern "C"` ABI -------------------------------------------------------------------

/// # Safety
/// `h` must be null or point to a valid `AcnhLoaderHost`.
#[no_mangle]
pub unsafe extern "C" fn acnh_loader_set_host(h: *const AcnhLoaderHost) {
    if h.is_null() {
        return;
    }
    // SAFETY: Caller passes a valid `AcnhLoaderHost` pointer.
    let val = unsafe { *h };
    *HOST
        .get_or_init(|| Mutex::new(AcnhLoaderHost::default()))
        .lock_or_recover() = val;
}

/// # Safety
/// `lay` must be null or point to a valid `AcnhLoaderLayout`.
#[no_mangle]
pub unsafe extern "C" fn acnh_loader_set_layout(lay: *const AcnhLoaderLayout) {
    if lay.is_null() {
        return;
    }
    // SAFETY: Caller passes a valid `AcnhLoaderLayout` pointer.
    let val = unsafe { *lay };
    *LAYOUT.get_or_init(|| Mutex::new(val)).lock_or_recover() = val;
}

#[no_mangle]
pub extern "C" fn acnh_loader_set_trace(on: bool) {
    TRACE.store(on, Ordering::Relaxed);
    if let Some(sync) = host().sync_trace {
        sync(on);
    }
}

#[no_mangle]
pub extern "C" fn acnh_loader_trace() -> bool {
    TRACE.load(Ordering::Relaxed)
}

#[no_mangle]
pub extern "C" fn acnh_loader_log(msg: *const c_char) {
    log_msg(cstr_or_empty(msg));
}

fn sync_log_alias_locked() {
    let (run_path, alias_path, mut alias_linked) = {
        let mut state = LOG_LOCK.lock_or_recover();
        if let Some(f) = state.file.as_mut() {
            let _ = f.flush();
        }
        if state.alias_linked || state.path.is_empty() || state.alias_path.is_empty() {
            return;
        }
        (
            PathBuf::from(&state.path),
            PathBuf::from(&state.alias_path),
            state.alias_linked,
        )
    };
    finish_run_log(&run_path, &alias_path, &mut alias_linked);
    if alias_linked {
        LOG_LOCK.lock_or_recover().alias_linked = true;
    }
}

#[no_mangle]
pub extern "C" fn acnh_loader_log_flush() {
    let _w = WRITE_LOCK.lock_or_recover();
    write_pending_locked();
    sync_log_alias_locked();
}

#[no_mangle]
pub extern "C" fn acnh_loader_log_file_path(out: *mut c_char, cap: usize) -> usize {
    let state = LOG_LOCK.lock_or_recover();
    copy_str_to_buf(&state.path, out, cap)
}

/// The run log before this one (the next older name), empty when there is none: where the last session's crash is.
#[no_mangle]
pub extern "C" fn acnh_loader_prev_log_path(out: *mut c_char, cap: usize) -> usize {
    let (run, alias) = {
        let state = LOG_LOCK.lock_or_recover();
        (state.path.clone(), state.alias_path.clone())
    };
    let alias = Path::new(&alias);
    let dir = alias
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let prev = previous_run_log(dir, log_stem(alias), Path::new(&run));
    copy_str_to_buf(
        &prev.map_or(String::new(), |p| p.to_string_lossy().into_owned()),
        out,
        cap,
    )
}

#[no_mangle]
pub extern "C" fn acnh_loader_fatal(msg: *const c_char) -> ! {
    fatal_msg(cstr_or_empty(msg));
}

#[no_mangle]
pub extern "C" fn acnh_loader_register_hle(
    name: *const c_char,
    fn_ptr: Option<extern "C-unwind" fn(*mut AcnhCpu)>,
) {
    let Some(fp) = fn_ptr else {
        return;
    };
    let s = cstr_or_empty(name);
    if !s.is_empty() {
        registry().lock_or_recover().insert(s.to_owned(), fp);
    }
}

#[no_mangle]
pub extern "C" fn acnh_loader_hle_lookup(
    name: *const c_char,
) -> Option<extern "C-unwind" fn(*mut AcnhCpu)> {
    hle_lookup_internal(cstr_or_empty(name))
}

#[no_mangle]
pub extern "C" fn acnh_loader_hle_address(name: *const c_char) -> u64 {
    hle_address_or_internal(cstr_or_empty(name), missing_stub)
}

#[no_mangle]
pub extern "C" fn acnh_loader_hle_address_or(
    name: *const c_char,
    fallback: Option<extern "C-unwind" fn(*mut AcnhCpu)>,
) -> u64 {
    hle_address_or_internal(cstr_or_empty(name), fallback.unwrap_or(missing_stub))
}

#[no_mangle]
pub extern "C" fn acnh_loader_hle_current_name() -> *const c_char {
    T_MISSING_NAME.with(|cell| cell.get())
}

#[no_mangle]
pub extern "C" fn acnh_loader_register_hook(
    offset: u64,
    fn_ptr: Option<extern "C-unwind" fn(*mut AcnhCpu)>,
) {
    if let Some(fp) = fn_ptr {
        hooks().lock_or_recover().insert(offset, fp);
    }
}

#[no_mangle]
pub extern "C-unwind" fn acnh_loader_hook(c: *mut AcnhCpu, pc: u64) {
    let off = pc.wrapping_sub(layout().module_base);
    let fn_opt = hooks().lock_or_recover().get(&off).copied();
    if let Some(fp) = fn_opt {
        fp(c);
    } else {
        static LOGGED: AtomicI32 = AtomicI32::new(0);
        if LOGGED.fetch_add(1, Ordering::Relaxed) < 8 {
            log_msg(&format!(
                "hook at {} compiled in, nothing registered for it",
                describe_internal(pc)
            ));
        }
    }
}

/// # Safety
/// `module` must be NUL-terminated and `words` must point to `count * 2` `u32` values.
#[no_mangle]
pub unsafe extern "C" fn acnh_loader_register_variant(
    module: *const c_char,
    words: *const u32,
    count: usize,
) {
    let name = cstr_or_empty(module);
    if name.is_empty() || words.is_null() || count == 0 {
        return;
    }
    // SAFETY: `words` holds `2 * count` u32s (`(offset, word)` pairs).
    let slice = unsafe { std::slice::from_raw_parts(words, count * 2) };
    variants()
        .lock_or_recover()
        .insert(name.to_owned(), slice.to_vec());
}

#[no_mangle]
pub extern "C" fn acnh_loader_variant_state() -> AcnhVariantState {
    AcnhVariantState {
        on: VARIANT_ON.load(Ordering::Relaxed),
        lo: VARIANT_LO.load(Ordering::Relaxed),
        hi: VARIANT_HI.load(Ordering::Relaxed),
    }
}

/// # Safety
/// `out` must be null or point to a writable `AcnhLoadedModule`.
#[no_mangle]
pub unsafe extern "C" fn acnh_loader_module_at(addr: u64, out: *mut AcnhLoadedModule) -> bool {
    let Some(m) = module_at_internal(addr) else {
        return false;
    };
    if !out.is_null() {
        // SAFETY: `out` is a valid writable `AcnhLoadedModule` pointer.
        unsafe {
            *out = m;
        }
    }
    true
}

#[no_mangle]
pub extern "C" fn acnh_loader_describe(addr: u64, out: *mut c_char, cap: usize) -> usize {
    copy_str_to_buf(&describe_internal(addr), out, cap)
}

#[no_mangle]
pub extern "C" fn acnh_loader_find_symbol(name: *const c_char) -> u64 {
    find_symbol_internal(cstr_or_empty(name))
}

#[no_mangle]
pub extern "C-unwind" fn acnh_loader_call(c: *mut AcnhCpu, target: u64) {
    call_internal(c, target);
}

/// # Safety
/// `c` must point to a valid `AcnhCpu`.
#[no_mangle]
pub unsafe extern "C" fn acnh_loader_trace_sp(c: *mut AcnhCpu, pc: u64) {
    // SAFETY: `c` is a valid guest CPU context.
    let (sp, x19) = unsafe { ((*c).x[31], (*c).x[19]) };
    log_msg(&format!(
        "sp {sp:x} x19 {x19:x} at {}",
        describe_internal(pc)
    ));
}

/// # Safety
/// `c` must point to a valid `AcnhCpu` and `what` must be null or NUL-terminated.
#[no_mangle]
pub unsafe extern "C" fn acnh_loader_unimpl(c: *mut AcnhCpu, pc: u64, what: *const c_char) -> ! {
    dump_regs_and_backtrace(c);
    // SAFETY: `c` is a valid guest CPU context.
    let lr = unsafe { (*c).x[30] };
    fatal_msg(&format!(
        "unimplemented instruction at {}: {} (lr {})",
        describe_internal(pc),
        cstr_or_empty(what),
        describe_internal(lr)
    ));
}

/// # Safety
/// `c` must point to a valid `AcnhCpu`.
#[no_mangle]
pub unsafe extern "C" fn acnh_loader_mrs(c: *mut AcnhCpu, sysreg: u32) -> u64 {
    match sysreg {
        0xDF02 | 0xDF01 => host().system_tick.map_or(0, |f| f()),
        0xDF00 => 19_200_000,
        0xD807 => 4,
        0xC000 => 0x411F_D071,
        0xD801 => 0x8444_C004,
        _ => {
            // SAFETY: `c` is a valid guest CPU context.
            let lr = unsafe { (*c).x[30] };
            log_msg(&format!("mrs {sysreg:#x} at lr {}", describe_internal(lr)));
            0
        }
    }
}

/// # Safety
/// `c` must point to a valid `AcnhCpu`.
#[no_mangle]
pub unsafe extern "C" fn acnh_loader_msr(c: *mut AcnhCpu, sysreg: u32, value: u64) {
    // SAFETY: `c` is a valid guest CPU context.
    let lr = unsafe { (*c).x[30] };
    log_msg(&format!(
        "msr {sysreg:#x} = {value:x} at lr {}",
        describe_internal(lr)
    ));
}

/// # Safety
/// `mods` must be null or point to `count` valid `AcnhModuleInfo` pointers, and `data_dir` must be NUL-terminated.
#[no_mangle]
pub unsafe extern "C-unwind" fn acnh_loader_load_modules(
    mods: *const *const AcnhModuleInfo,
    count: usize,
    data_dir: *const c_char,
    dynamic: bool,
) {
    let slice = if mods.is_null() || count == 0 {
        &[]
    } else {
        // SAFETY: `mods` is valid for `count` pointers.
        unsafe { std::slice::from_raw_parts(mods, count) }
    };
    load_modules_internal(slice, cstr_or_empty(data_dir), dynamic);
}

/// The message for a player built against another runtime ABI than this crate implements.
fn abi_mismatch(expected: u32) -> Option<String> {
    (expected != crate::RUNTIME_ABI_VERSION).then(|| {
        format!(
            "the player expects runtime ABI {expected} but this runtime implements {}; rebuild the player and the runtime together",
            crate::RUNTIME_ABI_VERSION
        )
    })
}

#[no_mangle]
pub extern "C-unwind" fn acnh_loader_boot(dynamic: bool, expected_abi: u32) {
    log_msg(&format!(
        "runtime: Rust ABI {}, player ABI {expected_abi}",
        crate::RUNTIME_ABI_VERSION
    ));
    if let Some(msg) = abi_mismatch(expected_abi) {
        fatal_msg(&msg);
    }
    let mut trace = acnh_envflag::flag("NX_TRACE");
    if host_setting("trace") == "1" {
        trace = true;
    }
    acnh_loader_set_trace(trace);

    let h = host();
    if let Some(mem_init) = h.memory_init {
        mem_init();
    }
    if let Some(kern_init) = h.kernel_init {
        kern_init();
    }
    let Some(main_mod) = game_module("main") else {
        fatal_msg("main module missing at boot");
    };
    let mut mods: Vec<*const AcnhModuleInfo> = vec![main_mod as *const AcnhModuleInfo];
    if let Some(sub) = game_module("subsdk0") {
        mods.push(sub as *const AcnhModuleInfo);
    }
    if let Some(sdk) = game_module("sdk") {
        mods.push(sdk as *const AcnhModuleInfo);
    }
    let analysis_dir = format!("{}/analysis", host_call_str(h.game_root));
    load_modules_internal(&mods, &analysis_dir, dynamic);

    // SAFETY: `main_mod.base` is mapped and committed after `load_modules_internal`.
    let tdata = unsafe {
        let init = dt_init_from_memory(main_mod.base);
        tdata_range_from_memory(main_mod.base, init)
    };
    if let Some((start, end)) = tdata {
        if end > start {
            if let Some(set_tls) = h.set_tls_template {
                set_tls(start, end);
            }
            log_msg(&format!("main .tdata: {} bytes", end - start));
        }
    }

    let main_thread = h.create_main_thread.map_or(0, |f| f(16 << 20));
    let c = h.current_cpu.map_or(std::ptr::null_mut(), |f| f());
    if c.is_null() {
        fatal_msg("current_cpu returned null at boot");
    }
    // SAFETY: `c` is a valid guest CPU context.
    unsafe {
        (*c).x[0] = main_thread as u64;
        (*c).x[1] = main_mod.base;
    }
    let mut start = find_symbol_internal("_ZN2nn4init5StartEmmPFvvES2_");
    if start != 0 {
        // SAFETY: `c` is a valid guest CPU context.
        unsafe {
            (*c).x[2] = hle_address_or_internal("__rtld_init", missing_stub);
            (*c).x[3] = hle_address_or_internal("__rtld_fini", missing_stub);
        }
    } else {
        start = find_symbol_internal("_ZN2nn4init5StartEmmPFvvES2_S2_");
        if start != 0 {
            // SAFETY: `c` is a valid guest CPU context.
            unsafe {
                (*c).x[2] = hle_address_or_internal("__rtld_mark", missing_stub);
                (*c).x[3] = hle_address_or_internal("__rtld_init", missing_stub);
                (*c).x[4] = hle_address_or_internal("__rtld_fini", missing_stub);
            }
        } else {
            fatal_msg("nn::init::Start not found");
        }
    }
    // SAFETY: `c` is a valid guest CPU context.
    unsafe {
        (*c).x[30] = hle_address_or_internal("__process_return", missing_stub);
    }
    log_msg(&format!(
        "entering nn::init::Start at {}",
        describe_internal(start)
    ));
    call_internal(c, start);
    log_msg("returned from nn::init::Start");
    acnh_loader_log_flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_built_for_another_abi_is_refused() {
        assert_eq!(abi_mismatch(crate::RUNTIME_ABI_VERSION), None);
        let msg = abi_mismatch(crate::RUNTIME_ABI_VERSION + 1).unwrap();
        assert!(msg.contains("runtime ABI"), "{msg}");
    }

    #[test]
    fn c_unwind_hle_fn_unwinds_through_a_loader_shaped_trampoline() {
        extern "C-unwind" fn panic_here(_: *mut AcnhCpu) {
            panic!("from an HLE function");
        }
        extern "C-unwind" fn call_shaped_like_loader(c: *mut AcnhCpu, target: u64) {
            // SAFETY: test-only: `target` is the address of `panic_here`, a `HleFn`.
            let f: HleFn = unsafe { std::mem::transmute(target) };
            f(c);
        }
        let result = std::panic::catch_unwind(|| {
            call_shaped_like_loader(std::ptr::null_mut(), panic_here as HleFn as usize as u64);
        });
        assert!(result.is_err());
    }

    #[test]
    fn libc_hle_string_routines() {
        let mut cpu = AcnhCpu::default();
        let mut buf = [0u8; 16];
        let src = b"hello\0";
        cpu.x[0] = buf.as_mut_ptr() as u64;
        cpu.x[1] = src.as_ptr() as u64;
        cpu.x[2] = 6;
        hle_memmove(&mut cpu);
        assert_eq!(&buf[..6], b"hello\0");

        cpu.x[0] = buf.as_mut_ptr() as u64;
        hle_strlen(&mut cpu);
        assert_eq!(cpu.x[0], 5);

        cpu.x[0] = buf.as_ptr() as u64;
        cpu.x[1] = c"helLo".as_ptr() as u64;
        cpu.x[2] = 5;
        hle_memcmp(&mut cpu);
        assert_eq!(cpu.x[0] as u32 as i32, (b'l' as i32) - (b'L' as i32));

        cpu.x[0] = buf.as_mut_ptr() as u64;
        cpu.x[1] = 0xAA;
        cpu.x[2] = 4;
        hle_memset(&mut cpu);
        assert_eq!(&buf[..4], &[0xAA, 0xAA, 0xAA, 0xAA]);
    }

    #[test]
    fn vtable_override_filter() {
        assert!(hle_vtable_override_name("_ZN2nn3nfp4InitEv"));
        assert!(hle_vtable_override_name("_ZN2nn3nfc4InitEv"));
        assert!(!hle_vtable_override_name("_ZN2nn3nfp6client4OpenEv"));
        assert!(!hle_vtable_override_name("_ZN2nn3nfc6client4OpenEv"));
        assert!(hle_vtable_override_name("_ZN2nn3hid6system10GetNfcInfoEv"));
        assert!(hle_vtable_override_name(
            "_ZN2nn8settings6system10GetNfcModeEv"
        ));
        assert!(!hle_vtable_override_name("_ZN2nn2fs9MountRomEv"));
    }

    #[test]
    fn mrs_known_sysregs() {
        let mut cpu = AcnhCpu::default();
        // SAFETY: `cpu` is a valid `AcnhCpu`.
        unsafe {
            assert_eq!(acnh_loader_mrs(&mut cpu, 0xDF00), 19_200_000);
            assert_eq!(acnh_loader_mrs(&mut cpu, 0xD807), 4);
            assert_eq!(acnh_loader_mrs(&mut cpu, 0xC000), 0x411F_D071);
            assert_eq!(acnh_loader_mrs(&mut cpu, 0xD801), 0x8444_C004);
        }
    }

    #[test]
    fn fast_module_lookup_finds_sorted_and_unsorted() {
        extern "C-unwind" fn fn_a(_: *mut AcnhCpu) {}
        extern "C-unwind" fn fn_b(_: *mut AcnhCpu) {}

        let entries = [
            AcnhFuncEntry {
                offset: 0x80,
                fn_ptr: Some(fn_b),
            },
            AcnhFuncEntry {
                offset: 0x10,
                fn_ptr: Some(fn_a),
            },
        ];
        let mi = AcnhModuleInfo {
            name: c"test".as_ptr(),
            base: 0x40_0000_0000,
            text: 0,
            text_size: 0x100,
            ro: 0,
            ro_size: 0,
            data: 0,
            data_size: 0,
            bss: 0,
            bss_size: 0,
            funcs: entries.as_ptr(),
            func_count: entries.len(),
            relocs: std::ptr::null(),
            reloc_count: 0,
            symbols: std::ptr::null(),
            symbol_count: 0,
            init_array: std::ptr::null(),
            init_count: 0,
            fini_array: std::ptr::null(),
            fini_count: 0,
        };
        let fm = build_fast_module(&mi);
        assert_eq!(
            fast_lookup(&fm, 0x10).map(|f| f as usize),
            Some(fn_a as *const () as usize)
        );
        assert_eq!(
            fast_lookup(&fm, 0x80).map(|f| f as usize),
            Some(fn_b as *const () as usize)
        );
        assert!(fast_lookup(&fm, 0x14).is_none());
    }

    #[test]
    fn dt_init_and_status_scan() {
        // Synthetic 4KB page: MOD0 at +0x10, .dynamic at +0x20 with DT_INIT(12)=0x100, DT_NULL(0).
        let mut page = vec![0u32; 1024];
        let base = page.as_mut_ptr() as u64;
        // MOD0 offset at +4 = 0x10
        page[1] = 0x10;
        // .dynamic offset relative to MOD0 at MOD0+4 = 0x10 (so .dynamic at +0x20)
        page[5] = 0x10;
        // .dynamic entry 0: tag = 12 (u64), val = 0x100 (u64) at +0x20 (u32 idx 8)
        page[8] = 12;
        page[10] = 0x100;
        // DT_INIT at +0x100 (u32 idx 64):
        // adrp x9, #0 (pc & !0xFFF): 0x9000_0009
        // ldr w8, [x9, #0x200]: 0xB942_0128 ((0x200/4) = 0x80 -> <<10 = 0x20000; rn=9 -> 9<<5=0x120)
        page[64] = 0x9000_0009;
        page[65] = 0xB940_0008 | (0x80 << 10) | (9 << 5);

        // SAFETY: `page` is a valid 4KB buffer.
        unsafe {
            let init = dt_init_from_memory(base);
            assert_eq!(init, base + 0x100);
            let status_addr = init_status_addr_from_memory(init);
            // adrp takes the page of its own pc (DT_INIT, at base + 0x100), and a Vec is not
            // page-aligned, so that page can be the one after base's.
            assert_eq!(status_addr, Some(((base + 0x100) & !0xFFF) + 0x200));
        }
    }

    #[test]
    fn hle_register_and_lookup_roundtrip() {
        extern "C-unwind" fn dummy(_: *mut AcnhCpu) {}
        acnh_loader_register_hle(c"test_hle_sym_61".as_ptr(), Some(dummy));
        let found = acnh_loader_hle_lookup(c"test_hle_sym_61".as_ptr());
        assert_eq!(found.map(|f| f as usize), Some(dummy as *const () as usize));
        let addr = acnh_loader_hle_address(c"test_hle_sym_61".as_ptr());
        assert_ne!(addr, 0);
        let mut desc = [0 as c_char; 128];
        let n = acnh_loader_describe(addr, desc.as_mut_ptr(), desc.len());
        // SAFETY: test-only: calls the crate's own exported function with pointers to locals that outlive the call, with the lengths we pass.
        let s = unsafe { CStr::from_ptr(desc.as_ptr()) }.to_str().unwrap();
        assert_eq!(n, s.len());
        assert_eq!(s, "hle:test_hle_sym_61");
    }

    #[test]
    fn a_thunk_call_takes_the_lock_free_path_and_keeps_its_name() {
        extern "C-unwind" fn seen_name(c: *mut AcnhCpu) {
            let name = T_MISSING_NAME.with(|cell| cell.get());
            // SAFETY: test-only: `c` is the test's own CPU; the name is the thunk table's, kept for the process.
            unsafe {
                (*c).x[0] =
                    u64::from(!name.is_null() && CStr::from_ptr(name) == c"test_hle_sym_683")
            };
        }
        acnh_loader_register_hle(c"test_hle_sym_683".as_ptr(), Some(seen_name));
        let addr = acnh_loader_hle_address(c"test_hle_sym_683".as_ptr());
        let thunk = fast_thunk(addr).expect("a made thunk is published");
        assert_eq!(thunk.addr, addr);
        assert!(!thunk.leaf);
        assert!(
            fast_thunk(addr + 4).is_none(),
            "the middle of a thunk is not one"
        );
        assert!(fast_thunk(0x1000).is_none());

        let mut cpu = AcnhCpu::default();
        call_internal(&mut cpu, addr);
        assert_eq!(
            cpu.x[0], 1,
            "the thunk ran, with its name set for missing_stub"
        );
        assert!(
            T_MISSING_NAME.with(|cell| cell.get()).is_null(),
            "the name is put back after the call"
        );
    }

    #[test]
    fn log_naming_format_and_parser() {
        assert_eq!(
            format_run_log_name("nx", 0, 42),
            "nx-19700101-000000-42.log"
        );
        // 2026-12-02T21:06:04Z
        assert_eq!(
            format_run_log_name("nx", 1_796_245_564, 1234),
            "nx-20261202-210604-1234.log"
        );
        assert_eq!(
            parse_run_log_name("nx-20261202-210604-1234.log", "nx"),
            Some(("20261202-210604", 1234))
        );
        assert_eq!(parse_run_log_name("nx.log", "nx"), None);
        assert_eq!(parse_run_log_name("nx.log.prev", "nx"), None);
        assert_eq!(
            parse_run_log_name("other-20261202-210604-1234.log", "nx"),
            None
        );
        assert_eq!(parse_run_log_name("nx-20261202-210604-.log", "nx"), None);
        assert_eq!(parse_run_log_name("nx-2026120a-210604-12.log", "nx"), None);
    }

    #[test]
    fn log_keeps_newest_five_runs() {
        let dir = tempfile::tempdir().unwrap();
        let alias = dir.path().join("nx.log");
        let base_ts = 1_796_245_500;
        let mut paths = Vec::new();
        for i in 0..7 {
            let mut opened = open_run_log_at(&alias, base_ts + i, 1000 + i as u32).unwrap();
            writeln!(opened.file, "run-{i}").unwrap();
            opened.file.flush().unwrap();
            finish_run_log(&opened.run_path, &alias, &mut opened.alias_linked);
            paths.push(opened.run_path);
        }

        for p in &paths[..2] {
            assert!(!p.exists(), "expected old log {} to be pruned", p.display());
        }
        for p in &paths[2..] {
            assert!(p.exists(), "expected recent log {} to remain", p.display());
        }
        let kept = list_run_logs_newest_first(dir.path(), "nx");
        assert_eq!(kept.len(), 5);
        assert_eq!(std::fs::read_to_string(&alias).unwrap(), "run-6\n");
    }

    #[test]
    fn log_picks_newest_by_name_not_file_time() {
        let dir = tempfile::tempdir().unwrap();
        let alias = dir.path().join("nx.log");
        let older_ts = 1_767_225_600; // 2026-01-01T00:00:00Z
        let newer_ts = 1_767_312_000; // 2026-01-02T00:00:00Z

        let older = open_run_log_at(&alias, older_ts, 100).unwrap();
        let newer = open_run_log_at(&alias, newer_ts, 200).unwrap();

        // Give the older-stamped file a much newer filesystem mtime.
        older
            .file
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
            .unwrap();
        newer
            .file
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_000))
            .unwrap();
        drop(older.file);
        drop(newer.file);

        assert_eq!(
            newest_run_log(dir.path(), "nx").as_deref(),
            Some(newer.run_path.as_path())
        );

        // Adding 4 more runs must prune `older` (oldest by name) despite its newer mtime.
        for i in 1..=4 {
            let r = open_run_log_at(&alias, newer_ts + i, 200 + i as u32).unwrap();
            drop(r.file);
        }
        assert!(!older.run_path.exists());
        assert!(newer.run_path.exists());
    }

    #[test]
    fn log_crash_and_relaunch_preserves_crash_log() {
        let dir = tempfile::tempdir().unwrap();
        let alias = dir.path().join("nx.log");

        let mut crash_run = open_run_log_at(&alias, 1_796_245_500, 101).unwrap();
        writeln!(crash_run.file, "CRASH: test fault").unwrap();
        crash_run.file.flush().unwrap();
        drop(crash_run.file); // Process crashed without clean exit.

        let mut relaunch = open_run_log_at(&alias, 1_796_245_505, 102).unwrap();
        writeln!(relaunch.file, "relaunch ok").unwrap();
        relaunch.file.flush().unwrap();
        finish_run_log(&relaunch.run_path, &alias, &mut relaunch.alias_linked);

        assert_eq!(
            std::fs::read_to_string(&crash_run.run_path).unwrap(),
            "CRASH: test fault\n"
        );
        assert_eq!(std::fs::read_to_string(&alias).unwrap(), "relaunch ok\n");
    }

    #[test]
    fn log_previous_run_is_the_next_older_name() {
        let dir = tempfile::tempdir().unwrap();
        let alias = dir.path().join("nx.log");
        let a = open_run_log_at(&alias, 1_796_245_500, 11).unwrap();
        let b = open_run_log_at(&alias, 1_796_245_510, 12).unwrap();
        assert_eq!(previous_run_log(dir.path(), "nx", &a.run_path), None);
        assert_eq!(
            previous_run_log(dir.path(), "nx", &b.run_path),
            Some(a.run_path.clone())
        );
    }

    #[test]
    fn log_prune_never_removes_own_file_when_clock_is_behind() {
        let dir = tempfile::tempdir().unwrap();
        let alias = dir.path().join("nx.log");
        for i in 0..5 {
            drop(open_run_log_at(&alias, 1_796_245_500 + i, 10 + i as u32).unwrap());
        }
        let early = open_run_log_at(&alias, 1_000_000_000, 99).unwrap();
        assert!(early.run_path.exists());
    }

    #[cfg(target_os = "windows")]
    fn exercise_overlapping_and_locked_alias(dir: &Path) {
        let alias = dir.join("nx.log");

        // 1. Two overlapping runs.
        let mut run1 = open_run_log_at(&alias, 1_796_245_600, 2001).unwrap();
        writeln!(run1.file, "run1-start").unwrap();
        run1.file.flush().unwrap();

        let mut run2 = open_run_log_at(&alias, 1_796_245_601, 2002).unwrap();
        writeln!(run2.file, "run2-only").unwrap();
        run2.file.flush().unwrap();

        writeln!(run1.file, "run1-after-overlap").unwrap();
        run1.file.flush().unwrap();
        finish_run_log(&run1.run_path, &alias, &mut run1.alias_linked);
        drop(run1.file);

        finish_run_log(&run2.run_path, &alias, &mut run2.alias_linked);
        drop(run2.file);

        assert_eq!(
            std::fs::read_to_string(&run1.run_path).unwrap(),
            "run1-start\nrun1-after-overlap\n"
        );
        assert_eq!(
            std::fs::read_to_string(&run2.run_path).unwrap(),
            "run2-only\n"
        );
        assert_eq!(std::fs::read_to_string(&alias).unwrap(), "run2-only\n");

        // 2. Locked alias (`nx.log` held open without FILE_SHARE_DELETE).
        let lock_handle = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(1 | 2)
            .open(&alias)
            .unwrap();

        let mut run3 = open_run_log_at(&alias, 1_796_245_602, 2003).unwrap();
        writeln!(run3.file, "run3-after-lock").unwrap();
        run3.file.flush().unwrap();
        finish_run_log(&run3.run_path, &alias, &mut run3.alias_linked);
        drop(run3.file);
        drop(lock_handle);

        assert_eq!(std::fs::read_to_string(&alias).unwrap(), "run2-only\n");
        assert_eq!(
            std::fs::read_to_string(&run3.run_path).unwrap(),
            "run3-after-lock\n"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn log_alias_held_open_is_not_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let alias = dir.path().join("nx.log");
        std::fs::write(&alias, "existing crash log\n").unwrap();

        let lock_handle = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(1 | 2)
            .open(&alias)
            .unwrap();

        let mut run = open_run_log_at(&alias, 1_796_245_700, 3001).unwrap();
        writeln!(run.file, "new run").unwrap();
        run.file.flush().unwrap();
        finish_run_log(&run.run_path, &alias, &mut run.alias_linked);
        drop(run.file);
        drop(lock_handle);

        assert_eq!(
            std::fs::read_to_string(&alias).unwrap(),
            "existing crash log\n"
        );
        assert_eq!(std::fs::read_to_string(&run.run_path).unwrap(), "new run\n");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn log_overlapping_runs_and_locked_alias_on_c_and_d() {
        let c_dir = tempfile::tempdir().unwrap();
        exercise_overlapping_and_locked_alias(c_dir.path());

        if Path::new("D:\\").exists() {
            if let Ok(d_dir) = tempfile::tempdir_in("D:\\") {
                exercise_overlapping_and_locked_alias(d_dir.path());
            }
        }
    }
}
