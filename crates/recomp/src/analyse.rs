//! Whole-module control-flow discovery: function boundaries, PLT stubs, and jump tables.
//!
//! # Purpose & Why It Exists
//! Before C++ can be emitted, the recompiler must partition `.text` into discrete functions and
//! know every intra-function branch target. Because compilers employ tail calls (`B` to another
//! function), shared function epilogues ("shared tails"), and compressed `.rodata` jump tables
//! (`BR xN`), discovering functions and discovering jump tables are mutually dependent:
//!
//! 1. **Seed Collection**: Gathers known function entrypoints from DWARF `.eh_frame` FDEs
//!    ([`crate::ehframe`]), 4-instruction PLT trampolines, exported `.dynsym` names,
//!    `.init_array`/`.fini_array`, `R_AARCH64_RELATIVE` pointer relocations into `.text`, `BL` call
//!    targets, and `ADR` code pointers.
//! 2. **Inner Fixed-Point (`fixpoint`)**: Computes `[start, end)` ranges for every current entry,
//!    resolves straightforward linear jump tables (`jump_table`), and promotes any branch or
//!    jump-table target that lands *outside* its caller's `[start, end)` range into a brand-new
//!    function entry (handling tail calls and outlined cold blocks) until no new entries appear.
//! 3. **Outer Reaching-Definitions Loop (`more_targets`)**: Runs the multi-path abstract
//!    interpreter in [`crate::jumptables`] to solve complex `BR` tables whose base register is
//!    loaded along multiple branches or loops, feeding any newly uncovered cross-function targets
//!    back into `fixpoint` until global convergence.
//!
//! Instructions are decoded lazily on demand via [`Insns`] (backed by [`crate::decode`]) rather than
//! stored in a huge `HashMap`, keeping peak memory low even on multi-megabyte `.text` segments.

use crate::decode::{decode, Insn};
use crate::ehframe::{self, Fde};
use crate::jumptables;
use crate::load::{
    self, Error, Module, R_AARCH64_GLOB_DAT, R_AARCH64_JUMP_SLOT, R_AARCH64_RELATIVE,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Zero-allocation view over a module's `.text` segment as an `address -> Insn` map.
pub struct Insns<'a> {
    m: &'a Module,
    /// Module-relative byte offset where `.text` begins.
    t0: u64,
    /// Number of 4-byte AArch64 instruction words inside `.text`.
    n: u64,
}

impl<'a> Insns<'a> {
    /// Wraps `m`'s `.text` segment for on-demand 4-byte-aligned instruction decoding.
    pub fn new(m: &'a Module) -> Self {
        Insns {
            m,
            t0: m.text.0,
            n: m.text.1 / 4,
        }
    }

    /// Decodes the instruction at 4-byte-aligned `.text` address `a`, or `None` if out of range
    /// or in reserved/unallocated encoding space.
    pub fn get(&self, a: u64) -> Option<Insn> {
        if a < self.t0 || a & 3 != 0 || (a - self.t0) >> 2 >= self.n {
            return None;
        }
        let at = a as usize;
        if at.checked_add(4)? > self.m.image.len() {
            return None;
        }
        decode(self.m.u32(a), a)
    }

    /// Returns `true` when `a` lies inside `.text` and decodes to a valid AArch64 instruction.
    pub fn contains(&self, a: u64) -> bool {
        self.get(a).is_some()
    }

    /// Iterates over every valid `(address, Insn)` pair in `.text` in ascending address order.
    pub fn items(&self) -> impl Iterator<Item = (u64, Insn)> + '_ {
        (0..self.n).filter_map(move |i| {
            let a = self.t0 + 4 * i;
            self.get(a).map(|x| (a, x))
        })
    }
}

/// Discovered guest function span `[start, end)` ready for C++ emission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    /// Module-relative entry address (4-byte aligned).
    pub start: u64,
    /// Exclusive end address (`start < end`). Note that multiple `Function` entries may share the
    /// same `end` when secondary entrypoints jump into a shared FDE tail.
    pub end: u64,
    /// `true` if `start` and `end` came directly from a DWARF `.eh_frame` FDE record.
    pub fde: bool,
    /// Exported `.dynsym` symbol name if one exists at `start`, or empty for internal functions.
    pub name: String,
}

/// Complete whole-module control-flow and symbol-resolution results consumed by [`crate::emit`]
/// and [`crate::clobbers`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Analysis {
    /// All discovered functions, sorted strictly by ascending [`Function::start`].
    pub functions: Vec<Function>,
    /// PLT trampoline start address -> imported symbol name (or `"got_<addr>"` fallback).
    pub plt: BTreeMap<u64, String>,
    /// GOT slot address -> external imported symbol name.
    pub got_imports: BTreeMap<u64, String>,
    /// GOT slot address -> intra-module defined symbol name.
    pub got_local: BTreeMap<u64, String>,
    /// PLT trampoline start address -> intra-module defined symbol name.
    pub plt_local: BTreeMap<u64, String>,
    /// `BR` instruction address -> sorted, deduplicated target addresses from resolved jump tables.
    pub jump_tables: BTreeMap<u64, Vec<u64>>,
    /// `BR` instruction address -> conservative candidate targets `[anchor, anchor + span)` when
    /// the table's `.rodata` base pointer could not be proven constant on all paths. Filtered to
    /// the enclosing function's `[start, end)` at emission time and never promoted to new functions.
    pub jump_windows: BTreeMap<u64, Vec<u64>>,
    /// Function address -> defined `.dynsym` symbol name.
    pub names: BTreeMap<u64, String>,
    /// `BR` addresses that are neither PLT jumps nor resolved jump tables (e.g. indirect tail calls
    /// through function pointers or C++ vtables).
    pub unresolved_br: Vec<u64>,
    /// `BR` address -> human-readable warning recorded in `report.txt` whenever a jump table was
    /// only partially bounded or unresolved.
    pub jump_notes: BTreeMap<u64, String>,
}

impl Analysis {
    /// Binary-searches `self.functions` for a function whose `[start, end)` span contains `addr`.
    pub fn function_at(&self, addr: u64) -> Option<&Function> {
        let i = self.functions.partition_point(|f| f.start <= addr);
        let f = self.functions.get(i.checked_sub(1)?)?;
        (addr < f.end).then_some(f)
    }

    /// Returns the sorted union of concrete jump-table targets and intra-function window targets
    /// reachable from the `BR` at `a` when emitting function `f`.
    pub fn br_targets(&self, f: &Function, a: u64) -> Vec<u64> {
        let mut out = self.jump_tables.get(&a).cloned().unwrap_or_default();
        if let Some(window) = self.jump_windows.get(&a) {
            out.extend(
                window
                    .iter()
                    .copied()
                    .filter(|&t| f.start <= t && t < f.end),
            );
            out.sort_unstable();
            out.dedup();
        }
        out
    }
}

/// Runs whole-module function and jump-table discovery over `m`.
///
/// `patched` lists instruction addresses overwritten by an optional `--variant` `.pchtxt` patch:
/// if a patch appends instructions immediately past a function's original FDE end (into padding
/// bytes before the next entry), the FDE end bound is extended so the patched instructions remain
/// part of the function.
pub fn analyse(m: &Module, log: &mut dyn FnMut(&str), patched: &[u64]) -> Result<Analysis, Error> {
    let insns = Insns::new(m);
    let (t0, tn) = m.text;
    let text_end = t0.saturating_add(tn);
    let mut an = Analysis {
        got_imports: load::plt_imports(m),
        ..Analysis::default()
    };
    for r in &m.relocs {
        if matches!(r.r#type, R_AARCH64_JUMP_SLOT | R_AARCH64_GLOB_DAT) && r.sym != 0 {
            if let Some(s) = m.symbols.get(r.sym as usize) {
                if !s.imported() {
                    an.got_local.insert(r.offset, s.name.clone());
                }
            }
        }
    }
    for s in &m.symbols {
        if !s.name.is_empty() && !s.imported() && m.in_text(s.value) {
            an.names.insert(s.value, s.name.clone());
        }
    }

    // Match standard AArch64 16-byte PLT stubs:
    //   a + 0:  adrp x16, <got_page>
    //   a + 4:  ldr  x17, [x16, #got_off]
    //   a + 8:  add  x16, x16, #got_off
    //   a + 12: br   x17
    for (a, ins) in insns.items() {
        if let Insn::Adrp { rd: 16, page } = ins {
            if let (
                Some(Insn::Ldr {
                    rt: 17,
                    rn: 16,
                    uoff,
                    wide: true,
                    ..
                }),
                Some(Insn::Br(17)),
            ) = (insns.get(a + 4), insns.get(a + 12))
            {
                let got = page.wrapping_add(uoff.unwrap_or(0));
                let name = an
                    .got_imports
                    .get(&got)
                    .cloned()
                    .unwrap_or_else(|| format!("got_{got:x}"));
                an.plt.insert(a, name);
                if let Some(l) = an.got_local.get(&got) {
                    an.plt_local.insert(a, l.clone());
                }
            }
        }
    }

    // Collect initial entrypoint seeds from DWARF FDEs, PLT stubs, symbols, init/fini arrays,
    // relative data relocations pointing into `.text` (vtables/callbacks), `BL` calls, and `ADR`s.
    let fdes: Vec<Fde> = ehframe::parse(m)?
        .into_iter()
        .filter(|f| t0 <= f.start && f.start < text_end)
        .collect();
    let mut entries: BTreeSet<u64> = fdes.iter().map(|f| f.start).collect();
    entries.extend(an.plt.keys().copied());
    entries.extend(an.names.keys().copied());
    entries.extend(
        m.init_array
            .iter()
            .chain(&m.fini_array)
            .copied()
            .filter(|&a| t0 <= a && a < text_end),
    );
    for r in &m.relocs {
        if r.r#type == R_AARCH64_RELATIVE && r.addend >= 0 && insns.contains(r.addend as u64) {
            entries.insert(r.addend as u64);
        }
    }
    for (a, ins) in insns.items() {
        match ins {
            Insn::Bl(t) => {
                entries.insert(t);
            }
            Insn::Adr { target, .. }
                if t0 <= target
                    && target < text_end
                    && insns.contains(target)
                    && looks_like_code_pointer(&insns, a) =>
            {
                entries.insert(target);
            }
            _ => {}
        }
    }
    if insns.contains(t0) {
        entries.insert(t0);
    }
    let mut fde_bounds: BTreeMap<u64, u64> = BTreeMap::new();
    for f in &fdes {
        fde_bounds.insert(f.start, f.start.saturating_add(f.size).min(text_end));
    }
    if !patched.is_empty() {
        let grown: BTreeSet<u64> = patched.iter().copied().collect();
        for end in fde_bounds.values_mut() {
            while grown.contains(end) && !entries.contains(end) {
                *end += 4;
            }
        }
    }
    log(&format!(
        "  seeds: {} FDE, {} PLT stubs, {} entries",
        fdes.len(),
        an.plt.len(),
        entries.len()
    ));

    // Memoize linear jump-table lookups by `(func_start, func_end, br_addr)` so functions whose
    // bounds do not change between iterations are never re-solved.
    let mut resolved: HashMap<(u64, u64, u64), Option<Vec<u64>>> = HashMap::new();
    let mut extra: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let words: Vec<u32> = (0..tn / 4).map(|i| m.u32(t0 + 4 * i)).collect();
    loop {
        fixpoint(
            m,
            &insns,
            &mut an,
            &mut entries,
            &fdes,
            &fde_bounds,
            &extra,
            &mut resolved,
            log,
        )?;
        loop {
            let more = more_targets(m, &insns, &mut an, &mut extra, &words, t0);
            if more == 0 {
                break;
            }
            log(&format!(
                "  jump tables: +{more} targets, {} with an unknown address",
                an.jump_notes.len()
            ));
        }
        if outside(&an, &insns, &entries).is_empty() {
            break;
        }
    }

    an.unresolved_br = insns
        .items()
        .filter(|(a, i)| {
            matches!(i, Insn::Br(_))
                && !an.jump_tables.contains_key(a)
                && !an.jump_windows.contains_key(a)
                && !in_plt(&an, *a)
        })
        .map(|(a, _)| a)
        .collect();
    for &a in &an.unresolved_br {
        if let Some(f) = an.function_at(a) {
            if jumptables::looks_like_table(a, f.start, &words, t0) {
                an.jump_notes
                    .insert(a, "looks like a jump table, but is not resolved".into());
            }
        }
    }
    Ok(an)
}

/// Iteratively recomputes function `[start, end)` ranges, resolves direct jump tables, and promotes
/// out-of-range intra-procedural branch targets into new function entries until fixed point.
#[allow(clippy::too_many_arguments)]
fn fixpoint(
    m: &Module,
    insns: &Insns,
    an: &mut Analysis,
    entries: &mut BTreeSet<u64>,
    fdes: &[Fde],
    fde_bounds: &BTreeMap<u64, u64>,
    extra: &BTreeMap<u64, Vec<u64>>,
    resolved: &mut HashMap<(u64, u64, u64), Option<Vec<u64>>>,
    log: &mut dyn FnMut(&str),
) -> Result<(), Error> {
    let mut converged = false;
    for it in 0..400 {
        let sorted: Vec<u64> = entries.iter().copied().collect();
        an.functions = ranges(m, an, &sorted, fdes, fde_bounds);
        an.jump_tables = extra.clone();
        let mut new: BTreeSet<u64> = BTreeSet::new();
        for f in &an.functions {
            if an.plt.contains_key(&f.start) {
                continue;
            }
            let mut a = f.start;
            while a < f.end {
                match insns.get(a) {
                    Some(Insn::B(t)) | Some(Insn::BCond(t, _)) | Some(Insn::CmpBranch(t)) => {
                        if !(f.start <= t && t < f.end)
                            && insns.contains(t)
                            && !entries.contains(&t)
                        {
                            new.insert(t);
                        }
                    }
                    Some(Insn::Br(_)) => {
                        let found = resolved
                            .entry((f.start, f.end, a))
                            .or_insert_with(|| jump_table(m, insns, f, a));
                        if let Some(tg) = found.as_deref() {
                            let e = an.jump_tables.entry(a).or_default();
                            e.extend_from_slice(tg);
                            e.sort_unstable();
                            e.dedup();
                        }
                    }
                    _ => {}
                }
                a += 4;
            }
        }
        new.extend(outside(an, insns, entries));
        log(&format!(
            "  pass {it}: {} functions, {} jump tables, +{} entries",
            an.functions.len(),
            an.jump_tables.len(),
            new.len()
        ));
        if new.is_empty() {
            converged = true;
            break;
        }
        entries.extend(new);
    }
    if !converged {
        return Err(Error::Malformed(
            "analysis: branch targets still growing after 400 passes".into(),
        ));
    }
    Ok(())
}

/// Collects any jump-table target that escapes its enclosing function's `[start, end)` span and has
/// not yet been registered as a standalone function entrypoint.
fn outside(an: &Analysis, insns: &Insns, entries: &BTreeSet<u64>) -> BTreeSet<u64> {
    let mut out = BTreeSet::new();
    for f in &an.functions {
        for (_, ts) in an.jump_tables.range(f.start..f.end) {
            for &t in ts {
                if !(f.start <= t && t < f.end) && insns.contains(t) && !entries.contains(&t) {
                    out.insert(t);
                }
            }
        }
    }
    out
}

/// Invokes [`jumptables::resolve_tables`] (forward reaching-definitions solver) on every function
/// containing `BR` instructions and returns the count of newly discovered jump targets.
fn more_targets(
    m: &Module,
    insns: &Insns,
    an: &mut Analysis,
    extra: &mut BTreeMap<u64, Vec<u64>>,
    words: &[u32],
    t0: u64,
) -> usize {
    let mut fresh = 0;
    let brs: Vec<u64> = words
        .iter()
        .enumerate()
        .filter(|(_, w)| **w & 0xFFFF_FC1F == 0xD61F_0000)
        .map(|(k, _)| t0 + 4 * k as u64)
        .collect();
    for k in 0..an.functions.len() {
        let f = an.functions[k].clone();
        let lo = brs.partition_point(|&b| b < f.start);
        let hi = lo + brs[lo..].partition_point(|&b| b < f.end);
        if lo == hi || an.plt.contains_key(&f.start) || f.end > t0 + 4 * words.len() as u64 {
            continue;
        }
        let mut roots = BTreeSet::new();
        for next in &an.functions[k + 1..] {
            if next.start < f.end {
                roots.insert(next.start);
            } else {
                break;
            }
        }
        let r = jumptables::resolve_tables(m, insns, an, &f, &brs[lo..hi], roots, words, t0);
        for (a, n) in &r.wide {
            an.jump_notes.insert(
                *a,
                format!(
                    "its jump table's address is not known ({n} targets possible): some may be missing"
                ),
            );
        }
        for (a, ts) in &r.windows {
            an.jump_notes.insert(
                *a,
                format!(
                    "its jump table's address is not known: all {} targets possible are taken",
                    ts.len()
                ),
            );
        }
        fresh += add_targets(&mut an.jump_tables, &r.found, Some(extra));
        fresh += add_targets(&mut an.jump_windows, &r.windows, None);
    }
    fresh
}

/// Merges newly discovered target sets `got` into `into` (and optionally `extra`), returning how
/// many unique `(br, target)` pairs were added.
fn add_targets(
    into: &mut BTreeMap<u64, Vec<u64>>,
    got: &BTreeMap<u64, BTreeSet<u64>>,
    mut extra: Option<&mut BTreeMap<u64, Vec<u64>>>,
) -> usize {
    let mut fresh = 0;
    for (&a, ts) in got {
        if ts.is_empty() {
            continue;
        }
        let v = into.entry(a).or_default();
        let all: BTreeSet<u64> = v.iter().copied().chain(ts.iter().copied()).collect();
        if all.len() == v.len() {
            continue;
        }
        fresh += all.len() - v.len();
        *v = all.into_iter().collect();
        if let Some(extra) = extra.as_deref_mut() {
            extra.insert(a, v.clone());
        }
    }
    fresh
}

/// Returns `true` if `a` lies inside one of the 16-byte PLT trampolines recorded in `an.plt`.
fn in_plt(an: &Analysis, a: u64) -> bool {
    [a.wrapping_sub(12), a.wrapping_sub(8), a.wrapping_sub(4), a]
        .iter()
        .any(|s| an.plt.contains_key(s))
}

/// Distinguishes `ADR` instructions taking a callback function pointer from `ADR` instructions
/// computing a jump-table anchor (`adr xA, anchor` followed within 3 instructions by
/// `add xA, xA, xE, lsl #2`).
fn looks_like_code_pointer(insns: &Insns, a: u64) -> bool {
    !(1..4).any(|k| matches!(insns.get(a + 4 * k), Some(Insn::AddReg { shift: 2, .. })))
}

/// Assigns `[start, end)` bounds to each sorted entrypoint:
/// - PLT stubs are always 16 bytes (`4` instructions).
/// - Exact FDE starts keep their DWARF FDE end bound.
/// - Secondary entries landing *inside* an enclosing FDE run to that FDE's end (shared tails).
/// - Non-FDE assembly helpers run up to the next entry or next FDE start.
fn ranges(
    m: &Module,
    an: &Analysis,
    entries: &[u64],
    fdes: &[Fde],
    fde_bounds: &BTreeMap<u64, u64>,
) -> Vec<Function> {
    let text_end = m.text.0.saturating_add(m.text.1);
    let mut funcs = Vec::with_capacity(entries.len());
    for (i, &e) in entries.iter().enumerate() {
        let (end, fde) = if an.plt.contains_key(&e) {
            (e.saturating_add(16).min(text_end), false)
        } else if let Some(&end) = fde_bounds.get(&e) {
            (end, true)
        } else {
            let k = fdes.partition_point(|f| f.start <= e);
            match k.checked_sub(1).map(|j| &fdes[j]) {
                Some(f) if e < f.start.saturating_add(f.size) => {
                    (f.start.saturating_add(f.size).min(text_end), false)
                }
                _ => {
                    let mut nxt = entries.get(i + 1).copied().unwrap_or(text_end);
                    if let Some(f) = fdes.get(k) {
                        nxt = nxt.min(f.start);
                    }
                    (nxt, false)
                }
            }
        };
        funcs.push(Function {
            start: e,
            end,
            fde,
            name: an.names.get(&e).cloned().unwrap_or_default(),
        });
    }
    funcs
}

/// Scans linearly backwards inside `f` from `before` to find the nearest preceding instruction that
/// writes general register `reg`.
fn find_def(insns: &Insns, f: &Function, before: u64, reg: u32) -> Option<(u64, Insn)> {
    if reg >= 31 {
        return None;
    }
    let mut a = before.checked_sub(4)?;
    while a >= f.start {
        if let Some(ins) = insns.get(a) {
            if ins.writes(reg) {
                return Some((a, ins));
            }
        }
        a = a.checked_sub(4)?;
    }
    None
}

/// Evaluates `reg` at `before` to a compile-time constant address/integer when defined by a short
/// chain (`depth <= 4`) of `ADR`, `ADRP`, `ADD #imm`, or `MOV`.
fn constant(insns: &Insns, f: &Function, before: u64, reg: u32, depth: u32) -> Option<i64> {
    let (a, ins) = find_def(insns, f, before, reg)?;
    if depth > 4 {
        return None;
    }
    match ins {
        Insn::Adr { target, .. } => Some(target as i64),
        Insn::Adrp { page, .. } => Some(page as i64),
        Insn::AddImm { rn, imm, .. } if rn != 31 => {
            let base = constant(insns, f, a, rn, depth + 1)?;
            Some(base.wrapping_add(imm as i64))
        }
        Insn::MovImm { imm, .. } => Some(imm),
        Insn::Mov { rm, .. } => constant(insns, f, a, rm, depth + 1),
        _ => None,
    }
}

/// Fast backward-slice jump-table resolver for standard Clang/LLVM relative offset tables:
/// `target = anchor + (table[idx] << shift)`.
///
/// Handles 1-byte (`ldrb`/`ldrsb`), 2-byte (`ldrh`/`ldrsh`), and 4-byte (`ldr`/`ldrsw`) tables;
/// multi-path or loop-carried tables that evade linear backward scan are caught afterwards by
/// [`jumptables::resolve_tables`].
fn jump_table(m: &Module, insns: &Insns, f: &Function, br: u64) -> Option<Vec<u64>> {
    let Some(Insn::Br(reg)) = insns.get(br) else {
        return None;
    };
    let (a_add, add) = find_def(insns, f, br, reg)?;
    let Insn::AddReg { rn, rm, shift, .. } = add else {
        return None;
    };
    // Either `rn` or `rm` may hold the loaded table entry while the other holds the anchor.
    let mut found = None;
    for (ent, anc, anc_is_rm) in [(rm, rn, false), (rn, rm, true)] {
        if let Some((a, ld @ Insn::Ldr { ldr_name: true, .. })) = find_def(insns, f, a_add, ent) {
            if anc_is_rm && shift != 0 {
                return None;
            }
            found = Some((a, ld, constant(insns, f, a_add, anc, 0)));
            break;
        }
    }
    let (a_ld, ld, anchor) = found?;
    let anchor = anchor?;
    let Insn::Ldr {
        rn: base_reg,
        rm: Some(idx),
        mnemonic,
        ..
    } = ld
    else {
        return None;
    };
    let (size, signed) = match mnemonic {
        "ldrb" => (1usize, false),
        "ldrh" => (2, false),
        "ldrsb" => (1, true),
        "ldrsh" => (2, true),
        "ldrsw" => (4, true),
        "ldr" => (4, false),
        _ => return None,
    };
    let count = bound(insns, f, a_ld, idx);

    let entries = |table: i64| -> (Vec<u64>, u32) {
        let limit = count.unwrap_or(256);
        let (mut out, mut misses) = (Vec::new(), 0u32);
        for k in 0..limit as i64 {
            let p = table + k * size as i64;
            if p < 0 || p as usize + size > m.image.len() {
                break;
            }
            let raw = &m.image[p as usize..p as usize + size];
            let mut buf = [0u8; 8];
            buf[..size].copy_from_slice(raw);
            let mut v = u64::from_le_bytes(buf) as i64;
            if signed {
                let s = 64 - 8 * size as u32;
                v = (v << s) >> s;
            }
            let t = anchor.wrapping_add(v.wrapping_shl(shift));
            if t == f.end as i64 {
                continue; // Empty unreachable `default:` block sitting right at `f.end`.
            }
            if !(f.start as i64 <= t && t < f.end as i64) || !insns.contains(t as u64) {
                misses += 1;
                if count.is_none() && misses > 4 {
                    break;
                }
                continue;
            }
            out.push(t as u64);
        }
        (out, misses)
    };

    let table = constant(insns, f, a_ld, base_reg, 0);
    if let Some(t) = table.filter(|&t| t >= 0 && m.in_image(t as u64)) {
        let (mut out, _) = entries(t);
        out.sort_unstable();
        out.dedup();
        return (!out.is_empty()).then_some(out);
    }

    // Fallback when multiple branches set `base_reg` to different `.rodata` tables before merging
    // into one shared dispatch `BR`: test every constant assigned to `base_reg` inside `f` and keep
    // tables where all `count` entries land cleanly on valid instructions inside `f`.
    count?;
    let mut candidates: Vec<i64> = Vec::new();
    let mut a = f.start;
    while a < f.end {
        let writes_base = matches!(
            insns.get(a),
            Some(Insn::Adrp { rd, .. } | Insn::Adr { rd, .. } | Insn::AddImm { rd, .. } | Insn::AddReg { rd, .. })
                if rd == base_reg
        );
        if writes_base {
            if let Some(c) = constant(insns, f, a + 4, base_reg, 0) {
                if c >= 0 && m.in_image(c as u64) && !candidates.contains(&c) {
                    candidates.push(c);
                }
            }
        }
        a += 4;
    }
    let mut found = BTreeSet::new();
    for c in candidates {
        let (out, misses) = entries(c);
        if !out.is_empty() && misses == 0 {
            found.extend(out);
        }
    }
    (!found.is_empty()).then(|| found.into_iter().collect())
}

/// Recovers the exact entry count of a jump table by scanning backwards up to 40 instructions for
/// `cmp idx, #N` followed by `b.hi` (`N + 1` entries: `0..=N`) or `b.hs` (`N` entries: `0..N`),
/// tracking `mov` and 32-bit zero/sign-extension aliases of `idx`.
fn bound(insns: &Insns, f: &Function, before: u64, idx: u32) -> Option<u32> {
    let mut regs: BTreeSet<u32> = BTreeSet::new();
    regs.insert(idx);
    let lo = f.start.max(before.saturating_sub(4 * 40));
    let mut a = before.checked_sub(4)?;
    while a >= lo {
        if let Some(ins) = insns.get(a) {
            let copy = match ins {
                Insn::Mov { rd, rm } => Some((rd, rm)),
                Insn::Copy { rd, rn } => Some((rd, rn)),
                _ => None,
            };
            if let Some((rd, src)) = copy {
                if regs.contains(&rd) {
                    regs.remove(&rd);
                    regs.insert(src);
                    a = a.checked_sub(4)?;
                    continue;
                }
            }
            if let Insn::CmpImm { rn, imm } = ins {
                if regs.contains(&rn) {
                    for k in 1..6 {
                        match insns.get(a + 4 * k) {
                            Some(Insn::BCond(_, 8)) => return Some((imm as u32).saturating_add(1)),
                            Some(Insn::BCond(_, 2)) => return Some(imm as u32),
                            _ => {}
                        }
                    }
                    return None;
                }
            }
            if regs.iter().any(|&r| ins.writes(r)) {
                return None;
            }
        }
        a = a.checked_sub(4)?;
    }
    None
}
