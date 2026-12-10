//! Inter-procedural callee-saved register clobber analysis (`clobbers`).
//!
//! # Purpose & Why It Exists
//! Under the standard ARM64 calling convention (**AAPCS64**), a function must preserve:
//! - General-purpose registers **`x19`–`x29`** and the stack pointer **`SP`** (`x31`), and
//! - The low 64 bits of SIMD/FP registers **`v8`–`v15`** (`d8`–`d15`).
//!
//! When `emit::regcache` promotes guest registers into C++ local variables, knowing that a
//! direct callee preserves `x19`–`x29` and `v8`–`v15` eliminates dozens of redundant memory reloads
//! (`x19 = c.x[19]; ...`) after every `BL` call!
//!
//! However, **not every entry in a binary obeys AAPCS64**:
//! 1. Size-optimizing compilers emit **outlined prologue/epilogue helpers** (`__save_x19_x26`,
//!    `__restore_and_ret`) whose entire job is to mutate `x19`–`x29` and `SP` on behalf of callers!
//! 2. Fiber / coroutine context switches and shared tail fragments cut across FDE boundaries may
//!    leave callee-saved registers modified without restoring them first.
//!
//! Rather than blindly trusting AAPCS64 (which would miscompile outlined helpers) or blindly
//! reloading every register after every call (which hurts performance), this module symbolically
//! tracks `SP`/`FP`-relative stack saves (`stp`/`str`) and restores (`ldp`/`ldr`) across every
//! function's control-flow graph and propagates clobber masks bottom-up across the call graph.
//!
//! # Bitmask Encoding (`u64`)
//! - Bits `0..=30`: general registers `x0`–`x30` (`KEPT_X` = bits `19..=29`).
//! - Bit `31`: stack pointer `SP`.
//! - Bits `32..=63`: SIMD/FP registers `v0`–`v31` (`KEPT_V` = bits `40..=47` for `v8`–`v15`).

use crate::analyse::{Analysis, Function};
use crate::Module;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Bitmask for AAPCS64 callee-saved general registers `x19`–`x29` (bits `19..=29`).
const KEPT_X: u64 = 0x3FF8_0000;
/// Bitmask for the stack pointer `SP` (bit `31`).
const SP: u64 = 1 << 31;
/// Bitmask for the frame pointer `x29` (`FP`, bit `29`).
const FP: u64 = 1 << 29;
/// Bitmask for AAPCS64 callee-saved SIMD registers `v8`–`v15` (bits `32 + 8 ..= 32 + 15`).
const KEPT_V: u64 = 0xFF << 40;

/// Combined bitmask of all registers AAPCS64 expects a normal function to preserve (`x19`–`x29`,
/// `SP`, and `v8`–`v15`).
pub const KEPT: u64 = KEPT_X | SP | KEPT_V;

/// Sparse map from function start address to the non-zero subset of [`KEPT`] registers it may leave
/// modified on return. Functions that preserve all of [`KEPT`] are omitted to keep the map small.
pub type Clobbers = BTreeMap<u64, u64>;

/// Sign-extends an unsigned `bits`-wide bitfield `v` to `i64`.
fn sx(v: u32, bits: u32) -> i64 {
    let value = i64::from(v);
    if value >> (bits - 1) & 1 != 0 {
        value - (1i64 << bits)
    } else {
        value
    }
}

/// Maps register number `n` (`v == true` for SIMD `vN`, `false` for general `xN`) onto its bit in
/// `gp` or [`KEPT_V`] (`0` if outside the tracked set or `XZR`).
fn reg(n: u32, v: bool, gp: u64) -> u64 {
    if v {
        (1u64 << (32 + n)) & KEPT_V
    } else {
        (1u64 << n) & gp
    }
}

/// Computes the bitmask of registers (drawn from `gp | SP | KEPT_V`) that instruction word `w` may
/// modify, including pre/post-index base-register updates.
///
/// Reused by [`crate::jumptables`] with `gp = 0x7FFF_FFFF` (`x0`–`x30`) to detect general-register
/// definitions without duplicating instruction-class bitmasks.
pub fn writes(w: u32, gp: u64) -> u64 {
    let op = w >> 25 & 0xF;
    let rd = w & 31;
    let rn = w >> 5 & 31;
    if op & 0b1110 == 0b1000 {
        // Data processing — immediate
        if rd != 31 {
            return (1u64 << rd) & gp;
        }
        // When `rd == 31`, non-flag-setting `add`/`sub` and logical immediates write `SP` (whereas
        // flag-setting `adds`/`subs`/`ands` write `XZR`).
        let k = w >> 23 & 7;
        if k == 2 || k == 3 {
            return if w >> 29 & 1 != 0 { 0 } else { SP };
        }
        return if k == 4 && (w >> 29 & 3) != 3 { SP } else { 0 };
    }
    if op & 0b1110 == 0b1010 {
        // Branches, exceptions, system: only `MRS` and `SYSL` write a general destination register.
        return if w & 0xFFE0_0000 == 0xD520_0000 {
            (1u64 << rd) & gp
        } else {
            0
        };
    }
    if op & 0b0101 == 0b0100 {
        // Loads and stores
        let k = w >> 27 & 7;
        let v = w >> 26 & 1 != 0;
        let load = w >> 22 & 1 != 0;
        let rt2 = w >> 10 & 31;
        let base = (1u64 << rn) & (gp | SP);
        if k == 5 {
            // Register pairs (`ldp` / `stp`)
            return (if load {
                reg(rd, v, gp) | reg(rt2, v, gp)
            } else {
                0
            }) | (if w >> 23 & 1 != 0 { base } else { 0 });
        }
        if k == 7 {
            // Single-register transfers
            let m = if load || (w >> 23 & 1 != 0 && !v) {
                reg(rd, v, gp)
            } else {
                0
            };
            if w >> 24 & 1 == 0 {
                if w >> 21 & 1 == 0 {
                    return m | (if w >> 10 & 1 != 0 { base } else { 0 }); // Post- and pre-index
                }
                if w >> 10 & 3 != 2 {
                    return reg(rd, v, gp) | base; // Atomics and pointer-authenticated loads
                }
            }
            return m;
        }
        if k == 3 {
            return reg(rd, v, gp); // PC-relative literal load
        }
        if v {
            // AdvSIMD multi-structure loads (`ld1`..`ld4`) write up to 4 consecutive `v` registers.
            let mut m = 0;
            if load {
                for j in 0..4 {
                    m |= reg((rd + j) % 32, true, gp);
                }
            }
            return m | (if w >> 23 & 1 != 0 { base } else { 0 });
        }
        // Exclusives, ordered, CAS, MTE tags: conservatively union named register fields.
        return reg(rd, false, gp)
            | reg(rt2, false, gp)
            | reg(w >> 16 & 31, false, gp)
            | (if k == 1 { 0 } else { base });
    }
    if op & 0b0111 == 0b0101 {
        // Data processing — register
        if rd != 31 {
            return (1u64 << rd) & gp;
        }
        // Extended-register non-flag-setting `add`/`sub` can write `SP`.
        return if w & 0x3FE0_0000 == 0x0B20_0000 {
            SP
        } else {
            0
        };
    }
    if op & 0b0111 == 0b0111 {
        // Scalar FP and AdvSIMD
        if w & 0x5F20_3C00 == 0x1E20_2000 || w & 0x5F20_0C00 == 0x1E20_0400 {
            return 0; // `fcmp` / `fccmp` write only flags
        }
        if w & 0x5F20_FC00 == 0x1E20_0000 || w & 0x5F20_0000 == 0x1E00_0000 {
            let o = w >> 16 & 7;
            return reg(rd, o == 2 || o == 3 || o == 7, gp);
        }
        if w & 0xBFE0_8400 == 0x0E00_0400 {
            // `smov` / `umov` vs vector lane moves
            let o = w >> 11 & 15;
            return reg(rd, o != 5 && o != 7, gp);
        }
        return reg(rd, true, gp);
    }
    KEPT | gp // Unallocated / SVE: conservatively treat everything as clobbered.
}

/// Decoded stack-frame memory access (`ldr`/`str`/`ldp`/`stp` relative to `SP` or `FP`).
struct Access {
    /// Target/source register numbers (1 for single transfers, 2 for pairs).
    regs: [u32; 2],
    /// Number of valid entries in `regs` (`1` or `2`).
    count: usize,
    /// Byte size per register (`4`, `8`, or `16`).
    size: i64,
    /// Signed byte displacement from the base pointer (`SP` or `x29`).
    offset: i64,
    /// Addressing mode: `1` = post-index, `2` = signed/unsigned offset (no writeback), `3` = pre-index.
    mode: u8,
}

/// Decodes a standard single or pair load/store into an [`Access`] suitable for tracking callee-
/// saved register spills and restores in the current stack frame.
fn frame_access(w: u32) -> Option<Access> {
    let v = w >> 26 & 1 != 0;
    if w >> 27 & 7 == 5 {
        let opc = w >> 30;
        if opc == 3 || (opc == 1 && !v) {
            return None;
        }
        let size = if v {
            4i64 << opc
        } else if opc == 2 {
            8
        } else {
            4
        };
        let mode = (w >> 23 & 3) as u8;
        return Some(Access {
            regs: [w & 31, w >> 10 & 31],
            count: 2,
            size,
            offset: sx(w >> 15 & 0x7F, 7) * size,
            mode: if mode == 0 { 2 } else { mode },
        });
    }
    let opc = w >> 22 & 3;
    if !v && opc > 1 {
        return None;
    }
    let size = 1i64 << (w >> 30 | if v { (opc >> 1) << 2 } else { 0 });
    if w >> 24 & 1 != 0 {
        return Some(Access {
            regs: [w & 31, 0],
            count: 1,
            size,
            offset: i64::from(w >> 10 & 0xFFF) * size,
            mode: 2,
        });
    }
    if w >> 21 & 1 != 0 {
        return None;
    }
    const MODES: [u8; 4] = [2, 1, 2, 3];
    Some(Access {
        regs: [w & 31, 0],
        count: 1,
        size,
        offset: sx(w >> 12 & 0x1FF, 9),
        mode: MODES[(w >> 10 & 3) as usize],
    })
}

/// Looks up the currently known clobber mask for callee `a` (`0` = preserves all of [`KEPT`]).
fn get(clob: &Clobbers, a: u64) -> u64 {
    clob.get(&a).copied().unwrap_or(0)
}

/// Abstract stack-frame and register-preservation state along a path inside a function:
/// - `sp` / `fp`: known constant byte delta relative to entry `SP` (`None` when dynamic/unknown).
/// - `ch`: bitmask of [`KEPT`] registers whose current value differs from their entry value.
/// - `saved`: `(frame_offset, byte_size) -> register_bit` slots currently holding unmodified entry
///   register values so a matching epilogue reload clears that bit back out of `ch`!
#[derive(Clone, PartialEq, Eq)]
struct State {
    sp: Option<i64>,
    fp: Option<i64>,
    ch: u64,
    saved: BTreeMap<(i64, i64), u64>,
}

impl State {
    /// Returns the entry-register bit stored at exact frame slot `(offset, size)`, if any.
    fn slot(&self, offset: i64, size: i64) -> Option<u64> {
        self.saved.get(&(offset, size)).copied()
    }

    /// Invalidates any saved stack-frame slots overlapping byte range `[lo, hi)`.
    fn drop(&mut self, lo: i64, hi: i64) {
        self.saved.retain(|&(o, s), _| o >= hi || lo >= o + s);
    }

    /// Computes the clobber mask if execution exits or tail-calls in this state (`SP` counts as
    /// clobbered unless proven restored to `entry_SP + 0`).
    fn leaves(&self) -> u64 {
        self.ch | if self.sp != Some(0) { SP } else { 0 }
    }
}

/// Resolves a signed word-offset PC-relative branch target from instruction address `a`.
fn relative(a: u64, imm: u32, bits: u32) -> u64 {
    (a as i64).wrapping_add(sx(imm, bits) * 4) as u64
}

/// Merges `s` with a previously visited state `prev` at a control-flow join point; returns `true`
/// if the merged state contains no new information (`s == prev`), allowing the path to stop.
fn merge_block_state(s: &mut State, prev: &State) -> bool {
    if s.sp != prev.sp {
        s.sp = None;
    }
    if s.fp != prev.fp {
        s.fp = None;
    }
    s.ch |= prev.ch;
    s.saved.retain(|k, v| prev.saved.get(k) == Some(v));
    *s == *prev
}

/// Models branches, calls (`BL`, `BLR`), returns (`RET`), and indirect jumps (`BR`) at `a`.
///
/// Returns `true` if execution can fall through to `a + 4`, or `false` if this instruction
/// unconditionally transfers control away.
#[allow(clippy::too_many_arguments)]
fn step_branch_or_system(
    an: &Analysis,
    f: &Function,
    a: u64,
    w: u32,
    clob: &Clobbers,
    s: &mut State,
    refs: &mut BTreeSet<u64>,
    work: &mut Vec<(u64, State)>,
    out: &mut u64,
) -> bool {
    let mut falls = true;
    let mut targets: Vec<u64> = Vec::new();
    if w >> 26 == 0x25 {
        // `bl callee`: inherit any non-AAPCS64 clobbers discovered for `callee`.
        let t = relative(a, w & 0x3FF_FFFF, 26);
        refs.insert(t);
        let c = get(clob, t);
        s.ch |= c & !SP;
        if c & SP != 0 {
            s.sp = None;
        }
        if c & FP != 0 {
            s.fp = None;
        }
    } else if w >> 26 == 0x05 {
        // Unconditional `b`
        targets.push(relative(a, w & 0x3FF_FFFF, 26));
        falls = false;
    } else if w & 0xFF00_0010 == 0x5400_0000 || w >> 25 & 0x3F == 0x1A {
        // `b.cond`, `cbz`, `cbnz`
        targets.push(relative(a, w >> 5 & 0x7_FFFF, 19));
    } else if w >> 25 & 0x3F == 0x1B {
        // `tbz`, `tbnz`
        targets.push(relative(a, w >> 5 & 0x3FFF, 14));
    } else if w >> 25 == 0x6B {
        if w & 0xFFFF_FC1F != 0xD63F_0000 {
            // `br` or `ret` (excluding `blr`, which follows AAPCS64 indirect call rules)
            falls = false;
            if w & 0xFFFF_FC1F == 0xD61F_0000 {
                targets.extend(an.br_targets(f, a));
            }
            if targets.is_empty() || an.jump_notes.contains_key(&a) {
                *out |= s.leaves();
            }
        }
    } else if w & 0xFFE0_001F == 0xD420_0000 {
        // `brk` trap
        falls = false;
    } else {
        s.ch |= writes(w, KEPT_X);
    }

    for t in targets {
        if f.start <= t && t < f.end {
            work.push((t, s.clone()));
        } else {
            // Tail branch out of `f` into another function `t`.
            refs.insert(t);
            *out |= s.leaves() | get(clob, t);
        }
    }
    falls
}

/// Models an `SP`- or `FP`-relative load/store (`stp`/`ldp`/`str`/`ldr`), recording callee-saved
/// entry values spilled to the stack frame and clearing `s.ch` bits when epilogues reload them.
fn step_frame_access(w: u32, rn: u32, k: u32, s: &mut State) {
    let axis_v = w >> 26 & 1 != 0;
    let Some(acc) = frame_access(w) else {
        let m = writes(w, KEPT_X);
        s.ch |= m & !SP;
        if m & SP != 0 {
            s.sp = None;
        }
        if m & FP != 0 {
            s.fp = None;
        }
        return;
    };
    let load = if !axis_v && k == 7 {
        w >> 22 & 3
    } else {
        w >> 22 & 1
    };
    let base = if rn == 31 { s.sp } else { s.fp };
    let at = base.map(|b| if acc.mode == 1 { b } else { b + acc.offset });
    for j in 0..acc.count {
        let bit = reg(acc.regs[j], axis_v, KEPT_X);
        if load != 0 {
            // Epilogue restore: if loading ≥8 bytes from the exact frame slot where this register's
            // original entry value was saved, mark the register preserved again!
            if bit != 0
                && acc.size >= 8
                && at.is_some_and(|x| s.slot(x + j as i64 * acc.size, acc.size) == Some(bit))
            {
                s.ch &= !bit;
            } else {
                s.ch |= bit;
            }
            if bit == FP {
                s.fp = None;
            }
        } else if let Some(at) = at {
            // Prologue save: if the register still holds its unmodified entry value (`s.ch & bit == 0`),
            // record `(lo, size) -> bit` in `s.saved`; otherwise invalidate any overwritten slot.
            let lo = at + j as i64 * acc.size;
            let hi = lo + acc.size;
            if bit != 0 && acc.size >= 8 && s.ch & bit == 0 {
                if s.slot(lo, acc.size) != Some(bit) {
                    s.drop(lo, hi);
                    s.saved.insert((lo, acc.size), bit);
                }
            } else if s.saved.keys().any(|&(o, sz)| o < hi && lo < o + sz) {
                s.drop(lo, hi);
            }
        }
    }
    if acc.mode != 2 {
        let new = base.map(|b| b + acc.offset);
        if rn == 31 {
            s.sp = new;
        } else {
            s.fp = new;
            s.ch |= FP;
        }
    }
}

/// Updates `s.sp`, `s.fp`, and `s.ch` for non-frame instructions that modify `KEPT` registers
/// (specifically recognizing 64-bit `add`/`sub` immediate adjustments between `SP` and `x29`).
fn step_register_write(w: u32, rn: u32, m_written: u64, s: &mut State) {
    let imm = i64::from(w >> 10 & 0xFFF) << (if w >> 22 & 1 != 0 { 12 } else { 0 });
    let imm = if w >> 30 & 1 != 0 { -imm } else { imm };
    let src = if w & 0xBF00_0000 == 0x9100_0000 && (rn == 29 || rn == 31) {
        if rn == 31 {
            s.sp
        } else {
            s.fp
        }
    } else {
        None
    };
    if m_written & SP != 0 {
        s.sp = src.map(|v| v + imm);
    }
    if m_written & FP != 0 {
        s.fp = src.map(|v| v + imm);
    }
    s.ch |= m_written & !SP;
}

/// Evaluates all control-flow paths through function `f` to determine which [`KEPT`] registers may
/// remain modified when `f` returns or tail-branches, recording direct callees in `refs`.
fn flow(m: &Module, an: &Analysis, f: &Function, clob: &Clobbers, refs: &mut BTreeSet<u64>) -> u64 {
    let mut out = 0;
    let mut seen: HashMap<u64, State> = HashMap::new();
    let mut work: Vec<(u64, State)> = vec![(
        f.start,
        State {
            sp: Some(0),
            fp: None,
            ch: 0,
            saved: BTreeMap::new(),
        },
    )];
    while let Some((mut a, mut s)) = work.pop() {
        let mut join = true;
        loop {
            if !(f.start <= a && a < f.end) {
                // Fall-through past `f.end`: if `f` has an exact FDE and ended on a `bl`/`blr`
                // (`noreturn` call like `abort()` or `__cxa_throw`), execution never falls past it.
                let w = m.u32(a.wrapping_sub(4));
                if !(f.fde && (w >> 26 == 0x25 || (w & 0xFFFF_FC1F) == 0xD63F_0000)) {
                    refs.insert(a);
                    out |= s.leaves() | get(clob, a);
                }
                break;
            }
            if join {
                if let Some(prev) = seen.get(&a) {
                    if merge_block_state(&mut s, prev) {
                        break;
                    }
                }
                seen.insert(a, s.clone());
                join = false;
            } else if seen.contains_key(&a) {
                join = true;
                continue;
            }

            let w = m.u32(a);
            if w >> 26 & 7 == 5 {
                if !step_branch_or_system(an, f, a, w, clob, &mut s, refs, &mut work, &mut out) {
                    break;
                }
                a = a.wrapping_add(4);
                continue;
            }
            if w >> 16 == 0 {
                break; // `udf` trap
            }
            let k = w >> 27 & 7;
            let rn = w >> 5 & 31;
            if w >> 25 & 0b0101 == 0b0100 && (k == 5 || k == 7) && (rn == 29 || rn == 31) {
                step_frame_access(w, rn, k, &mut s);
                a = a.wrapping_add(4);
                continue;
            }
            let m_written = writes(w, KEPT_X);
            if m_written != 0 {
                step_register_write(w, rn, m_written, &mut s);
            }
            a = a.wrapping_add(4);
        }
    }
    out & KEPT
}

/// Computes the module-wide [`Clobbers`] map via call-graph worklist propagation.
///
/// Whenever analyzing a callee `s` discovers new clobbered bits in [`KEPT`], all callers recorded
/// in `callers[s]` are re-queued until the entire call graph reaches fixed point. `extra` seeds
/// known clobbers from an alternate `--variant` body when dual-body functions exist.
pub fn analyze(m: &Module, an: &Analysis, extra: Option<&Clobbers>) -> Clobbers {
    let mut own = Clobbers::new();
    let mut clob = extra.cloned().unwrap_or_default();
    let mut callers: HashMap<u64, BTreeSet<u64>> = HashMap::new();
    let by_start: BTreeMap<u64, &Function> = an
        .functions
        .iter()
        .filter(|f| !an.plt.contains_key(&f.start))
        .map(|f| (f.start, f))
        .collect();
    let mut todo: BTreeSet<u64> = by_start.keys().copied().collect();
    while !todo.is_empty() {
        let mut again = BTreeSet::new();
        for &s in &todo {
            let f = by_start[&s];
            let mut refs = BTreeSet::new();
            let mask = flow(m, an, f, &clob, &mut refs);
            for &t in &refs {
                callers.entry(t).or_default().insert(s);
            }
            if mask & !get(&clob, s) != 0 {
                *clob.entry(s).or_default() |= mask;
                if let Some(cs) = callers.get(&s) {
                    again.extend(cs.iter().copied());
                }
            }
            if mask != 0 {
                *own.entry(s).or_default() |= mask;
            }
        }
        todo = again
            .into_iter()
            .filter(|t| by_start.contains_key(t))
            .collect();
    }
    own
}

#[cfg(test)]
mod tests {
    use super::{analyze, Clobbers};
    use crate::analyse::{Analysis, Function};
    use crate::Module;

    fn module(code: &[u32]) -> Module {
        Module {
            image: code.iter().flat_map(|w| w.to_le_bytes()).collect(),
            text: (0, (code.len() * 4) as u64),
            ..Module::default()
        }
    }

    fn functions(bounds: &[u64]) -> Analysis {
        Analysis {
            functions: bounds
                .windows(2)
                .map(|b| Function {
                    start: b[0],
                    end: b[1],
                    fde: true,
                    name: String::new(),
                })
                .collect(),
            ..Analysis::default()
        }
    }

    // keeps: x19 saved and restored; breaks: x19 written; tails: branches to breaks; wraps: saves x19 around a call
    // to it; plain: writes x8; moves: changes SP.
    const CODE: [u32; 19] = [
        0xa9be7bfd, 0xf9000bf3, 0xaa0003f3, 0xf9400bf3, 0xa8c27bfd, 0xd65f03c0, 0xaa0003f3,
        0xd65f03c0, 0x17fffffe, 0xa9be7bfd, 0xf9000bf3, 0x97fffffb, 0xf9400bf3, 0xa8c27bfd,
        0xd65f03c0, 0xaa0003e8, 0xd65f03c0, 0xd10043ff, 0xd65f03c0,
    ];

    #[test]
    fn only_the_functions_that_change_kept_registers_are_reported() {
        let m = module(&CODE);
        let an = functions(&[0x00, 0x18, 0x20, 0x24, 0x3c, 0x44, 0x4c]);
        let want: Clobbers = [(0x18, 1u64 << 19), (0x20, 1u64 << 19), (0x44, 1u64 << 31)]
            .into_iter()
            .collect();
        assert_eq!(analyze(&m, &an, None), want);
    }

    #[test]
    fn writing_callers_saved_registers_is_not_a_kept_change() {
        // mov x0, x1; mov x1, x2; ret -- writes x0 and x1 only, which callers never keep.
        let m = module(&[0xaa0103e0, 0xaa0203e1, 0xd65f03c0]);
        let an = functions(&[0x00, 0x0c]);
        assert!(analyze(&m, &an, None).is_empty());
    }

    #[test]
    fn a_leaf_that_keeps_everything_is_not_reported() {
        // mov x8, x0; ret
        let m = module(&[0xaa0003e8, 0xd65f03c0]);
        let an = functions(&[0x00, 0x08]);
        assert!(analyze(&m, &an, None).is_empty());
    }

    #[test]
    fn a_caller_takes_the_clobbers_of_what_it_calls() {
        // caller: bl callee; ret ; callee: mov x19, x0; ret
        let m = module(&[0x9400_0002, 0xd65f_03c0, 0xaa00_03f3, 0xd65f_03c0]);
        let an = functions(&[0x00, 0x08, 0x0c]);
        let got = analyze(&m, &an, None);
        assert_eq!(got.get(&0x00), Some(&(1u64 << 19)));
        assert_eq!(got.get(&0x08), Some(&(1u64 << 19)));
    }

    #[test]
    fn a_br_with_an_incompletely_known_table_leaves_the_function() {
        // str x19, [sp, #16]; mov x19, x0; br x10 (table: 0x10); nop; ldr x19, [sp, #16]; ret
        // The restore keeps x19 along the known path; the incomplete table means the br may also leave.
        let m = module(&[
            0xf900_0bf3,
            0xaa00_03f3,
            0xd61f_0140,
            0xd503_201f,
            0xf940_0bf3,
            0xd65f_03c0,
        ]);
        let mut known = functions(&[0x00, 0x18]);
        known.jump_tables.insert(0x08, vec![0x10]);
        let mut noted = known.clone();
        noted.jump_notes.insert(0x08, "not fully known".into());
        assert_eq!(analyze(&m, &known, None).get(&0x00), None);
        assert_eq!(analyze(&m, &noted, None).get(&0x00), Some(&(1u64 << 19)));
    }
}
