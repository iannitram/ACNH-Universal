//! The pure x86-64 level rule: the level a game build's `cpu.txt` names, this CPU's level,
//! and the upstream wording for a build above it. The preparation (`build.rs`), the player
//! (`crates/runtime/src/loader/modules.rs`) and the launcher (`app/`) include this same file,
//! so no crate needs a dependency on another for it. Ported from upstream's
//! `runtime/src/library_level.h` and `runtime/src/x86_level.h` (`5e42bb6`, `bb18f27`,
//! `a5993f9`, `a150deb`; MIT).

// Each crate that includes this file uses a part of it (the player no detection test seam, an
// ARM host no feature table): no warning for the rest, on any OS.
#![allow(dead_code)]

use std::path::Path;

/// Not an x86-64 CPU (ARM: the levels do not apply).
pub const NOT_X86: u8 = 0;
/// Below x86-64-v2.
pub const V1: u8 = 1;
/// x86-64-v2 (SSE4.2, POPCNT, ...): what `cpu.txt` names `x86-64-v2`.
pub const V2: u8 = 2;
/// x86-64-v3 (AVX2, FMA, BMI1/2, ...).
pub const V3: u8 = 3;

/// The level `text` (the contents of `cpu.txt`) names: x86-64-v2 only where it is exactly
/// that after one trailing newline, x86-64-v3 otherwise. A file cut short (`x86-64`), empty,
/// unreadable or of another level is taken for x86-64-v3, the one that asks more of the CPU
/// (`bb18f27`): it is never read as a lower level.
pub fn library_level(text: &str) -> u8 {
    let text = text.strip_suffix('\n').unwrap_or(text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    if text == "x86-64-v2" {
        V2
    } else {
        V3
    }
}

/// "x86-64" for 1, "x86-64-v2" for 2, "x86-64-v3" for 3, "" for the others.
pub fn level_name(level: u8) -> &'static str {
    match level {
        V1 => "x86-64",
        V2 => "x86-64-v2",
        V3 => "x86-64-v3",
        _ => "",
    }
}

/// Whether `text` (the contents of `rev.txt`) is `<revision> x86-64-v2`, the revision digits
/// only, one space, the level, one trailing newline (`a5993f9`).
pub fn rev_says_v2(text: &str) -> bool {
    let text = text.strip_suffix('\n').unwrap_or(text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    let digits = text.find(|c: char| !c.is_ascii_digit());
    matches!(digits, Some(n) if n > 0 && &text[n..] == " x86-64-v2")
}

/// The level a folder's files name: x86-64-v2 only where `cpu.txt` and `rev.txt` both say it
/// (`a5993f9`: an older ACNH Universal builds x86-64-v3 over a v2 library and leaves `cpu.txt`,
/// but writes `rev.txt` with the revision alone); a folder without them is x86-64-v3 (every
/// build before the levels).
pub fn read_level(folder: &Path) -> u8 {
    let read = |name: &str| std::fs::read_to_string(folder.join(name)).unwrap_or_default();
    if library_level(&read("cpu.txt")) == V2 && rev_says_v2(&read("rev.txt")) {
        V2
    } else {
        V3
    }
}

/// The first feature of `level` this CPU lacks (`AVX2`, `SSE4.2`, ...), `None` when it has
/// them all or `level` is below x86-64-v2. Reads the CPU through `std`.
pub fn missing(level: u8) -> Option<&'static str> {
    #[cfg(target_arch = "x86_64")]
    {
        if level >= V3 {
            for (feature, name) in [
                ("avx", "AVX"),
                ("fma", "FMA"),
                ("f16c", "F16C"),
                ("movbe", "MOVBE"),
                ("avx2", "AVX2"),
                ("bmi1", "BMI1"),
                ("bmi2", "BMI2"),
                ("lzcnt", "LZCNT"),
            ] {
                if !detected(feature) {
                    return Some(name);
                }
            }
        }
        if level >= V2 {
            for (feature, name) in [
                ("sse3", "SSE3"),
                ("ssse3", "SSSE3"),
                ("sse4.1", "SSE4.1"),
                ("sse4.2", "SSE4.2"),
                ("popcnt", "POPCNT"),
                ("cmpxchg16b", "CMPXCHG16B"),
            ] {
                if !detected(feature) {
                    return Some(name);
                }
            }
        }
        None
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = level;
        None
    }
}

#[cfg(target_arch = "x86_64")]
fn detected(feature: &str) -> bool {
    match feature {
        "avx" => is_x86_feature_detected!("avx"),
        "fma" => is_x86_feature_detected!("fma"),
        "f16c" => is_x86_feature_detected!("f16c"),
        "movbe" => is_x86_feature_detected!("movbe"),
        "avx2" => is_x86_feature_detected!("avx2"),
        "bmi1" => is_x86_feature_detected!("bmi1"),
        "bmi2" => is_x86_feature_detected!("bmi2"),
        "lzcnt" => is_x86_feature_detected!("lzcnt"),
        "sse3" => is_x86_feature_detected!("sse3"),
        "ssse3" => is_x86_feature_detected!("ssse3"),
        "sse4.1" => is_x86_feature_detected!("sse4.1"),
        "sse4.2" => is_x86_feature_detected!("sse4.2"),
        "popcnt" => is_x86_feature_detected!("popcnt"),
        "cmpxchg16b" => is_x86_feature_detected!("cmpxchg16b"),
        _ => false,
    }
}

/// This CPU's level (`V1`, `V2` or `V3`), or `NOT_X86`. Detected once.
pub fn host_level() -> u8 {
    #[cfg(target_arch = "x86_64")]
    {
        static LEVEL: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
        *LEVEL.get_or_init(|| detect_level(missing(V3).is_none(), missing(V2).is_none()))
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        NOT_X86
    }
}

/// The level two answers to "does this CPU have every v3/v2 feature" name; the seam tests
/// use instead of reading the CPU.
pub fn detect_level(has_v3: bool, has_v2: bool) -> u8 {
    if has_v3 && has_v2 {
        V3
    } else if has_v2 {
        V2
    } else {
        V1
    }
}

/// The upstream wording for a build above the CPU's level: `cpu: the library is built for
/// x86-64-v3, this processor lacks AVX2`; `None` when the build runs here (or on ARM).
pub fn level_problem(folder: &Path, host: u8) -> Option<String> {
    let level = read_level(folder);
    if host == NOT_X86 || level <= host {
        return None;
    }
    let lack = missing(level).unwrap_or_else(|| level_name(level));
    Some(format!(
        "cpu: the library is built for {}, this processor lacks {}",
        level_name(level),
        lack
    ))
}
