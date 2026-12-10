//! Intra-procedural local register-promotion pass (`regcache`).
//!
//! # Purpose & Why It Exists (The ~2.2× Performance Secret)
//! Individual instruction emitters write straightforward expressions referencing `nx::CPU& c`
//! (`c.x[0]`, `c.v[4]`, `c.zf`). However, if Clang compiled that raw output directly, **C++ pointer-
//! aliasing rules** would severely penalize guest code containing memory stores (`nx::st`): because
//! `c` lives in memory, Clang cannot prove that an arbitrary guest pointer write (`*(uint64_t*)a = v`)
//! didn't alias `&c` (even with `NX_RESTRICT`, calls and helper functions force conservative spills),
//! causing repeated memory reloads of `c.x[...]` and `c.v[...]` inside tight loops.
//!
//! `regcache` solves this by rewriting every function's emitted C++ statements in four steps:
//! 1. **Identify Touched Registers ([`Locals::new`])**: Scans the function once to declare C++ stack
//!    locals (`uint64_t x0 = c.x[0], ...;`, `nx::Flags fl_{...};`, `nx::V128 vr0 = c.v[0], ...;`)
//!    solely for the registers the function actually reads or writes.
//! 2. **Rewrite Statements ([`Locals::rewrite`])**: Replaces `c.x[n]` -> `x<n>`, `c.v[n]` -> `vr<n>`,
//!    and `c.nf/zf/cf/vf` -> `fl_.nf/...` across the function body.
//! 3. **Forward Dirty-Bit Dataflow ([`line_info`] & [`writes_at_entry`])**: Builds a line-level CFG
//!    over fall-throughs and `goto L_<ADDR>` edges and runs a fixed-point union (`u128` bitmask) to
//!    know **which locals may have been modified (`dirty`)** since the function started or since the
//!    last unconditional call synchronization.
//! 4. **Selective Spill & Fill Around Calls and Returns ([`apply_with`])**:
//!    - Before a non-pure call (`BL`, `BLR`, `SVC`) or `return;`, **only dirty locals** are written
//!      back to `c`.
//!    - After a direct call `prefix_XXXXXXXX(c);`, [`kept_after`] consults [`crate::clobbers::Clobbers`]
//!      so AAPCS64 callee-saved registers (`x19`–`x29`, `SP`, `v8`–`v15`) preserved by that callee
//!      stay live in host CPU registers without being reloaded from `c`!

use super::{Error, Result};
use crate::clobbers::{Clobbers, KEPT};
use regex::{Captures, Regex};
use std::{collections::BTreeMap, sync::LazyLock};

/// Declares a process-global `LazyLock<Regex>` compiled at first use.
macro_rules! pattern {
    ($name:ident, $pattern:literal) => {
        static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($pattern).expect("valid emitter regex"));
    };
}

pattern!(REG, r"\bc\.x\[(\d+)\]");
pattern!(WRITE, r"\bx(\d+)\s*([-+|&^]?=|\+\+|--)");
pattern!(GOTO, r"\bgoto L_([0-9A-F]+);");
pattern!(LABEL, r"^L_([0-9A-F]+):;$");
pattern!(
    CALL,
    r"((?:js_\[\w+\]\.)?[A-Za-z_][\w:]*)(<[^<>()]*>)?\(c([,)])"
);
pattern!(FLAG, r"\bc\.([nzcv]f)\b");
pattern!(
    FLAG_HELPER,
    r"\b(nx::(?:subs|adds|logic)(?:32|64)|nx::set_nzcv|nx::get_nzcv|nx::fcmpe?)(<[^<>()]*>)?\(c([,)])"
);
pattern!(
    FLAG_WRITE,
    r"\bnx::(?:subs|adds|logic)(?:32|64)\(fl_|\bnx::set_nzcv\(fl_|\bnx::fcmpe?(?:<[^<>()]*>)?\(fl_|\bfl_\.[nzcv]f\s*="
);
pattern!(VREG, r"\bc\.v\[(\d+)\]");
pattern!(
    VWRITE,
    r"\bvr(\d+)(?:\.\w+\[[^\]]*\])?\s*([-+*/|&^]?=|\+\+|--)|memcpy\(&vr(\d+)\b"
);
pattern!(RETURN, r"\breturn;");
pattern!(DIRECT, r"^[A-Za-z_][\w:]*_([0-9A-Fa-f]{8,})$");

/// Marker statement emitted inside `catch (const nx::LongJmp&)` blocks; after restoring `c` from a
/// `setjmp` buffer, all cached C++ locals must be refilled from `c`.
const RESTORE: &str = "js_[jr_].restore(c);";
/// Bit position of `NZCV` flags inside the 128-bit dirty-register bitmask (`0..=31` are `x0`–`x31`).
const FLAGS: u32 = 32;
/// Base bit position of `vr0`..`vr31` inside the 128-bit dirty-register bitmask (`33..=64`).
const VECTOR_BASE: u32 = 33;
/// Base bit position of `v0`..`v31` inside [`crate::clobbers::Clobbers`] `u64` masks (`32..=63`).
const CLOBBER_V: u32 = 32;

/// Runtime helper calls that take `c` (or `fl_`) as their first argument *without* invoking guest
/// code or mutating cached GP/SIMD registers—exempted from full call spill/fill synchronization.
const PURE: &[&str] = &[
    "nx::subs32",
    "nx::subs64",
    "nx::adds32",
    "nx::adds64",
    "nx::logic32",
    "nx::logic64",
    "nx::set_nzcv",
    "nx::get_nzcv",
    "nx::clrex",
    "nx::ldxr",
    "nx::stxr",
    "nx::ldxp",
    "nx::stxp",
    "nx::fcmp",
    "nx::fcmpe",
    "nx::mrs",
    "nx::msr",
];

/// Controls which guest register banks are promoted to C++ stack locals (configurable via
/// `NX_REGCACHE`, `NX_REGCACHE_REGS`, `NX_REGCACHE_FLAGS`, and `NX_REGCACHE_V` for bisecting).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheOptions {
    /// Master switch (`NX_REGCACHE`, default `true`).
    pub enabled: bool,
    /// 32-bit enable mask for `x0`–`x30` and `SP` (bit `31`, `NX_REGCACHE_REGS`).
    pub general: u32,
    /// Promote `NZCV` condition flags into a local `nx::Flags fl_` (`NX_REGCACHE_FLAGS`).
    pub flags: bool,
    /// Promote 128-bit SIMD/FP registers into local `nx::V128 vrN` (`NX_REGCACHE_V`).
    pub vectors: bool,
}

impl Default for CacheOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            general: u32::MAX,
            flags: true,
            vectors: true,
        }
    }
}

impl CacheOptions {
    /// Reads register-cache diagnostic overrides from process environment variables.
    pub fn from_env() -> Self {
        let mut options = Self::default();
        if let Ok(list) = std::env::var("NX_REGCACHE_REGS") {
            if list != "all" {
                options.general = list
                    .split(',')
                    .filter_map(|part| part.trim().parse::<u32>().ok())
                    .filter(|&r| r < 32)
                    .fold(0, |mask, r| mask | (1 << r));
            }
        }
        options.enabled = acnh_envflag::flag_or("NX_REGCACHE", true);
        options.flags = acnh_envflag::flag_or("NX_REGCACHE_FLAGS", true);
        options.vectors = acnh_envflag::flag_or("NX_REGCACHE_V", true);
        options
    }
}

/// Parses capture group `group` as a valid register number `0..32`.
fn index(cap: &Captures<'_>, group: usize) -> Option<u32> {
    cap.get(group)?.as_str().parse().ok().filter(|&n| n < 32)
}

/// Strips the trailing ` // mnemonic operands` comment from an emitted C++ line so regex matching
/// only inspects executable C++ tokens.
fn code(line: &str) -> &str {
    line.split_once(" // ").map_or(line, |(code, _)| code)
}

/// Returns `true` when `stmt` unconditionally transfers control away (no fall-through to line `k + 1`).
fn terminal(stmt: &str) -> bool {
    let stmt = stmt.trim();
    stmt.starts_with("goto ")
        || stmt == "return;"
        || stmt.starts_with("throw")
        || (stmt.starts_with('{') && stmt.ends_with("return; }") && !stmt.starts_with("{ if"))
        || (stmt.starts_with("switch (") && stmt.contains("default: nx::call"))
        || stmt.starts_with("nx::unimpl(")
}

/// Finds the byte offset immediately after `foo(c, ...);` starting at `paren` (`(`), returning
/// `None` if the call is nested inside a larger expression rather than a standalone statement.
fn call_end(line: &str, paren: usize) -> Option<usize> {
    let mut depth = 0;
    let mut quoted = false;
    for (index, byte) in line.bytes().enumerate().skip(paren) {
        match byte {
            b'"' => quoted = !quoted,
            b'(' if !quoted => depth += 1,
            b')' if !quoted => {
                depth -= 1;
                if depth == 0 {
                    return (line.as_bytes().get(index + 1) == Some(&b';')).then_some(index + 2);
                }
            }
            _ => {}
        }
    }
    None
}

/// Ordered side effect occurring at a character offset within a single emitted C++ line.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Action {
    /// Non-pure call ending at byte offset `usize` that requires spilling dirty locals beforehand
    /// and refilling clobbered locals afterwards.
    Sync(usize),
    /// Assignment mutating dirty-bit index `u32` (`0..32` GP, `32` flags, `33..65` SIMD).
    Write(u32),
}

/// Per-line control-flow and register-mutation metadata used by [`writes_at_entry`].
#[derive(Default)]
struct Line {
    /// Left-to-right ordered `(start_byte_offset, Action)` events on this line.
    actions: Vec<(usize, Action)>,
    /// `true` if the line starts with `if` or `switch` (so a `Sync` inside one branch does *not*
    /// guarantee dirty bits were cleared along the untaken path!).
    conditional: bool,
    /// Indices of lines reachable immediately after this line (fall-through and/or `goto` targets).
    successors: Vec<usize>,
}

/// Parses rewritten function lines into a lightweight line-level CFG ([`Line`]), guarding expensive
/// regex searches behind fast substring checks (`contains("nx::")`, `contains("vr")`, etc.).
fn line_info(lines: &[String]) -> Result<Vec<Line>> {
    let labels: BTreeMap<_, _> = lines
        .iter()
        .enumerate()
        .filter_map(|(k, line)| {
            line.starts_with("L_")
                .then_some(())
                .and_then(|()| LABEL.captures(line.trim()))
                .and_then(|m| Some((m.get(1)?.as_str(), k)))
        })
        .collect();
    lines
        .iter()
        .enumerate()
        .map(|(k, line)| {
            let next = (k + 1 < lines.len()).then_some(k + 1);
            if k == 0 || line.contains(RESTORE) {
                return Ok(Line {
                    successors: next.into_iter().collect(),
                    ..Line::default()
                });
            }
            let stmt = code(line);
            let mut actions = Vec::new();
            for m in WRITE.captures_iter(stmt) {
                let whole = m.get(0).expect("regex match");
                // Guard against `x0 == ...` equality comparisons where `=` follows immediately.
                if !stmt[whole.end()..].starts_with('=') {
                    actions.extend(index(&m, 1).map(|n| (whole.start(), Action::Write(n))));
                }
            }
            let flag_write = if stmt.contains("nx::") || stmt.contains("fl_") {
                Some(FLAG_WRITE.find_iter(stmt))
            } else {
                None
            };
            for m in flag_write.into_iter().flatten() {
                if !stmt[m.end()..].starts_with('=') {
                    actions.push((m.start(), Action::Write(FLAGS)));
                }
            }
            let vwrite = if stmt.contains("vr") {
                Some(VWRITE.captures_iter(stmt))
            } else {
                None
            };
            for m in vwrite.into_iter().flatten() {
                let whole = m.get(0).expect("regex match");
                if !stmt[whole.end()..].starts_with('=') {
                    actions.extend(
                        index(&m, 1)
                            .or_else(|| index(&m, 3))
                            .map(|n| (whole.start(), Action::Write(VECTOR_BASE + n))),
                    );
                }
            }
            let mut past = 0;
            let calls = if stmt.contains("(c") {
                Some(CALL.captures_iter(stmt))
            } else {
                None
            };
            for m in calls.into_iter().flatten() {
                let whole = m.get(0).expect("regex match");
                let before = stmt[..whole.start()].chars().next_back();
                if whole.start() < past
                    || PURE.contains(&&m[1])
                    || before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '>'))
                {
                    continue;
                }
                let paren = m
                    .get(2)
                    .map_or_else(|| m.get(1).expect("name").end(), |part| part.end());
                let end = call_end(stmt, paren).ok_or_else(|| {
                    Error::Cache(format!(
                        "regcache: call inside an expression: {}",
                        stmt.trim()
                    ))
                })?;
                actions.push((whole.start(), Action::Sync(end)));
                past = end;
            }
            actions.sort_unstable();
            let leading = stmt.trim_start();
            let conditional = leading.starts_with("if ")
                || leading.starts_with("if(")
                || leading.starts_with("switch");
            let mut successors: Vec<_> = if stmt.contains("goto") {
                GOTO.captures_iter(stmt)
                    .filter_map(|m| labels.get(&m[1]).copied())
                    .collect()
            } else {
                Vec::new()
            };
            if !terminal(stmt) {
                successors.extend(next);
            }
            Ok(Line {
                actions,
                conditional,
                successors,
            })
        })
        .collect()
}

/// Computes the fixed-point `u128` set of potentially dirty locals at the *entry* of every line in
/// `info`, handling backward loop edges (`goto L_...`) so loop-modified registers are properly
/// spilled if a call or `return` occurs on a subsequent iteration.
fn writes_at_entry(info: &[Line]) -> Vec<u128> {
    let mut dirty = vec![0u128; info.len()];
    loop {
        let mut changed = false;
        for (k, line) in info.iter().enumerate() {
            let mut outgoing = dirty[k];
            for &(_, action) in &line.actions {
                match action {
                    Action::Write(reg) => outgoing |= 1 << reg,
                    Action::Sync(_) if !line.conditional => outgoing = 0,
                    Action::Sync(_) => {}
                }
            }
            for &successor in &line.successors {
                let after = dirty[successor] | outgoing;
                changed |= after != dirty[successor];
                dirty[successor] = after;
            }
        }
        if !changed {
            return dirty;
        }
    }
}

/// Set of guest registers promoted to C++ local variables inside a single function.
struct Locals {
    general: Vec<u32>,
    vectors: Vec<u32>,
    flags: bool,
}

impl Locals {
    /// Collects all general registers (`c.x[n]`), SIMD registers (`c.v[n]`), and `NZCV` flags
    /// referenced anywhere in `lines`, intersected with `options`.
    fn new(lines: &[String], options: &CacheOptions) -> Self {
        let use_mask = |pattern: &Regex| {
            lines
                .iter()
                .filter(|line| line.contains("c.x[") || line.contains("c.v["))
                .flat_map(|line| pattern.captures_iter(line))
                .filter_map(|cap| index(&cap, 1))
                .fold(0u32, |mask, n| mask | (1 << n))
        };
        let general = use_mask(&REG) & options.general;
        let vectors = if options.vectors { use_mask(&VREG) } else { 0 };
        let used = |mask: u32| (0..32).filter(|&n| mask & (1 << n) != 0).collect();
        Self {
            general: used(general),
            vectors: used(vectors),
            flags: options.flags
                && lines
                    .iter()
                    .any(|line| FLAG.is_match(line) || FLAG_HELPER.is_match(line)),
        }
    }

    /// Rewrites `c.x[n]`, `c.v[n]`, `c.nf/zf/cf/vf`, and `nx::adds/subs/logic/fcmp(c, ...)` on a
    /// single line to reference the corresponding C++ local variables (`x<n>`, `vr<n>`, `fl_`).
    fn rewrite(&self, line: &str) -> String {
        if line.contains(RESTORE) {
            return line.to_owned();
        }
        let line = if line.contains("c.x[") {
            REG.replace_all(line, |cap: &Captures<'_>| {
                if index(cap, 1).is_some_and(|n| self.general.contains(&n)) {
                    format!("x{}", &cap[1])
                } else {
                    cap[0].to_owned()
                }
            })
        } else {
            line.into()
        };
        let line = if self.vectors.is_empty() || !line.contains("c.v[") {
            line
        } else {
            VREG.replace_all(&line, "vr$1").into_owned().into()
        };
        if !self.flags {
            return line.into_owned();
        }
        let line = if line.contains("c.") {
            FLAG.replace_all(&line, "fl_.$1").into_owned().into()
        } else {
            line
        };
        if !line.contains("nx::") {
            return line.into_owned();
        }
        FLAG_HELPER
            .replace_all(&line, |cap: &Captures<'_>| {
                let templates = cap.get(2).map_or("", |m| m.as_str());
                format!("{}{templates}(fl_{}", &cap[1], &cap[3])
            })
            .into_owned()
    }

    /// Pushes local C++ variable declarations (`uint64_t x0 = c.x[0], ...;`, `nx::Flags fl_`,
    /// `nx::V128 vr0 = c.v[0], ...;`) at the top of the function body.
    fn declarations(&self, out: &mut Vec<String>) {
        if !self.general.is_empty() {
            let init: Vec<_> = self
                .general
                .iter()
                .map(|n| format!("x{n} = c.x[{n}]"))
                .collect();
            out.push(format!("    uint64_t {};", init.join(", ")));
        }
        if self.flags {
            out.push("    nx::Flags fl_{c.nf, c.zf, c.cf, c.vf};".to_owned());
        }
        if !self.vectors.is_empty() {
            let init: Vec<_> = self
                .vectors
                .iter()
                .map(|n| format!("vr{n} = c.v[{n}]"))
                .collect();
            out.push(format!("    nx::V128 {};", init.join(", ")));
        }
    }

    /// Emits C++ assignments reloading locals from `c` after a call or `longjmp` restore, skipping
    /// any register whose bit is set in `kept` (proven unmodified by the callee).
    ///
    /// Note that `fl_` (`NZCV` flags) is *always* reloaded after calls because outlined compiler
    /// helpers sometimes end with `cmp; ret` for their caller to branch on!
    fn fill(&self, kept: Option<u64>) -> String {
        let mut out = String::new();
        for n in &self.general {
            if kept.is_none_or(|mask| mask & (1 << n) == 0) {
                out.push_str(&format!(" x{n} = c.x[{n}];"));
            }
        }
        for n in &self.vectors {
            if kept.is_none_or(|mask| mask & (1 << (CLOBBER_V + n)) == 0) {
                out.push_str(&format!(" vr{n} = c.v[{n}];"));
            }
        }
        if self.flags {
            out.push_str(" fl_ = {c.nf, c.zf, c.cf, c.vf};");
        }
        out
    }

    /// Emits C++ assignments flushing every local marked in `dirty` back into `c` before a call or
    /// function return.
    fn spill(&self, dirty: u128) -> String {
        let mut out = String::new();
        for n in &self.general {
            if dirty & (1 << n) != 0 {
                out.push_str(&format!("c.x[{n}] = x{n}; "));
            }
        }
        for n in &self.vectors {
            if dirty & (1 << (VECTOR_BASE + n)) != 0 {
                out.push_str(&format!("c.v[{n}] = vr{n}; "));
            }
        }
        if self.flags && dirty & (1 << FLAGS) != 0 {
            out.push_str("c.nf = fl_.nf; c.zf = fl_.zf; c.cf = fl_.cf; c.vf = fl_.vf; ");
        }
        out
    }
}

/// Determines which [`KEPT`] registers remain unchanged across `call`:
/// - Dynamic calls through `nx::call(...)` follow standard AAPCS64 (`Some(KEPT)`).
/// - Direct calls `<prefix>_<HEX_ADDR>(c)` preserve `KEPT & !clobbers[addr]` when inter-procedural
///   clobber analysis is available (`None` reloads everything when unanalyzed).
/// - Host helpers like `nx::svc`, `nx_hook`, or `js_[k].save` return `None` so all locals reload.
fn kept_after(call: &str, clobbers: Option<&Clobbers>) -> Option<u64> {
    let name = CALL.captures(call)?.get(1)?.as_str();
    if name == "nx::call" {
        return Some(KEPT);
    }
    let address = DIRECT.captures(name)?;
    let address = u64::from_str_radix(address.get(1)?.as_str(), 16).ok()?;
    clobbers.map(|map| KEPT & !map.get(&address).copied().unwrap_or(0))
}

#[cfg(test)]
pub(super) fn apply(lines: &[String], options: &CacheOptions) -> Result<Vec<String>> {
    apply_with(lines, options, None)
}

/// Applies local register promotion and call/return spill-fill synchronization to `lines`.
pub(super) fn apply_with(
    lines: &[String],
    options: &CacheOptions,
    clobbers: Option<&Clobbers>,
) -> Result<Vec<String>> {
    if !options.enabled {
        return Ok(lines.to_vec());
    }
    let locals = Locals::new(lines, options);
    if locals.general.is_empty() && locals.vectors.is_empty() && !locals.flags {
        return Ok(lines.to_vec());
    }
    let lines: Vec<_> = lines.iter().map(|line| locals.rewrite(line)).collect();
    let info = line_info(&lines)?;
    let dirty = writes_at_entry(&info);
    let mut out = Vec::new();
    for (k, line) in lines.into_iter().enumerate() {
        if k == 0 {
            out.push(line);
            locals.declarations(&mut out);
        } else if line.contains(RESTORE) {
            out.push(line + &locals.fill(None));
        } else {
            let stmt = code(&line);
            let comment = &line[stmt.len()..];
            let mut synced = String::new();
            let mut at = 0;
            let mut dirty = dirty[k];
            for &(start, action) in &info[k].actions {
                match action {
                    Action::Write(n) => dirty |= 1 << n,
                    Action::Sync(end) => {
                        let call = &stmt[start..end];
                        synced.push_str(&stmt[at..start]);
                        synced.push_str(&format!(
                            "{{ {}{}{} }}",
                            locals.spill(dirty),
                            call,
                            locals.fill(kept_after(call, clobbers))
                        ));
                        at = end;
                        if !info[k].conditional {
                            dirty = 0;
                        }
                    }
                }
            }
            synced.push_str(&stmt[at..]);
            if synced.contains("return;") {
                let replacement = format!("{{ {}return; }}", locals.spill(dirty));
                synced = RETURN
                    .replace_all(&synced, replacement.as_str())
                    .into_owned();
            }
            synced.push_str(comment);
            out.push(synced);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{apply, apply_with, CacheOptions};
    use std::collections::BTreeMap;

    const SPILL: &str = "c.nf = fl_.nf; c.zf = fl_.zf; c.cf = fl_.cf; c.vf = fl_.vf; ";
    const FILL: &str = "fl_ = {c.nf, c.zf, c.cf, c.vf};";

    fn cached(lines: &[&str]) -> Vec<String> {
        let lines: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
        apply(&lines, &CacheOptions::default()).expect("cache apply")
    }

    #[test]
    fn flags_are_stored_before_a_call_and_reread_after_it() {
        // An outlined callee may end with a compare (`cmp; ret`) its caller branches on, so the flags live across
        // the call (upstream ecb13ef).
        let out = cached(&[
            "void t(nx::CPU& c) {",
            "    nx::subs64(c, c.x[19], c.x[0]);",
            "    t_00000018(c);",
            "    return;",
            "}",
        ]);
        let call = out
            .iter()
            .find(|line| line.contains("t_00000018(c);"))
            .expect("the call line");
        let (before, after) = call.split_once("t_00000018(c);").expect("the call");
        assert!(
            before.contains(SPILL),
            "flags are stored before the call: {call}"
        );
        assert!(
            after.contains(FILL),
            "flags are read again after the call: {call}"
        );
    }

    #[test]
    fn flags_are_stored_before_a_return() {
        let out = cached(&[
            "void t(nx::CPU& c) {",
            "    nx::subs64(c, c.x[19], c.x[0]);",
            "    return;",
            "}",
        ]);
        let ret = out
            .iter()
            .find(|line| line.contains("return;"))
            .expect("the return line");
        assert!(
            ret.contains(&format!("{SPILL}return;")),
            "flags are stored before the return: {ret}"
        );
    }

    #[test]
    fn a_register_is_kept_when_the_callee_does_not_change_it() {
        let mut clobbers = BTreeMap::new();
        clobbers.insert(0x18, 1u64 << 19); // changes x19
        clobbers.insert(0x20, 1u64 << 20); // changes only x20
        let lines: Vec<String> = [
            "void t(nx::CPU& c) {",
            "    c.x[19] = c.x[0];",
            "    t_00000018(c);",
            "    t_00000020(c);",
            "    return;",
            "}",
        ]
        .iter()
        .map(|line| (*line).to_owned())
        .collect();
        let out =
            apply_with(&lines, &CacheOptions::default(), Some(&clobbers)).expect("cache apply");
        let after = |name: &str| {
            let call = out
                .iter()
                .find(|line| line.contains(name))
                .expect("the call line");
            call.split_once(&format!("{name}(c);"))
                .expect("the call")
                .1
                .to_owned()
        };
        assert!(
            after("t_00000018").contains("x19 = c.x[19];"),
            "x19 is reloaded after the callee that changes it"
        );
        let kept = after("t_00000020");
        assert!(
            !kept.contains("x19 = c.x[19];"),
            "x19 is kept after a callee that only changes x20: {kept}"
        );
        assert!(
            kept.contains("x0 = c.x[0];"),
            "the caller-saved x0 is still reloaded: {kept}"
        );
    }

    #[test]
    fn vector_registers_use_their_own_bits_of_the_mask() {
        let mut clobbers = BTreeMap::new();
        clobbers.insert(0x18, 1u64 << 40); // changes v8
        clobbers.insert(0x20, 1u64 << 41); // changes only v9
        let lines: Vec<String> = [
            "void t(nx::CPU& c) {",
            "    c.v[8] = c.v[7];",
            "    t_00000018(c);",
            "    t_00000020(c);",
            "    return;",
            "}",
        ]
        .iter()
        .map(|line| (*line).to_owned())
        .collect();
        let out =
            apply_with(&lines, &CacheOptions::default(), Some(&clobbers)).expect("cache apply");
        let after = |name: &str| {
            let call = out
                .iter()
                .find(|line| line.contains(name))
                .expect("the call line");
            call.split_once(&format!("{name}(c);"))
                .expect("the call")
                .1
                .to_owned()
        };
        assert!(after("t_00000018").contains("vr8 = c.v[8];"));
        let kept = after("t_00000020");
        assert!(!kept.contains("vr8 = c.v[8];"), "v8 is kept: {kept}");
        assert!(kept.contains("vr7 = c.v[7];"), "v7 is reloaded: {kept}");
    }
}
