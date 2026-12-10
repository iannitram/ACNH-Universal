//! Top-level static recompilation orchestrator (`driver`).
//!
//! # Purpose & Why It Exists
//! Once an NSO module has been unpacked ([`mod@crate::load`]), analyzed for function boundaries and
//! jump tables ([`crate::analyse`]), and scanned for non-AAPCS64 callee-saved register clobbers
//! ([`crate::clobbers`]), this driver coordinates parallel C++ code generation and writes the
//! four artifacts expected by the host C++ build (`CMakeLists.txt` / `acnh_core::prepare`):
//!
//! 1. **`funcs.h`**: Forward declarations for every emitted C++ function plus the module-specific
//!    `NXB` base-offset macro (`NX_BASE + module_offset`).
//! 2. **`code_000.cpp` .. `code_NNN.cpp`**: Sharded translation units capped at roughly
//!    [`INSNS_PER_FILE`] guest instructions each (~12,000 instructions) so `clang`/`zig` can
//!    compile hundreds of thousands of functions across all host CPU cores without multi-gigabyte
//!    per-compiler memory spikes.
//! 3. **`code_variant.cpp`** *(optional)*: Functions introduced solely by a `.pchtxt` IPS-text
//!    patch (such as 60 FPS SpeedFix), paired with runtime toggleable `__v0` / `__v1` dual-body
//!    dispatchers for patched functions.
//! 4. **`table.cpp`**: The `nx::ModuleInfo` descriptor (`funcs[]`, `relocs[]`, `symbols[]`,
//!    `init_array[]`, `fini_array[]`) consumed by `acnh_runtime::loader` at game boot to wire guest
//!    virtual addresses to compiled native function pointers.

use crate::{
    analyse::{analyse, Analysis, Function},
    clobbers,
    emit::{self, CacheOptions, Emitter},
    load::{self, load, Module},
};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Instant;

/// Canonical reference guest virtual base (`0x40_0000_0000`) from which `--base` module offsets are
/// measured (`offset = opts.base - REF_BASE`).
///
/// Emitted C++ uses `NXB` (`NX_BASE + offset`) rather than baking `0x40_0000_0000` into literals so
/// platforms with tighter virtual address spaces (such as iOS's compact layout) can choose `NX_BASE`
/// dynamically at startup.
pub const REF_BASE: u64 = 0x40_0000_0000;

/// Target upper bound on guest AArch64 instructions grouped into a single `code_NNN.cpp` file.
///
/// ~12,000 instructions balances C++ header-parsing overhead against Clang's per-process peak RAM
/// (~300 MB per worker) and enables fine-grained incremental `ccache` reuse when only a few
/// functions change.
pub const INSNS_PER_FILE: usize = 12_000;

/// Pre-compiled regex matching an active `.pchtxt` patch line (`<8-hex-digit offset> <hex bytes>`).
static PCHTXT_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([0-9A-Fa-f]{8})\s+([0-9A-Fa-f]+)$").expect("valid pchtxt line regex")
});

/// Errors produced during full-module recompilation, patch parsing, or output file writing.
#[derive(Debug)]
pub enum DriverError {
    /// Failed to read or parse the input `NSO0` / `MOD0` / `.eh_frame` binary.
    Load(load::Error),
    /// Capstone initialization or C++ emitter / register-cache failure.
    Emit(emit::Error),
    /// Host filesystem error reading inputs or writing generated `.cpp`/`.h` files.
    Io(std::io::Error),
    /// Configuration, `.pchtxt` syntax, or worker panic diagnostic.
    Message(String),
}

impl fmt::Display for DriverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load(e) => write!(f, "{e}"),
            Self::Emit(e) => write!(f, "{e}"),
            Self::Io(e) => write!(f, "{e}"),
            Self::Message(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for DriverError {}

impl From<load::Error> for DriverError {
    fn from(e: load::Error) -> Self {
        Self::Load(e)
    }
}

impl From<emit::Error> for DriverError {
    fn from(e: emit::Error) -> Self {
        Self::Emit(e)
    }
}

impl From<std::io::Error> for DriverError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<fmt::Error> for DriverError {
    fn from(e: fmt::Error) -> Self {
        Self::Message(format!("formatting error: {e}"))
    }
}

/// Configuration for a [`recompile`] invocation on a single NSO module.
#[derive(Debug, Clone)]
pub struct RecompileOptions {
    /// Path to the uncompressed or LZ4-compressed Switch `NSO0` binary (`main`, `sdk`, `subsdk0`).
    pub nso: PathBuf,
    /// Destination directory where `funcs.h`, `table.cpp`, `code_NNN.cpp`, and `report.txt` land.
    pub out: PathBuf,
    /// Short C-identifier prefix for generated symbols (e.g. `"main"`, `"sdk"`, `"subsdk0"`).
    pub name: String,
    /// Guest virtual address where this module sits relative to [`REF_BASE`].
    pub base: u64,
    /// Worker thread count (`0` selects [`default_jobs`] automatically from CPU cores and RAM).
    pub jobs: usize,
    /// Optional allow-list of module-relative function start offsets to emit (for targeted testing).
    pub only: Option<BTreeSet<u64>>,
    /// Optional line-delimited hex file of guest instruction offsets where `nx_hook` callbacks fire.
    pub hooks: Option<PathBuf>,
    /// Optional IPS-text (`.pchtxt`) patch file (such as SpeedFix) compiled as a runtime-toggleable
    /// dual-body variant (`__v0` unpatched / `__v1` patched).
    pub variant: Option<PathBuf>,
}

impl Default for RecompileOptions {
    fn default() -> Self {
        Self {
            nso: PathBuf::new(),
            out: PathBuf::new(),
            name: "main".to_owned(),
            base: REF_BASE,
            jobs: 0,
            only: None,
            hooks: None,
            variant: None,
        }
    }
}

/// Telemetry and instruction-coverage summary returned by a completed [`recompile`] run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Total number of guest functions emitted across all chunks.
    pub functions: usize,
    /// Number of `code_NNN.cpp` shard files written.
    pub files: usize,
    /// Count of AArch64 instructions translated to native C++ statements.
    pub handled: usize,
    /// Count of unsupported instructions emitted as runtime `nx::unimpl(...)` traps.
    pub unhandled_total: usize,
    /// Breakdown of unhandled instruction counts keyed by mnemonic.
    pub unhandled: BTreeMap<String, usize>,
    /// Number of indirect `BR` instructions resolved to concrete `switch` jump tables.
    pub jump_tables: usize,
    /// Number of `BR` instructions left as dynamic indirect tail calls (`nx::call`).
    pub unresolved_br: usize,
}

/// Patched module state built when [`RecompileOptions::variant`] supplies a `.pchtxt` patch.
struct VariantData {
    /// Cloned module image with `.pchtxt` 32-bit words applied in place.
    module: Module,
    /// Fresh control-flow analysis over the patched module image.
    analysis: Analysis,
    /// Existing functions whose code range overlaps at least one patched word (`start -> patched fn`).
    changed: BTreeMap<u64, Function>,
    /// Brand-new functions discovered only in the patched image (emitted into `code_variant.cpp`).
    new: Vec<Function>,
    /// Raw `(module_offset, little_endian_u32_word)` patch pairs registered for runtime memory patching.
    words: Vec<(u64, u32)>,
}

/// Writes `text` to `path` only when the file does not yet exist or its contents differ.
///
/// Preserving the existing modification timestamp (`mtime`) on unchanged chunks prevents Ninja and
/// CMake from recompiling untouched `code_NNN.cpp` shards after minor re-runs.
fn write_if_changed(path: &Path, text: &str) -> std::io::Result<()> {
    if let Ok(existing) = std::fs::read_to_string(path) {
        if existing == text {
            return Ok(());
        }
    }
    std::fs::write(path, text)
}

/// Escapes an arbitrary string slice as a valid C++ double-quoted string literal.
fn cstr(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// Parses a hexadecimal `u64` with or without a leading `0x`/`0X` prefix.
pub fn parse_hex(text: &str) -> Result<u64, DriverError> {
    let text = text.trim();
    let stripped = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    u64::from_str_radix(stripped, 16)
        .map_err(|e| DriverError::Message(format!("invalid hex '{text}': {e}")))
}

/// Reads `#`-commented hex instruction offsets from a `hooks-*.txt` file (`games/acnh/`).
fn read_hooks(path: &Path) -> Result<BTreeSet<u64>, DriverError> {
    let text = std::fs::read_to_string(path)?;
    let mut hooks = BTreeSet::new();
    for line in text.lines() {
        let code = line.split('#').next().unwrap_or("").trim();
        if !code.is_empty() {
            hooks.insert(parse_hex(code)?);
        }
    }
    Ok(hooks)
}

/// Parses the optional `NX_TRACE_SP` comma-separated hex list of functions whose stack-pointer
/// mutations should emit `nx::trace_sp(...)` diagnostic calls.
fn read_trace_sp_env() -> Result<BTreeSet<u64>, DriverError> {
    let val = std::env::var("NX_TRACE_SP").unwrap_or_default();
    let mut out = BTreeSet::new();
    for part in val.split(',') {
        let part = part.trim();
        if !part.is_empty() {
            out.insert(parse_hex(part)?);
        }
    }
    Ok(out)
}

/// Byte size of the `NSO0` file header (`0x100`), subtracted from raw IPS file offsets to obtain
/// module-relative memory offsets unless `@flag offset_shift` already accounts for it.
const NSO_HEADER_SIZE: u64 = 0x100;

/// Reads a `.pchtxt` (IPSwitch text) patch file from disk and returns `(module_offset, word)` pairs
/// from its `@enabled` sections.
pub fn read_pchtxt(path: &Path) -> Result<Vec<(u64, u32)>, DriverError> {
    let text = std::fs::read_to_string(path)?;
    parse_pchtxt(&text, path)
}

/// Parses `.pchtxt` patch text into `(module_offset, little_endian_u32)` pairs.
///
/// IPSwitch offsets normally include the `0x100`-byte `NSO0` file header, whereas patches authored
/// directly against unpacked memory addresses declare `@flag offset_shift 0x100`. Adding `shift`
/// and subtracting `NSO_HEADER_SIZE` normalizes both conventions into module-relative offsets.
pub fn parse_pchtxt(text: &str, path: &Path) -> Result<Vec<(u64, u32)>, DriverError> {
    let mut enabled = false;
    let mut shift = 0u64;
    let mut words = Vec::new();

    for line in text.lines() {
        let line = line.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("@flag") {
            let mut parts = rest.split_whitespace();
            if parts.next() == Some("offset_shift") {
                let v = parts.next().unwrap_or("");
                shift = parse_hex(v.strip_prefix("0x").unwrap_or(v)).map_err(|_| {
                    DriverError::Message(format!("{}: bad offset_shift: {line}", path.display()))
                })?;
            }
        } else if line == "@enabled" {
            enabled = true;
        } else if line == "@disabled" {
            enabled = false;
        } else if line == "@stop" {
            break;
        } else if enabled {
            if let Some(caps) = PCHTXT_LINE.captures(line) {
                let off = u64::from_str_radix(&caps[1], 16)
                    .map_err(|e| DriverError::Message(format!("{}: {e}", path.display())))?;
                let hex = &caps[2];
                if hex.len() % 8 != 0 {
                    return Err(DriverError::Message(format!(
                        "{}: {line}: not whole words",
                        path.display()
                    )));
                }
                let base = off
                    .checked_add(shift)
                    .and_then(|o| o.checked_sub(NSO_HEADER_SIZE))
                    .ok_or_else(|| {
                        DriverError::Message(format!(
                            "{}: {line}: offset is inside the NSO header (add `@flag offset_shift 0x100` if it is a module offset)",
                            path.display()
                        ))
                    })?;
                for k in (0..hex.len()).step_by(8) {
                    let parse_byte = |slice: &str| {
                        u8::from_str_radix(slice, 16)
                            .map_err(|e| DriverError::Message(format!("{}: {e}", path.display())))
                    };
                    let b0 = parse_byte(&hex[k..k + 2])?;
                    let b1 = parse_byte(&hex[k + 2..k + 4])?;
                    let b2 = parse_byte(&hex[k + 4..k + 6])?;
                    let b3 = parse_byte(&hex[k + 6..k + 8])?;
                    let w = u32::from_le_bytes([b0, b1, b2, b3]);
                    words.push((base + (k / 2) as u64, w));
                }
            }
        }
    }
    Ok(words)
}

/// Applies `.pchtxt` `words` onto a clone of `m`, re-runs whole-module control-flow analysis, and
/// partitions affected functions into modified dual-body functions (`changed`) and newly created
/// code caves (`new`).
fn build_variant(
    m: &Module,
    an: &Analysis,
    words: Vec<(u64, u32)>,
    log: &mut dyn FnMut(&str),
) -> Result<VariantData, DriverError> {
    let t = Instant::now();
    let mut m2 = m.clone();
    for &(off, w) in &words {
        let idx = off as usize;
        if idx.saturating_add(4) > m2.image.len() {
            return Err(DriverError::Message(format!(
                "variant patch offset {off:#x} out of module image bounds"
            )));
        }
        m2.image[idx..idx + 4].copy_from_slice(&w.to_le_bytes());
    }
    let mut text: Vec<u64> = words
        .iter()
        .filter(|&&(off, _)| m.in_text(off))
        .map(|&(off, _)| off)
        .collect();
    let an2 = analyse(&m2, log, &text)?;
    text.sort_unstable();

    let touched = |f: &Function| {
        let k = text.partition_point(|&a| a < f.start);
        k < text.len() && text[k] < f.end
    };
    let base: BTreeSet<u64> = an.functions.iter().map(|f| f.start).collect();
    let by_start: BTreeMap<u64, &Function> = an2.functions.iter().map(|f| (f.start, f)).collect();
    let mut changed = BTreeMap::new();
    for f in &an.functions {
        if let Some(&f2) = by_start.get(&f.start) {
            if touched(f) || touched(f2) {
                changed.insert(f.start, f2.clone());
            }
        }
    }
    let new: Vec<Function> = an2
        .functions
        .iter()
        .filter(|f| !base.contains(&f.start))
        .cloned()
        .collect();
    log(&format!(
        "  variant analysis: {} functions ({:.0}s)",
        an2.functions.len(),
        t.elapsed().as_secs_f64()
    ));
    Ok(VariantData {
        module: m2,
        analysis: an2,
        changed,
        new,
        words,
    })
}

/// Emits C++ for function `f`; when `f` is modified by an active `--variant` patch, emits both
/// static `__v0` (original) and `__v1` (patched) bodies plus a lightweight runtime wrapper gated on
/// `nx_variant_on && nx_variant_ok(addr)`.
///
/// Generating both bodies into the same binary lets players toggle 60 FPS SpeedFix on and off in
/// the settings menu without recompiling the game library!
fn variant_function(
    e: &mut Emitter<'_>,
    f: &Function,
    variant: Option<&VariantData>,
    v_emitter: Option<&mut Emitter<'_>>,
) -> Result<String, DriverError> {
    let code = e.function(f)?;
    let (Some(v), Some(ve)) = (variant, v_emitter) else {
        return Ok(code);
    };
    let Some(vf) = v.changed.get(&f.start) else {
        return Ok(code);
    };
    let sym = e.function_name(f.start);
    let head = format!("void {sym}(nx::CPU& NX_RESTRICT c) {{");
    let v1 = ve.function(vf)?;
    if !code.contains(&head) || !v1.contains(&head) {
        return Err(DriverError::Message(format!(
            "--variant: no header for {sym}"
        )));
    }
    let v0_head = format!("static void {sym}__v0(nx::CPU& NX_RESTRICT c) {{");
    let v1_head = format!("static void {sym}__v1(nx::CPU& NX_RESTRICT c) {{");
    let body0 = code.replacen(&head, &v0_head, 1);
    let body1 = v1.replacen(&head, &v1_head, 1);
    Ok(format!(
        "{body0}\n\n{body1}\n\n{head}\n    if (nx_variant_on && nx_variant_ok({:#x})) {sym}__v1(c); else {sym}__v0(c);\n}}",
        f.start
    ))
}

/// Chooses a safe default worker thread count bounded by both logical CPU cores and free RAM.
pub fn default_jobs() -> usize {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    match available_memory_mb() {
        Some(avail_mb) => jobs_for(cores, avail_mb),
        None => cores.max(1),
    }
}

/// Computes how many ~300 MB emitter workers fit into `avail_mb` after reserving 1,000 MB of
/// headroom for the OS and GUI launcher, clamped to `[1, cores]`.
pub fn jobs_for(cores: usize, avail_mb: usize) -> usize {
    cores.min(avail_mb.saturating_sub(1000) / 300).max(1)
}

#[cfg(target_os = "linux")]
fn available_memory_mb() -> Option<usize> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb = meminfo
        .lines()
        .find(|l| l.starts_with("MemAvailable:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse::<usize>().ok())?;
    Some(kb / 1024)
}

/// Estimates available memory on macOS (which lacks `/proc/meminfo` `MemAvailable`) as half of
/// physical `hw.memsize`.
#[cfg(target_os = "macos")]
fn available_memory_mb() -> Option<usize> {
    let out = std::process::Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()?;
    let bytes = String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .ok()?;
    usize::try_from(bytes / (2 << 20)).ok()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn available_memory_mb() -> Option<usize> {
    None
}

/// Writes `funcs.h` containing `NXB` and forward declarations for every recompiled function so
/// cross-chunk direct calls compile without including every function body.
fn write_funcs_header(
    out_dir: &Path,
    an: &Analysis,
    prefix: &str,
    base: u64,
    variant: Option<&VariantData>,
) -> Result<(), DriverError> {
    let mut h = String::new();
    let offset = base.wrapping_sub(REF_BASE);
    writeln!(
        h,
        "#pragma once\n#include <nx/cpu.h>\n\n#undef NXB\n#define NXB (NX_BASE + {offset:#x}ull)\n"
    )?;
    for f in &an.functions {
        writeln!(h, "void {prefix}_{:08X}(nx::CPU& c);", f.start)?;
    }
    if let Some(v) = variant {
        writeln!(
            h,
            "\nextern \"C\" bool nx_variant_on;  // the runtime's NX_SPEEDFIX: the --variant bodies"
        )?;
        writeln!(
            h,
            "extern \"C\" uint64_t nx_variant_lo, nx_variant_hi;  // NX_VARIANT_RANGE: only these (bisecting)"
        )?;
        writeln!(
            h,
            "static inline bool nx_variant_ok(uint64_t a) {{ return a >= nx_variant_lo && a < nx_variant_hi; }}"
        )?;
        for f in &v.new {
            writeln!(h, "void {prefix}_{:08X}(nx::CPU& c);", f.start)?;
        }
    }
    write_if_changed(&out_dir.join("funcs.h"), &h)?;
    Ok(())
}

/// Emits `table.cpp`, defining `nx_module_<name>` (`nx::ModuleInfo`) with sorted address-to-function
/// dispatch tables, dynamic relocations, exported/imported symbols, `.init_array`/`.fini_array`, and
/// optional `.pchtxt` `VariantRegistrar` data patches.
fn write_table(
    path: &Path,
    m: &Module,
    an: &Analysis,
    name: &str,
    base: u64,
    variant: Option<&VariantData>,
) -> Result<(), DriverError> {
    let mut out = String::new();
    writeln!(out, "#include \"funcs.h\"\n#include <nx/module.h>\n")?;
    writeln!(out, "static const nx::FuncEntry funcs[] = {{")?;
    let mut entries: Vec<u64> = an.functions.iter().map(|f| f.start).collect();
    if let Some(v) = variant {
        entries.extend(v.new.iter().map(|f| f.start));
    }
    entries.sort_unstable();
    for &a in &entries {
        writeln!(out, "    {{{a:#x}, {name}_{a:08X}}},")?;
    }
    writeln!(out, "}};\n")?;

    writeln!(out, "static const nx::Reloc relocs[] = {{")?;
    for r in &m.relocs {
        writeln!(
            out,
            "    {{{:#x}, {}, {}, {}ll}},",
            r.offset, r.r#type, r.sym, r.addend
        )?;
    }
    writeln!(out, "}};\n")?;

    writeln!(out, "static const nx::Symbol symbols[] = {{")?;
    for s in &m.symbols {
        writeln!(
            out,
            "    {{{}, {:#x}, {}, {}, {}, {}}},",
            cstr(&s.name),
            s.value,
            s.size,
            s.r#type,
            s.bind,
            u8::from(s.imported())
        )?;
    }
    writeln!(out, "}};\n")?;

    // Trailing 0 sentinel guarantees non-empty C++ arrays even when init_array / fini_array are empty.
    let ia = m
        .init_array
        .iter()
        .chain(std::iter::once(&0u64))
        .map(|a| format!("{a:#x}"))
        .collect::<Vec<_>>()
        .join(", ");
    let fa = m
        .fini_array
        .iter()
        .chain(std::iter::once(&0u64))
        .map(|a| format!("{a:#x}"))
        .collect::<Vec<_>>()
        .join(", ");
    writeln!(out, "static const uint64_t init_array[] = {{{ia}}};")?;
    writeln!(out, "static const uint64_t fini_array[] = {{{fa}}};\n")?;

    let offset = base.wrapping_sub(REF_BASE);
    writeln!(out, "extern const nx::ModuleInfo nx_module_{name} = {{")?;
    writeln!(out, "    {}, NX_BASE + {offset:#x}ull,", cstr(name))?;
    writeln!(
        out,
        "    {:#x}, {:#x}, {:#x}, {:#x}, {:#x}, {:#x}, {:#x}, {:#x},",
        m.text.0, m.text.1, m.ro.0, m.ro.1, m.data.0, m.data.1, m.bss.0, m.bss.1
    )?;
    writeln!(out, "    funcs, {},", entries.len())?;
    writeln!(out, "    relocs, {},", m.relocs.len())?;
    writeln!(out, "    symbols, {},", m.symbols.len())?;
    writeln!(
        out,
        "    init_array, {}, fini_array, {},",
        m.init_array.len(),
        m.fini_array.len()
    )?;
    writeln!(out, "}};")?;

    if let Some(v) = variant {
        writeln!(out, "\n#include <nx/runtime.h>")?;
        let w = v
            .words
            .iter()
            .map(|(o, x)| format!("{o:#x}, {x:#010x}"))
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(out, "\nstatic const uint32_t variant_words[] = {{{w}}};")?;
        writeln!(
            out,
            "static nx::VariantRegistrar variant_registrar({}, variant_words, {});",
            cstr(name),
            v.words.len()
        )?;
    }

    write_if_changed(path, &out)?;
    Ok(())
}

/// Removes stale `code_NNN.cpp` files in `out` whose shard index is `>= keep`.
///
/// Build scripts glob `code_*.cpp`; if a filtered or updated re-run produces fewer shards than an
/// earlier build, leftover higher-numbered shards would otherwise cause duplicate-symbol link errors.
pub fn remove_stale_chunks(out: &Path, keep: usize) -> std::io::Result<()> {
    let Ok(entries) = std::fs::read_dir(out) else {
        return Ok(());
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(digits) = name
            .to_str()
            .and_then(|n| n.strip_prefix("code_"))
            .and_then(|n| n.strip_suffix(".cpp"))
        else {
            continue;
        };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if digits.parse::<usize>().map_or(true, |idx| idx >= keep) {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Formats diagnostic lines for any `BR` instructions whose jump-table base address could not be
/// proven constant across all control-flow paths.
fn jump_notes(an: &Analysis, name: &str) -> Vec<String> {
    let mut out = vec![format!(
        "  {} br with a jump table not fully known",
        an.jump_notes.len()
    )];
    for (&a, note) in &an.jump_notes {
        let (start, end) = an
            .function_at(a)
            .map(|f| (f.start, f.end))
            .unwrap_or((a, a));
        out.push(format!(
            "  {name}+{a:x} (function {start:x}-{end:x}): {note}"
        ));
    }
    out
}

/// Iterates inter-procedural callee-saved register clobber analysis across both the base and
/// `--variant` call graphs until fixed point so callers conservatively spill/reload any register
/// clobbered by *either* body (`__v0` or `__v1`).
fn sync_variant_clobbers(
    m: &Module,
    an: &Analysis,
    clobbers: &mut clobbers::Clobbers,
    v: &VariantData,
) {
    let mut own2: Option<clobbers::Clobbers> = None;
    loop {
        let new2 = clobbers::analyze(&v.module, &v.analysis, Some(clobbers));
        if own2.as_ref() == Some(&new2) {
            break;
        }
        *clobbers = clobbers::analyze(m, an, Some(&new2));
        own2 = Some(new2);
    }
    for (address, mask) in own2.unwrap_or_default() {
        *clobbers.entry(address).or_default() |= mask;
    }
}

/// Partitions `funcs` into `(file_index, start_idx, end_idx)` ranges of roughly [`INSNS_PER_FILE`]
/// guest instructions per generated `.cpp` file.
fn partition_chunks(funcs: &[Function]) -> Vec<(usize, usize, usize)> {
    let mut chunks: Vec<(usize, usize, usize)> = Vec::new();
    let mut first = 0usize;
    let mut n = 0usize;
    for (k, f) in funcs.iter().enumerate() {
        n += ((f.end - f.start) / 4) as usize;
        if n >= INSNS_PER_FILE || k == funcs.len() - 1 {
            chunks.push((chunks.len(), first, k + 1));
            first = k + 1;
            n = 0;
        }
    }
    chunks
}

/// Writes `report.txt` summarizing function counts, jump-table resolution notes, and unhandled
/// instruction frequencies.
fn write_report(
    out_dir: &Path,
    funcs_len: usize,
    handled: usize,
    unhandled_total: usize,
    an: &Analysis,
    notes: &[String],
    unhandled_sorted: &[(&String, &usize)],
) -> Result<(), DriverError> {
    let mut rpt = String::new();
    writeln!(
        rpt,
        "functions {funcs_len}, handled {handled}, unhandled {unhandled_total}"
    )?;
    writeln!(
        rpt,
        "jump tables {}, unresolved br (indirect tail calls) {}",
        an.jump_tables.len(),
        an.unresolved_br.len()
    )?;
    writeln!(rpt, "{}\n", notes.join("\n"))?;
    for (mn, n) in unhandled_sorted {
        writeln!(rpt, "{n:8} {mn}")?;
    }
    std::fs::write(out_dir.join("report.txt"), rpt)?;
    Ok(())
}

/// End-to-end static recompilation entrypoint: unpacks `opts.nso`, recovers functions and jump
/// tables, computes callee-saved register clobbers, emits sharded C++ files in parallel into
/// `opts.out`, and returns a coverage [`Report`].
pub fn recompile(
    opts: &RecompileOptions,
    log: &mut dyn FnMut(&str),
) -> Result<Report, DriverError> {
    let t = Instant::now();
    let m = load(&opts.nso, Some(&opts.name))?;
    let an = analyse(&m, log, &[])?;
    log(&format!(
        "analysis: {} functions, {} jump tables ({:.1}s)",
        an.functions.len(),
        an.jump_tables.len(),
        t.elapsed().as_secs_f64()
    ));

    let notes = jump_notes(&an, &opts.name);
    for line in notes.iter().take(200) {
        log(line);
    }

    std::fs::create_dir_all(&opts.out)?;
    let hooks = match &opts.hooks {
        Some(path) => {
            let h = read_hooks(path)?;
            log(&format!("  {} hooks from {}", h.len(), path.display()));
            h
        }
        None => BTreeSet::new(),
    };
    let trace_sp = read_trace_sp_env()?;
    let cache = CacheOptions::from_env();

    let variant = match &opts.variant {
        Some(path) => {
            let words = read_pchtxt(path)?;
            Some(build_variant(&m, &an, words, log)?)
        }
        None => None,
    };

    let mut clobbers = clobbers::analyze(&m, &an, None);
    if let Some(v) = variant.as_ref() {
        sync_variant_clobbers(&m, &an, &mut clobbers, v);
    }
    log(&format!(
        "  {} functions may change callee-saved registers",
        clobbers.len()
    ));
    let clobbers = Arc::new(clobbers);

    let funcs: Vec<Function> = match &opts.only {
        Some(want) => an
            .functions
            .iter()
            .filter(|f| want.contains(&f.start))
            .cloned()
            .collect(),
        None => an.functions.clone(),
    };

    write_funcs_header(&opts.out, &an, &opts.name, opts.base, variant.as_ref())?;

    let chunks = partition_chunks(&funcs);
    let jobs = if opts.jobs == 0 {
        default_jobs()
    } else {
        opts.jobs
    };
    let jobs = jobs.min(chunks.len()).max(1);
    log(&format!(
        "  emitting {} functions into {} files with {} jobs",
        funcs.len(),
        chunks.len(),
        jobs
    ));

    // Dynamic work-stealing queue via `AtomicUsize`: each worker thread owns its own `Capstone`
    // decoder instance (`Emitter`) and pulls the next chunk index until all shards are written.
    type ChunkResult = Result<(usize, BTreeMap<String, usize>, usize), DriverError>;
    let next_chunk = AtomicUsize::new(0);
    let funcs_done = AtomicUsize::new(0);
    let chunk_results: Vec<ChunkResult> = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(jobs);
        for _ in 0..jobs {
            handles.push(s.spawn(|| -> ChunkResult {
                let mut emitter = Emitter::new(&m, &an, &opts.name)?;
                emitter.options.hooks = hooks.clone();
                emitter.options.trace_sp = trace_sp.clone();
                emitter.options.cache = cache;
                emitter.clobbers = Some(Arc::clone(&clobbers));

                let mut v_emitter = match variant.as_ref() {
                    Some(v) => {
                        let mut ve = Emitter::new(&v.module, &v.analysis, &opts.name)?;
                        ve.options.hooks = hooks.clone();
                        ve.options.trace_sp = trace_sp.clone();
                        ve.options.cache = cache;
                        ve.clobbers = Some(Arc::clone(&clobbers));
                        Some(ve)
                    }
                    None => None,
                };

                let mut total_count = 0usize;
                loop {
                    let idx = next_chunk.fetch_add(1, Ordering::Relaxed);
                    if idx >= chunks.len() {
                        break;
                    }
                    let (file_idx, lo, hi) = chunks[idx];
                    let mut bodies = Vec::with_capacity(hi - lo);
                    for f in &funcs[lo..hi] {
                        bodies.push(variant_function(
                            &mut emitter,
                            f,
                            variant.as_ref(),
                            v_emitter.as_mut(),
                        )?);
                    }
                    let mut content = String::from("#include \"funcs.h\"\n\n");
                    content.push_str(&bodies.join("\n\n"));
                    content.push('\n');
                    write_if_changed(&opts.out.join(format!("code_{file_idx:03}.cpp")), &content)?;
                    total_count += hi - lo;
                    funcs_done.fetch_add(hi - lo, Ordering::Relaxed);
                }
                Ok((
                    emitter.coverage.handled,
                    emitter.coverage.unhandled,
                    total_count,
                ))
            }));
        }

        // Stream periodic progress updates every 8,000 functions while workers are running so
        // GUI/CLI preparation progress bars stay responsive on multi-minute `main` builds.
        let mut reported = 0usize;
        while handles.iter().any(|h| !h.is_finished()) {
            std::thread::sleep(std::time::Duration::from_millis(200));
            let done = funcs_done.load(Ordering::Relaxed);
            if done / 8000 != reported / 8000 {
                log(&format!(
                    "  emitted {done}/{} functions ({:.0}s)",
                    funcs.len(),
                    t.elapsed().as_secs_f64()
                ));
            }
            reported = done;
        }
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(DriverError::Message("worker thread panicked".into())))
            })
            .collect()
    });

    let mut handled = 0usize;
    let mut unhandled: BTreeMap<String, usize> = BTreeMap::new();
    for res in chunk_results {
        let (h, u, _) = res?;
        handled += h;
        for (mn, c) in u {
            *unhandled.entry(mn).or_default() += c;
        }
    }

    remove_stale_chunks(&opts.out, chunks.len())?;

    let variant_path = opts.out.join("code_variant.cpp");
    if let Some(v) = variant.as_ref() {
        let mut ve = Emitter::new(&v.module, &v.analysis, &opts.name)?;
        ve.options.hooks = hooks;
        ve.options.trace_sp = trace_sp;
        ve.options.cache = cache;
        ve.clobbers = Some(Arc::clone(&clobbers));
        let mut bodies = Vec::with_capacity(v.new.len());
        for f in &v.new {
            bodies.push(ve.function(f)?);
        }
        let mut content = String::from("#include \"funcs.h\"\n\n");
        content.push_str(&bodies.join("\n\n"));
        content.push('\n');
        write_if_changed(&variant_path, &content)?;
        log(&format!(
            "  variant: {} functions with two bodies, {} only in the patched code, {} words",
            v.changed.len(),
            v.new.len(),
            v.words.len()
        ));
    } else if variant_path.exists() {
        std::fs::remove_file(&variant_path)?;
    }

    write_table(
        &opts.out.join("table.cpp"),
        &m,
        &an,
        &opts.name,
        opts.base,
        variant.as_ref(),
    )?;

    let unhandled_total: usize = unhandled.values().sum();
    let mut unhandled_sorted: Vec<(&String, &usize)> = unhandled.iter().collect();
    unhandled_sorted.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));

    write_report(
        &opts.out,
        funcs.len(),
        handled,
        unhandled_total,
        &an,
        &notes,
        &unhandled_sorted,
    )?;

    log(&format!(
        "done: {} files, handled {}, unhandled {} ({:.0}s)",
        chunks.len(),
        handled,
        unhandled_total,
        t.elapsed().as_secs_f64()
    ));
    for (mn, n) in unhandled_sorted.iter().take(30) {
        log(&format!("  {n:7} {mn}"));
    }

    Ok(Report {
        functions: funcs.len(),
        files: chunks.len(),
        handled,
        unhandled_total,
        unhandled,
        jump_tables: an.jump_tables.len(),
        unresolved_br: an.unresolved_br.len(),
    })
}
