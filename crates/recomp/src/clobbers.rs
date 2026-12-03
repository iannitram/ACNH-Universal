//! Which callee-saved registers each function may leave changed for the code after a call to it.
//!
//! AAPCS64 has a function keep x19-x29, SP and the low halves of v8-v15. Most do; outlined code (shared prologues and
//! epilogues), context switches and the pieces a function is cut into by shared tails do not. The register cache
//! reloads a kept register after a call only when the callee may have changed it, so this decides it per function, on
//! the code itself: a register is kept on a path when it is not written there, or when its value from the entry was
//! stored in the frame and the last thing written to it is a load of that same slot. Anything not understood counts
//! as a change. Indirect calls are taken to follow the ABI, and so is a frame's memory (nobody else writes the saved
//! slots).
//!
//! A set is a mask: bit n for xn (31: SP), bit 32 + n for vn.

use crate::analyse::{Analysis, Function};
use crate::Module;
use std::collections::{BTreeMap, BTreeSet, HashMap};

const KEPT_X: u64 = 0x3FF8_0000; // x19-x29
const SP: u64 = 1 << 31;
const FP: u64 = 1 << 29;
const KEPT_V: u64 = 0xFF << 40; // v8-v15
/// The registers a function keeps, per AAPCS64.
pub const KEPT: u64 = KEPT_X | SP | KEPT_V;

/// Function start -> the kept registers it may change (the ones that keep every register are not in it).
pub type Clobbers = BTreeMap<u64, u64>;

fn sx(v: u32, bits: u32) -> i64 {
    let value = i64::from(v);
    if value >> (bits - 1) & 1 != 0 {
        value - (1i64 << bits)
    } else {
        value
    }
}

/// The bit of a load's target register, 0 when it is none of KEPT (31 is XZR).
fn reg(n: u32, v: bool, gp: u64) -> u64 {
    if v {
        (1u64 << (32 + n)) & KEPT_V
    } else {
        (1u64 << n) & gp
    }
}

/// The registers of KEPT the instruction may write, base register updates included. `gp`: the general registers
/// meant instead of x19-x29 (jumptables: all of them).
pub fn writes(w: u32, gp: u64) -> u64 {
    let op = w >> 25 & 0xF;
    let rd = w & 31;
    let rn = w >> 5 & 31;
    if op & 0b1110 == 0b1000 {
        // data processing, immediate
        if rd != 31 {
            return (1u64 << rd) & gp;
        }
        let k = w >> 23 & 7; // add/sub and logical write SP, except their flag-setting forms
        if k == 2 || k == 3 {
            return if w >> 29 & 1 != 0 { 0 } else { SP };
        }
        return if k == 4 && (w >> 29 & 3) != 3 { SP } else { 0 };
    }
    if op & 0b1110 == 0b1010 {
        // branches, exceptions, system: only MRS and SYSL write a register
        return if w & 0xFFE0_0000 == 0xD520_0000 {
            (1u64 << rd) & gp
        } else {
            0
        };
    }
    if op & 0b0101 == 0b0100 {
        // loads and stores
        let k = w >> 27 & 7;
        let v = w >> 26 & 1 != 0;
        let load = w >> 22 & 1 != 0;
        let rt2 = w >> 10 & 31;
        let base = (1u64 << rn) & (gp | SP);
        if k == 5 {
            // pairs
            return (if load {
                reg(rd, v, gp) | reg(rt2, v, gp)
            } else {
                0
            }) | (if w >> 23 & 1 != 0 { base } else { 0 });
        }
        if k == 7 {
            // single register
            let m = if load || (w >> 23 & 1 != 0 && !v) {
                reg(rd, v, gp)
            } else {
                0
            };
            if w >> 24 & 1 == 0 {
                if w >> 21 & 1 == 0 {
                    return m | (if w >> 10 & 1 != 0 { base } else { 0 }); // post- and pre-index
                }
                if w >> 10 & 3 != 2 {
                    return reg(rd, v, gp) | base; // atomics, authenticated loads
                }
            }
            return m;
        }
        if k == 3 {
            return reg(rd, v, gp); // literal
        }
        if v {
            // structures: up to four registers
            let mut m = 0;
            if load {
                for j in 0..4 {
                    m |= reg((rd + j) % 32, true, gp);
                }
            }
            return m | (if w >> 23 & 1 != 0 { base } else { 0 });
        }
        // exclusive, ordered, compare and swap, tags: whatever their fields name
        return reg(rd, false, gp)
            | reg(rt2, false, gp)
            | reg(w >> 16 & 31, false, gp)
            | (if k == 1 { 0 } else { base });
    }
    if op & 0b0111 == 0b0101 {
        // data processing, register
        if rd != 31 {
            return (1u64 << rd) & gp;
        }
        return if w & 0x3FE0_0000 == 0x0B20_0000 {
            SP
        } else {
            0
        }; // add/sub, extended register
    }
    if op & 0b0111 == 0b0111 {
        // SIMD and floating point
        if w & 0x5F20_3C00 == 0x1E20_2000 || w & 0x5F20_0C00 == 0x1E20_0400 {
            return 0; // fcmp, fccmp
        }
        // conversions to and moves of a general register
        if w & 0x5F20_FC00 == 0x1E20_0000 || w & 0x5F20_0000 == 0x1E00_0000 {
            let o = w >> 16 & 7;
            return reg(rd, o == 2 || o == 3 || o == 7, gp);
        }
        if w & 0xBFE0_8400 == 0x0E00_0400 {
            // copies: smov and umov
            let o = w >> 11 & 15;
            return reg(rd, o != 5 && o != 7, gp);
        }
        return reg(rd, true, gp);
    }
    KEPT | gp // SVE and unallocated: nothing the Switch runs
}

struct Access {
    regs: [u32; 2],
    count: usize,
    size: i64,
    offset: i64,
    mode: u8, // 1 post-, 2 no, 3 pre-index
}

/// A plain load or store pair / single.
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

fn get(clob: &Clobbers, a: u64) -> u64 {
    clob.get(&a).copied().unwrap_or(0)
}

#[derive(Clone, PartialEq, Eq)]
struct State {
    sp: Option<i64>, // SP relative to the SP at the entry (None: unknown)
    fp: Option<i64>, // x29 relative to the SP at the entry (None: unknown)
    ch: u64,         // changed registers
    saved: BTreeMap<(i64, i64), u64>, // frame slots that hold a register's value from the entry
}

impl State {
    fn slot(&self, offset: i64, size: i64) -> Option<u64> {
        self.saved.get(&(offset, size)).copied()
    }

    fn drop(&mut self, lo: i64, hi: i64) {
        self.saved.retain(|&(o, s), _| o >= hi || lo >= o + s);
    }

    fn leaves(&self) -> u64 {
        self.ch | if self.sp != Some(0) { SP } else { 0 }
    }
}

fn relative(a: u64, imm: u32, bits: u32) -> u64 {
    (a as i64).wrapping_add(sx(imm, bits) * 4) as u64
}

/// The mask `f` may leave changed; `refs` collects the functions it calls or branches to.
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
                // Runs on into what follows. Past a call at the end of an FDE, that call does not return.
                let w = m.u32(a.wrapping_sub(4));
                if !(f.fde && (w >> 26 == 0x25 || (w & 0xFFFF_FC1F) == 0xD63F_0000)) {
                    refs.insert(a);
                    out |= s.leaves() | get(clob, a);
                }
                break;
            }
            if join {
                // a block's start: merge with what reached it before
                if let Some(prev) = seen.get(&a).cloned() {
                    if s.sp != prev.sp {
                        s.sp = None;
                    }
                    if s.fp != prev.fp {
                        s.fp = None;
                    }
                    s.ch |= prev.ch;
                    let psaved = &prev.saved;
                    s.saved.retain(|k, v| psaved.get(k) == Some(v));
                    if s == prev {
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
            let mut falls = true;
            if w >> 26 & 7 == 5 {
                // branches, exceptions, system
                let mut targets: Vec<u64> = Vec::new();
                if w >> 26 == 0x25 {
                    // bl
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
                    // b
                    targets.push(relative(a, w & 0x3FF_FFFF, 26));
                    falls = false;
                } else if w & 0xFF00_0010 == 0x5400_0000 || w >> 25 & 0x3F == 0x1A {
                    // b.cond, cbz, cbnz
                    targets.push(relative(a, w >> 5 & 0x7_FFFF, 19));
                } else if w >> 25 & 0x3F == 0x1B {
                    // tbz, tbnz
                    targets.push(relative(a, w >> 5 & 0x3FFF, 14));
                } else if w >> 25 == 0x6B {
                    if w & 0xFFFF_FC1F != 0xD63F_0000 {
                        // not blr: br, ret
                        falls = false;
                        if w & 0xFFFF_FC1F == 0xD61F_0000 {
                            targets.extend(an.br_targets(f, a));
                        }
                        if targets.is_empty() || an.jump_notes.contains_key(&a) {
                            // it may leave f
                            out |= s.ch | if s.sp != Some(0) { SP } else { 0 };
                        }
                    }
                } else if w & 0xFFE0_001F == 0xD420_0000 {
                    // brk
                    falls = false;
                } else {
                    s.ch |= writes(w, KEPT_X);
                }
                for t in targets {
                    if f.start <= t && t < f.end {
                        work.push((t, s.clone()));
                    } else {
                        refs.insert(t);
                        out |= s.leaves() | get(clob, t);
                    }
                }
                if !falls {
                    break;
                }
                a = a.wrapping_add(4);
                // a conditional branch ends the block; what follows is only a join if something else reaches it
                continue;
            }
            if w >> 16 == 0 {
                break; // udf
            }
            let k = w >> 27 & 7;
            let rn = w >> 5 & 31;
            if w >> 25 & 0b0101 == 0b0100 && (k == 5 || k == 7) && (rn == 29 || rn == 31) {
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
                    a = a.wrapping_add(4);
                    continue;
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
                        if bit != 0
                            && acc.size >= 8
                            && at.is_some_and(|x| {
                                s.slot(x + j as i64 * acc.size, acc.size) == Some(bit)
                            })
                        {
                            s.ch &= !bit;
                        } else {
                            s.ch |= bit;
                        }
                        if bit == FP {
                            s.fp = None;
                        }
                    } else if let Some(at) = at {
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
                a = a.wrapping_add(4);
                continue;
            }
            let m = writes(w, KEPT_X);
            if m != 0 {
                let imm = i64::from(w >> 10 & 0xFFF) << (if w >> 22 & 1 != 0 { 12 } else { 0 });
                let imm = if w >> 30 & 1 != 0 { -imm } else { imm };
                // add / sub (immediate, 64-bit) from SP or x29
                let src = if w & 0xBF00_0000 == 0x9100_0000 && (rn == 29 || rn == 31) {
                    if rn == 31 {
                        s.sp
                    } else {
                        s.fp
                    }
                } else {
                    None
                };
                if m & SP != 0 {
                    s.sp = src.map(|v| v + imm);
                }
                if m & FP != 0 {
                    s.fp = src.map(|v| v + imm);
                }
                s.ch |= m & !SP;
            }
            a = a.wrapping_add(4);
        }
    }
    out & KEPT
}

/// The functions (and only those) that may leave a kept register changed.
///
/// `extra`: masks to add to the calls' (the other body of a --variant function).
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
        // they were visited before this result was known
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
