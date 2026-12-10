//! Horizon `rtld` module loader, dynamic linker, `DT_INIT` / `.init_array` static constructor
//! runner, and `nnMain` boot sequence (`runtime/src/loader.cpp`, `runtime/src/main.cpp`).
//!
//! # Four-Phase Boot Pipeline
//!
//! When the player boots ACNH (`acnh_loader_boot`), guest code reaches `nnMain` through four
//! distinct stages implemented in this module:
//!
//! 1. **SpeedFix Variant Resolution (`resolve_variant_config`)**:
//!    Checks `NX_SPEEDFIX` against the registered dual-emission `variants()` table. When enabled,
//!    selects 60 FPS recompiled instruction variants and `.rodata`/`.data` word patches; if the
//!    recompiled library lacks `main` variants, gracefully falls back to 30 FPS
//!    (`NX_PRESENT_INTERVAL=2`).
//! 2. **Segment Commit & Export Collection (`load_single_module`)**:
//!    For each NSO module (`rtld`, `main`, `subsdk0`, `sdk`), commits `[base, base + bss_end)` in
//!    the 39-bit guest address space, loads `<data_dir>/<module>.bin`, applies SpeedFix word
//!    patches, marks `.text` (`R-X`), `.rodata` (`R--`), and `.data`/`.bss` (`RW-`) in `vm_set`,
//!    registers the module in `FAST_DISPATCH` (`CALL_CACHE`), and collects global exported
//!    symbols.
//! 3. **AArch64 Dynamic Relocation & HLE Interception (`apply_module_relocations`)**:
//!    Walks every module's `AcnhReloc` table (`R_AARCH64_RELATIVE`, `GLOB_DAT`, `JUMP_SLOT`,
//!    `ABS64`). Imported or function symbols with a registered `NX_HLE` host replacement resolve
//!    first to a synthetic 16-byte HLE thunk address (`thunk_base + idx * 16`); remaining symbols
//!    bind across loaded modules or to `missing_stub`.
//! 4. **Static Initializers & `nnMain` (`hle_nn_main`, `init_module`)**:
//!    Intercepts `rtld`'s jump into `nnMain` so C++ static constructors (`DT_INIT` followed by
//!    `.init_array`) execute in dependency order (`sdk -> subsdk0 -> main`) while preserving
//!    callee-saved registers (`x19..x31`), then transfers control to the game's real `nnMain`.

use super::*;
use crate::sync::LockExt;

// ---- Environment & Symbol Helpers --------------------------------------------------------------

pub(super) fn put_env(name: &str, value: &str) {
    // Also updates the C++ runtime's `getenv` on Windows (`NX_PRESENT_INTERVAL=2` here).
    crate::env::set(name, value);
}

pub(super) fn find_symbol_internal(name: &str) -> u64 {
    exports().lock_or_recover().get(name).copied().unwrap_or(0)
}

// ---- Phase 1: Variant & Call-Cache Configuration -----------------------------------------------

struct VariantLoadConfig {
    variant_on: bool,
    variant_lo: u64,
    variant_hi: u64,
    variant_code: bool,
    words_on: bool,
    cache_on: bool,
}

/// Resolves `NX_SPEEDFIX`, `NX_VARIANT_RANGE`, `NX_VARIANT_CODE`, `NX_VARIANT_WORDS`, and
/// `NX_CALL_CACHE` environment flags prior to mapping guest NSO images.
fn resolve_variant_config() -> VariantLoadConfig {
    let mut variant_on = acnh_envflag::flag("NX_SPEEDFIX");
    let has_main_variant = variants().lock_or_recover().contains_key("main");
    if variant_on && !has_main_variant {
        log_msg("loader: frame rate 60 asked, but this game's code has no SpeedFix: 30 fps");
        variant_on = false;
        put_env("NX_SPEEDFIX", "0");
        put_env("NX_PRESENT_INTERVAL", "2");
        if let Ok(m) = std::env::var("NX_MODS") {
            let kept: Vec<&str> = m
                .split(',')
                .filter(|one| !one.is_empty() && *one != "speedfix60")
                .collect();
            put_env("NX_MODS", &kept.join(","));
        }
    }
    let mut variant_lo = 0u64;
    let mut variant_hi = u64::MAX;
    if let Ok(r) = std::env::var("NX_VARIANT_RANGE") {
        if let Some((a, b)) = r.split_once('-') {
            if let (Ok(lo), Ok(hi)) = (u64::from_str_radix(a, 16), u64::from_str_radix(b, 16)) {
                variant_lo = lo;
                variant_hi = hi;
            }
        }
    }
    VariantLoadConfig {
        variant_on,
        variant_lo,
        variant_hi,
        variant_code: acnh_envflag::flag_or("NX_VARIANT_CODE", true),
        words_on: acnh_envflag::flag_or("NX_VARIANT_WORDS", true),
        cache_on: acnh_envflag::flag_or("NX_CALL_CACHE", true),
    }
}

// ---- Phase 2: Per-Module Image Loading & Fast-Dispatch Registration ----------------------------

/// Updates `FAST_DISPATCH` and flushes the 64K-entry lock-free `CALL_CACHE` after mapping `mi`.
fn register_fast_dispatch_module(mi: &AcnhModuleInfo, dynamic: bool, cache_on: bool) {
    let mut fd = FAST_DISPATCH.lock_or_recover();
    if dynamic && fd.anchor == 0 && mi.func_count > 0 && !mi.funcs.is_null() {
        // SAFETY: `mi.funcs` is non-null and has `mi.func_count >= 1` entries.
        let first = unsafe { (*mi.funcs).fn_ptr };
        if let Some(fp) = first {
            fd.anchor = fp as usize;
            CALL_ANCHOR.store(fd.anchor as u64, Ordering::Relaxed);
        }
    } else if !dynamic && fd.anchor == 0 {
        fd.anchor = default_call_anchor as *const () as usize;
        CALL_ANCHOR.store(fd.anchor as u64, Ordering::Relaxed);
    }
    if fd.count < K_MAX_FAST_MODULES {
        let idx = fd.count;
        fd.modules[idx] = Some(build_fast_module(mi));
        fd.count += 1;
    }
    let mut lo = u64::MAX;
    let mut hi = 0u64;
    for m in fd.modules.iter().take(fd.count).flatten() {
        lo = lo.min(m.base);
        hi = hi.max(m.base + m.text_size);
    }
    fd.cache_span = 0;
    CACHE_SPAN.store(0, Ordering::Relaxed);
    if cache_on && hi >= lo && (hi - lo) < (1u64 << 34) {
        fd.cache_base = lo;
        fd.cache_span = hi - lo;
        CACHE_BASE.store(lo, Ordering::Relaxed);
        CACHE_SPAN.store(hi - lo, Ordering::Relaxed);
    }
    for e in &CALL_CACHE {
        e.store(0, Ordering::Relaxed);
    }
}

/// Commits guest memory for `mi`, reads `<data_dir>/<name>.bin`, applies SpeedFix word patches,
/// updates VM permissions and `FAST_DISPATCH`, and exports global symbols.
fn load_single_module(
    mi_ptr: *const AcnhModuleInfo,
    mi: &AcnhModuleInfo,
    h: &AcnhLoaderHost,
    data_dir: &str,
    dynamic: bool,
    cfg: &mut VariantLoadConfig,
) {
    let mod_name = cstr_or_empty(mi.name);
    let image = mi.data + mi.data_size;
    let size = (mi.bss + mi.bss_size + 0xFFF) & !0xFFF;
    if let Some(commit) = h.commit {
        if !commit(mi.base, size) {
            fatal_msg(&format!("cannot commit module {mod_name}"));
        }
    }
    let path = format!("{data_dir}/{mod_name}.bin");
    let mut f = match File::open(&path) {
        Ok(f) => f,
        Err(_) => fatal_msg(&format!("missing {path} (run Prepare again)")),
    };
    let have = f.metadata().map(|m| m.len()).unwrap_or(0);
    if have != image {
        fatal_msg(&format!(
            "{path} is from another version of the game than its recompiled code ({have:x} bytes, expected {image:x}): the game folder mixes two versions. Prepare the game again into a new, empty folder, then copy your user folder (the save) into it."
        ));
    }
    // SAFETY: `mi.base..mi.base + image` was just committed for read/write above.
    let dst = unsafe { std::slice::from_raw_parts_mut(mi.base as *mut u8, image as usize) };
    if f.read_exact(dst).is_err() {
        fatal_msg(&format!("{path}: expected {image:x} bytes"));
    }
    if let Some(words) = variants().lock_or_recover().get(mod_name).cloned() {
        let count = words.len() / 2;
        if cfg.variant_on && cfg.words_on {
            for &[off, word] in words.as_chunks::<2>().0 {
                // SAFETY: `mi.base + off` is within the committed module image.
                unsafe {
                    std::ptr::write_unaligned((mi.base + off as u64) as *mut u32, word);
                }
            }
        }
        log_msg(&format!(
            "loader: {mod_name}: variant {} ({count} words)",
            if cfg.variant_on { "on" } else { "off" }
        ));
    }
    if !cfg.variant_code {
        cfg.variant_on = false;
    }
    if let Some(vm_set) = h.vm_set {
        vm_set(mi.base + mi.text, mi.text_size, K_MEM_CODE, 5);
        vm_set(mi.base + mi.ro, mi.ro_size, K_MEM_CODE, 1);
        vm_set(mi.base + mi.data, size - mi.data, K_MEM_CODE_DATA, 3);
    }

    modules().lock_or_recover().push(AcnhLoadedModule {
        info: mi_ptr,
        base: mi.base,
        size,
    });

    register_fast_dispatch_module(mi, dynamic, cfg.cache_on);

    let syms = if mi.symbols.is_null() || mi.symbol_count == 0 {
        &[]
    } else {
        // SAFETY: `mi.symbols` is valid for `mi.symbol_count` entries.
        unsafe { std::slice::from_raw_parts(mi.symbols, mi.symbol_count) }
    };
    {
        let mut exp = exports().lock_or_recover();
        for s in syms {
            if s.imported != 0 || s.bind == 0 {
                continue;
            }
            let sname = cstr_or_empty(s.name);
            if sname.is_empty() {
                continue;
            }
            exp.entry(sname.to_owned()).or_insert(mi.base + s.value);
        }
    }
    log_msg(&format!(
        "loaded {mod_name} at {:x} ({} functions, {} relocs)",
        mi.base, mi.func_count, mi.reloc_count
    ));
}

// ---- Phase 3: AArch64 Dynamic Relocation & HLE Binding -----------------------------------------

/// Applies all AArch64 dynamic relocations for `lm`, returning `(hle_bound, cross_linked, missing)`.
fn apply_module_relocations(lm: &AcnhLoadedModule) -> (usize, usize, usize) {
    let mut hle = 0usize;
    let mut linked = 0usize;
    let mut missing = 0usize;

    // SAFETY: `lm.info` points to static `AcnhModuleInfo`.
    let mi = unsafe { &*lm.info };
    let mod_name = cstr_or_empty(mi.name);
    let relocs = if mi.relocs.is_null() || mi.reloc_count == 0 {
        &[]
    } else {
        // SAFETY: `mi.relocs` is valid for `mi.reloc_count` entries.
        unsafe { std::slice::from_raw_parts(mi.relocs, mi.reloc_count) }
    };
    let syms = if mi.symbols.is_null() || mi.symbol_count == 0 {
        &[]
    } else {
        // SAFETY: `mi.symbols` is valid for `mi.symbol_count` entries.
        unsafe { std::slice::from_raw_parts(mi.symbols, mi.symbol_count) }
    };

    for r in relocs {
        let slot = (lm.base + r.offset) as *mut u64;
        if r.reloc_type == R_AARCH64_RELATIVE {
            // SAFETY: `slot` is inside committed module memory.
            unsafe {
                *slot = lm.base.wrapping_add(r.addend as u64);
            }
            continue;
        }
        if r.reloc_type != R_AARCH64_GLOB_DAT
            && r.reloc_type != R_AARCH64_JUMP_SLOT
            && r.reloc_type != R_AARCH64_ABS64
        {
            log_msg(&format!(
                "{mod_name}: relocation type {} at {:x} not handled",
                r.reloc_type, r.offset
            ));
            continue;
        }
        let s = &syms[r.sym as usize];
        let sname = cstr_or_empty(s.name);
        let mut target = 0u64;
        if (s.sym_type == 2 || s.imported != 0) && hle_lookup_internal(sname).is_some() {
            target = hle_address_or_internal(sname, missing_stub);
            hle += 1;
        }
        if target == 0 {
            target = find_symbol_internal(sname);
            if target != 0 {
                linked += 1;
            }
        }
        if target == 0 && s.imported == 0 {
            target = lm.base + s.value;
        }
        if target == 0 {
            if s.sym_type == 2 || s.sym_type == 0 {
                target = hle_address_or_internal(sname, missing_stub);
            }
            missing += 1;
        }
        // SAFETY: `slot` is inside committed module memory.
        unsafe {
            *slot = target.wrapping_add(r.addend as u64);
        }
    }

    (hle, linked, missing)
}

/// Loads all guest NSO modules in `mods`, registers their symbols and fast-dispatch tables, and
/// links relocations against cross-module exports and `NX_HLE` overrides.
pub(super) fn load_modules_internal(mods: &[*const AcnhModuleInfo], data_dir: &str, dynamic: bool) {
    let mut cfg = resolve_variant_config();
    let h = host();

    for &mi_ptr in mods {
        if mi_ptr.is_null() {
            continue;
        }
        // SAFETY: `mi_ptr` points to static `AcnhModuleInfo`.
        let mi = unsafe { &*mi_ptr };
        load_single_module(mi_ptr, mi, &h, data_dir, dynamic, &mut cfg);
    }

    VARIANT_ON.store(cfg.variant_on, Ordering::Relaxed);
    VARIANT_LO.store(cfg.variant_lo, Ordering::Relaxed);
    VARIANT_HI.store(cfg.variant_hi, Ordering::Relaxed);
    if let Some(sync) = h.sync_variant {
        sync(cfg.variant_on, cfg.variant_lo, cfg.variant_hi);
    }

    let mut hle = 0usize;
    let mut linked = 0usize;
    let mut missing = 0usize;
    let loaded = modules().lock_or_recover().clone();
    for lm in &loaded {
        let (h_cnt, l_cnt, m_cnt) = apply_module_relocations(lm);
        hle += h_cnt;
        linked += l_cnt;
        missing += m_cnt;
    }
    log_msg(&format!(
        "linked: {hle} to HLE, {linked} across modules, {missing} unresolved"
    ));
    if dynamic {
        if let Some(set_var) = h.game_set_variant {
            set_var(cfg.variant_on, cfg.variant_lo, cfg.variant_hi);
        }
    }
    register_hle_call_overrides();
}

// ---- Phase 4: Module Initializers & Boot (`main.cpp`) ------------------------------------------

/// Reads `DT_INIT` (`d_tag == 12`) from a module's `MOD0` + `.dynamic` table, falling back to
/// `base + 0x30` when no `DT_INIT` entry is present.
///
/// # Safety
/// `base..base + 0x1000` (and the `MOD0` / `.dynamic` offsets) must be readable guest memory.
pub unsafe fn dt_init_from_memory(base: u64) -> u64 {
    let mod0 = base + (std::ptr::read_unaligned((base + 4) as *const u32) as u64);
    let dyn_off = std::ptr::read_unaligned((mod0 + 4) as *const i32) as i64;
    let mut p = mod0.wrapping_add(dyn_off as u64);
    loop {
        let tag = std::ptr::read_unaligned(p as *const i64);
        if tag == 0 {
            break;
        }
        if tag == 12 {
            return base + std::ptr::read_unaligned((p + 8) as *const u64);
        }
        p += 16;
    }
    base + 0x30
}

/// Scans `DT_INIT` machine words for `adrp xN, page` ... `ldr w8, [xN, #off]` to locate the
/// module's one-time initialization guard word (`status == 1` once `DT_INIT` ran).
///
/// # Safety
/// `init..init + 0x40` must be readable guest memory.
pub unsafe fn init_status_addr_from_memory(init: u64) -> Option<u64> {
    let mut page = [0u64; 32];
    let mut pc = init;
    while pc < init + 0x40 {
        let w = std::ptr::read_unaligned(pc as *const u32);
        if (w & 0x9F00_0000) == 0x9000_0000 {
            let immlo = ((w >> 29) & 3) as i64;
            let immhi = ((w >> 5) & 0x7FFFF) as i64;
            let imm = ((immhi << 2) | immlo) << 43 >> 31;
            page[(w & 31) as usize] = (pc & !0xFFF).wrapping_add(imm as u64);
        } else if (w & 0xFFC0_001F) == 0xB940_0008 {
            let rn = ((w >> 5) & 31) as usize;
            if page[rn] != 0 {
                let off = (((w >> 10) & 0xFFF) as u64) * 4;
                return Some(page[rn] + off);
            }
        }
        pc += 4;
    }
    None
}

/// Scans `DT_INIT` GOT loads (`adrp` + `ldr xT, [xN, #off]`) for `.tdata` template bounds (GOT
/// slots 13 and 14) used to seed new guest thread TLS blocks.
///
/// # Safety
/// `init..init + 0x100` and the referenced GOT slots must be readable guest memory.
pub unsafe fn tdata_range_from_memory(base: u64, init: u64) -> Option<(u64, u64)> {
    let mut page = [0u64; 32];
    let mut lo = u64::MAX;
    let mut hi = 0u64;
    let mut pc = init;
    while pc < init + 0x100 {
        let w = std::ptr::read_unaligned(pc as *const u32);
        if (w & 0x9F00_0000) == 0x9000_0000 {
            let immlo = ((w >> 29) & 3) as i64;
            let immhi = ((w >> 5) & 0x7FFFF) as i64;
            let imm = ((immhi << 2) | immlo) << 43 >> 31;
            page[(w & 31) as usize] = (pc & !0xFFF).wrapping_add(imm as u64);
        } else if (w & 0xFFC0_0000) == 0xF940_0000 {
            let rn = ((w >> 5) & 31) as usize;
            if page[rn] != 0 {
                let slot = page[rn] + (((w >> 10) & 0xFFF) as u64) * 8;
                lo = lo.min(slot);
                hi = hi.max(slot);
            }
        }
        pc += 4;
    }
    if hi < lo || (hi - lo) / 8 + 1 < 15 {
        return None;
    }
    let start = std::ptr::read_unaligned((lo + 13 * 8) as *const u64);
    let end = std::ptr::read_unaligned((lo + 14 * 8) as *const u64);
    if start <= end && end - start <= 0x1000 && start >= base && end <= base + 0x1000_0000 {
        Some((start, end))
    } else {
        None
    }
}

/// Invokes a guest initializer at `target` while saving and restoring callee-saved registers
/// `x19..x30` plus `SP` (`x31`).
pub(super) fn call_preserving(c: *mut AcnhCpu, target: u64) {
    // SAFETY: `c` is a valid guest CPU context.
    unsafe {
        let saved: [u64; 13] = std::array::from_fn(|i| (*c).x[19 + i]);
        call_internal(c, target);
        for (i, val) in saved.into_iter().enumerate() {
            (*c).x[19 + i] = val;
        }
    }
}

/// Runs `DT_INIT` and every `.init_array` C++ static constructor for `m`.
pub(super) fn init_module(c: *mut AcnhCpu, m: &AcnhModuleInfo) {
    // SAFETY: `m.base` is a mapped guest module.
    let init = unsafe { dt_init_from_memory(m.base) };
    call_preserving(c, init);
    // SAFETY: `init` is in the mapped guest module.
    let Some(status_addr) = (unsafe { init_status_addr_from_memory(init) }) else {
        fatal_msg(&format!(
            "{}: DT_INIT does not load its init status as expected",
            cstr_or_empty(m.name)
        ));
    };
    // SAFETY: `status_addr` points to the module's init status word in guest memory.
    let status = unsafe { std::ptr::read_unaligned(status_addr as *const u32) };
    if status == 1 && !m.init_array.is_null() {
        // SAFETY: `m.init_array` is valid for `m.init_count` entries.
        let arr = unsafe { std::slice::from_raw_parts(m.init_array, m.init_count) };
        for &off in arr {
            call_preserving(c, m.base + off);
        }
    }
    log_msg(&format!(
        "{} constructors: {}",
        cstr_or_empty(m.name),
        if status == 1 { m.init_count } else { 0 }
    ));
}

pub(super) fn game_module(name: &str) -> Option<&'static AcnhModuleInfo> {
    let cb = host().game_module?;
    let c_name = CString::new(name).ok()?;
    let ptr = cb(c_name.as_ptr());
    if ptr.is_null() {
        None
    } else {
        // SAFETY: `ptr` points to static `AcnhModuleInfo`.
        Some(unsafe { &*ptr })
    }
}

/// HLE hook on `nnMain`: executes static constructors across `sdk`, `subsdk0`, and `main`, runs
/// `host().after_init`, and jumps into `main`'s real `nnMain`.
pub(super) extern "C-unwind" fn hle_nn_main(c: *mut AcnhCpu) {
    if let Some(sdk) = game_module("sdk") {
        init_module(c, sdk);
    }
    if let Some(sub) = game_module("subsdk0") {
        init_module(c, sub);
    }
    let Some(main_mod) = game_module("main") else {
        fatal_msg("main module missing in nnMain");
    };
    init_module(c, main_mod);
    if let Some(cb) = host().after_init {
        cb();
    }
    log_msg("entering nnMain");
    let mut real = 0u64;
    if !main_mod.symbols.is_null() && main_mod.symbol_count > 0 {
        // SAFETY: `main_mod.symbols` is valid for `main_mod.symbol_count` entries.
        let syms = unsafe { std::slice::from_raw_parts(main_mod.symbols, main_mod.symbol_count) };
        for s in syms {
            if s.imported == 0 && cstr_or_empty(s.name) == "nnMain" {
                real = main_mod.base + s.value;
            }
        }
    }
    call_internal(c, real);
}

pub(super) extern "C-unwind" fn hle_long_jmp(c: *mut AcnhCpu) {
    // SAFETY: `c` is a valid guest CPU context.
    let (buf, val) = unsafe { ((*c).x[0], ((*c).x[1] as u32) as u64) };
    if let Some(cb) = host().game_longjmp {
        cb(buf, val);
    }
    fatal_msg("longjmp handler missing");
}

pub(super) extern "C-unwind" fn hle_rtld_noop(_: *mut AcnhCpu) {}

pub(super) extern "C-unwind" fn hle_process_return(_: *mut AcnhCpu) {
    log_msg("nn::init::Start returned");
    if let Some(cb) = host().exit_process {
        cb(0);
    }
    std::process::exit(0);
}
