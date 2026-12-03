//! Jump tables by reaching definitions: which addresses the `br` of a compressed clang jump table can go to.
//!
//! Ported from upstream 9dd6343 (`recomp/jumptables.py`, and its C++ twin `prepare/recomp/jumptables.cpp`). A `br`'s
//! switch compares the address the guest computed: one target too many is a label nothing uses, one too few falls to
//! `nx::call`, which is fatal in the middle of a function. So this looks for a set that holds every target.
//!
//! Every branch clang makes for such a table is
//! ```text
//!     adr  xA, anchor                the lowest of the targets
//!     ldrb wE, [xT, xI]              or ldrh wE, [xT, xI, lsl #1]
//!     add  xA, xA, xE, lsl #2
//!     br   xA
//! ```
//! so the targets are `anchor + 4 * entry`, whatever `xT` is. The table's address (`xT`) is taken from the values that
//! reach the load over the function's branches: it is known only when every path gives a constant. Calls change
//! x0-x18 and x30 (AAPCS64), and what outlined code changes when it is called. The entries are then read up to the
//! most the index can be on every path (a range check, a byte load, a mask); when nothing bounds it, as far as they
//! are targets in the function, and 256 at most. When the address is not known, every address in the function that
//! `anchor + 4 * entry` can give is a target (a window), if they are few; else those of the tables some paths give,
//! and the report says so. None of these becomes an entry.

use crate::analyse::{Analysis, Function, Insns};
use crate::load::Module;
use std::collections::{BTreeMap, BTreeSet};

const GP: u64 = 0x7FFF_FFFF; // x0-x30
const CALL: u64 = 0x4007_FFFF; // x0-x18, x30
const KEPT_X: u64 = 0x3FF8_0000; // x19-x29
const M32: u64 = 0xFFFF_FFFF;
const M64: u64 = u64::MAX;
const MAX_CONSTS: usize = 4;
const MAX_WINDOW: usize = 256; // the most targets a window may have: all a byte table can give
const MAX_ENTRIES: i64 = 256; // how many entries are read when nothing says how many there are
const MAX_PROVEN: u64 = 4096; // and at most, when what the index can be does

fn sx(v: u32, bits: u32) -> i64 {
    let value = i64::from(v);
    if value >> (bits - 1) & 1 != 0 {
        value - (1i64 << bits)
    } else {
        value
    }
}

fn low_bits(n: u32) -> u64 {
    if n > 63 {
        M64
    } else {
        (1u64 << n) - 1
    }
}

/// The word at `a`, as upstream's `words[(a - t0) >> 2]`.
fn word(words: &[u32], t0: u64, a: u64) -> u32 {
    words[((a - t0) >> 2) as usize]
}

/// A register's value: the constants it may be (many: too many), whether it can be nothing else, and the most its low
/// half and all of it can be. The default is TOP.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Value {
    consts: [u64; MAX_CONSTS], // the first n, sorted; the others are 0
    n: u32,
    many: bool,
    only: bool,
    lo: u64,
    hi: u64,
}

impl Default for Value {
    fn default() -> Self {
        Value {
            consts: [0; MAX_CONSTS],
            n: 0,
            many: false,
            only: false,
            lo: M32,
            hi: M64,
        }
    }
}

impl Value {
    /// Nothing else than the constants.
    fn exactly(&self) -> Value {
        let mut v = self.clone();
        v.only = true;
        v.lo = 0;
        v.hi = 0;
        for k in 0..v.n as usize {
            v.lo = v.lo.max(v.consts[k] & M32);
            v.hi = v.hi.max(v.consts[k]);
        }
        v
    }

    /// The constants, or anything else.
    fn hint(&self) -> Value {
        let mut v = self.clone();
        v.only = false;
        v.lo = M32;
        v.hi = M64;
        v
    }
}

fn constant(c: u64) -> Value {
    let mut v = Value::default();
    v.consts[0] = c;
    v.n = 1;
    v.exactly()
}

fn at_most(most: u64) -> Value {
    Value {
        lo: most.min(M32),
        hi: most,
        ..Value::default()
    }
}

/// The `cmp` the flags come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Flags {
    reg: u32,
    sf: bool,
    imm: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct State {
    regs: BTreeMap<u32, Value>, // those that are not TOP
    flags: Option<Flags>,
}

impl State {
    fn get(&self, r: u32) -> Value {
        self.regs.get(&r).cloned().unwrap_or_default()
    }
}

/// The general registers (bit n: xn) the instruction may write.
fn gp_writes(w: u32) -> u64 {
    if w & 0xFFFF_F01F == 0xD503_201F {
        // hints: pointer authentication changes x17 or x30
        return (1u64 << 16) | (1u64 << 17) | (1u64 << 30);
    }
    if w & 0x1FE0_0000 == 0x1A40_0000 {
        // ccmp, ccmn
        return 0;
    }
    let mut m = clobbers_writes(w) & GP;
    if w & 0x3F00_0000 == 0x0800_0000 {
        // exclusive, compare and swap: register pairs too
        m |= (((1u64 << (w & 31)) | (1u64 << (w >> 16 & 31))) * 3) & GP;
    }
    if w & 0x3B00_0000 == 0x1900_0000 {
        // tags, unscaled ordered: base updates too
        m |= (1u64 << (w >> 5 & 31)) & GP;
    }
    m
}

fn clobbers_writes(w: u32) -> u64 {
    crate::clobbers::writes(w, GP)
}

/// The value the instruction at `a` gives its destination register (`rd`).
fn result(a: u64, w: u32, st: &State) -> Value {
    let op = w >> 25 & 0xF;
    let rn = w >> 5 & 31;
    let rm = w >> 16 & 31;
    let sf = w >> 31 != 0;
    let mut other = Value::default();
    if !sf {
        other.hi = M32;
    }
    if op & 0b1110 == 0b1000 {
        // data processing, immediate
        let k = w >> 23 & 7;
        let immr = w >> 16 & 63;
        let imms = w >> 10 & 63;
        if k < 2 {
            // adr, adrp
            let imm = sx(((w >> 5 & 0x7_FFFF) << 2) | (w >> 29 & 3), 21);
            let v = if sf {
                (a & !0xFFF) as i64 + (imm << 12)
            } else {
                a as i64 + imm
            };
            return if v >= 0 {
                constant(v as u64)
            } else {
                Value::default()
            };
        }
        let x = if rn == 31 {
            Value::default()
        } else {
            st.get(rn)
        };
        if k == 2 && w >> 29 == 0b100 && (x.many || x.n > 0) {
            // add (64-bit)
            let imm = u64::from(w >> 10 & 0xFFF) << if w >> 22 & 1 != 0 { 12 } else { 0 };
            if x.many || x.consts[x.n as usize - 1] > M64 - imm {
                return Value {
                    many: true,
                    ..Value::default()
                };
            }
            let mut x = x;
            for j in 0..x.n as usize {
                x.consts[j] = x.consts[j].wrapping_add(imm);
            }
            return if x.only { x.exactly() } else { x.hint() };
        }
        if k == 4
            && matches!(w >> 29 & 3, 0 | 3)
            && immr == 0
            && (w >> 22 & 1 != 0) == sf
            && (sf || imms < 32)
        {
            // and, low bits
            return at_most(low_bits(imms + 1).min(if imms >= 32 { x.hi } else { x.lo }));
        }
        if k == 6 && w >> 29 & 3 == 2 && imms >= immr {
            // ubfm: lsr, ubfx, uxtb, uxth
            let most = low_bits(imms - immr + 1);
            return at_most(if immr == 0 && imms < 32 {
                most.min(x.lo)
            } else {
                most
            });
        }
        if w & 0xFFFF_FC00 == 0x9340_7C00 && x.lo < 1u64 << 31 {
            // sxtw
            return at_most(x.lo);
        }
        return other;
    }
    if op & 0b0111 == 0b0101 {
        // data processing, register
        if w & 0x7FE0_FFE0 == 0x2A00_03E0 {
            // mov
            let v = if rm == 31 { constant(0) } else { st.get(rm) };
            return if sf { v } else { at_most(v.lo) };
        }
        return other;
    }
    if w & 0x3F00_0000 == 0x3900_0000
        || w & 0x3F20_0000 == 0x3800_0000
        || w & 0x3F20_0C00 == 0x3820_0800
    {
        let size = w >> 30;
        if w & 0xC0_0000 == 0x40_0000 {
            // ldrb, ldrh, ldr w, ldr x
            return match size {
                0 => at_most(0xFF),
                1 => at_most(0xFFFF),
                2 => at_most(M32),
                _ => Value::default(),
            };
        }
        if w & 0xC0_0000 == 0xC0_0000 {
            // ldrsb, ldrsh into a w
            return at_most(M32);
        }
    }
    Value::default()
}

fn sets_flags(w: u32) -> bool {
    let op = w >> 25 & 0xF;
    if op & 0b1110 == 0b1000 {
        let k = w >> 23 & 7;
        return ((k == 2 || k == 3) && w >> 29 & 1 != 0) || (k == 4 && w >> 29 & 3 == 3);
    }
    if op & 0b0111 == 0b0101 {
        return if w & 0x1F00_0000 == 0x0A00_0000 {
            w >> 29 & 3 == 3
        } else {
            w >> 29 & 1 != 0
        };
    }
    if op & 0b0111 == 0b0111 {
        return w & 0x5F20_3C00 == 0x1E20_2000 || w & 0x5F20_0C00 == 0x1E20_0400;
    }
    if op & 0b1110 == 0b1010 {
        // bl, blr, svc, msr
        return w >> 26 == 0x25
            || w & 0xFFFF_FC1F == 0xD63F_0000
            || (w >> 25 == 0b1101010 && w & 0xFFFF_F01F != 0xD503_201F);
    }
    op & 0b0101 != 0b0100
}

/// What the code at `t` changes of x19-x29 without saving it, if it has no branch: what the compiler outlined is such
/// code, and does not keep to AAPCS64.
fn outlined(t: u64, words: &[u32], t0: u64) -> u64 {
    if t < t0 {
        return 0;
    }
    let mut m = 0u64;
    let mut saved = 0u64;
    let start = ((t - t0) >> 2) as usize;
    let end = start.saturating_add(64).min(words.len());
    for &w in words.get(start..end).unwrap_or(&[]) {
        if w & 0xFE40_03E0 == 0xA800_03E0 {
            // stp to the stack
            saved |= (1u64 << (w & 31)) | (1u64 << (w >> 10 & 31));
        } else if w & 0xFEC0_03E0 == 0xF800_03E0 {
            // str
            saved |= 1u64 << (w & 31);
        }
        m |= gp_writes(w) & KEPT_X & !saved;
        if w >> 26 == 0x05 || (w >> 25 == 0x6B && w & 0xFFFF_FC1F != 0xD63F_0000) {
            // b, br, ret
            return m;
        }
        if w & 0xFF00_0010 == 0x5400_0000 || w >> 25 & 0x3F == 0x1A || w >> 25 & 0x3F == 0x1B {
            // conditional
            return 0;
        }
    }
    0
}

/// The state after the instruction `w` at `a`, branches' targets aside. `need`: the registers that matter.
fn step(a: u64, w: u32, st: &mut State, words: &[u32], t0: u64, need: u64) {
    let mut m = gp_writes(w);
    if w >> 26 == 0x25 {
        // bl
        let target = (a as i64 + sx(w & 0x3FF_FFFF, 26) * 4) as u64;
        m = CALL
            | if need & KEPT_X != 0 {
                outlined(target, words, t0)
            } else {
                0
            };
    } else if w & 0xFFFF_FC1F == 0xD63F_0000 || w & 0xFF00_0000 == 0xD400_0000 {
        // blr, svc
        m = CALL;
    }
    m &= need;
    let flags_sets = sets_flags(w);
    if m == 0 && !flags_sets {
        return;
    }
    let rd = w & 31;
    let v = if (m >> rd) & 1 != 0 {
        result(a, w, st)
    } else {
        Value::default()
    };
    if flags_sets {
        st.flags = None;
        if w & 0x7F80_0000 == 0x7100_0000 && (need >> (w >> 5 & 31)) & 1 != 0 {
            // cmp (subs) with an immediate
            st.flags = Some(Flags {
                reg: w >> 5 & 31,
                sf: w >> 31 != 0,
                imm: u64::from(w >> 10 & 0xFFF) << if w >> 22 & 1 != 0 { 12 } else { 0 },
            });
        }
    }
    if let Some(flags) = st.flags {
        if (m >> flags.reg) & 1 != 0 {
            st.flags = None;
        }
    }
    st.regs.retain(|&r, _| (m >> r) & 1 == 0);
    if v != Value::default() {
        st.regs.insert(rd, v);
    }
}

/// The registers (a mask) whose values those of `need` come from.
fn needed(f: &Function, words: &[u32], t0: u64, need: u64) -> u64 {
    let mut copies = Vec::new(); // (destination, source) of the instructions result() follows
    let mut a = f.start;
    while a < f.end {
        let w = word(words, t0, a);
        if w & 0x1C00_0000 == 0x1000_0000 && (w >> 23 & 7) > 1 {
            copies.push((w & 31, w >> 5 & 31));
        } else if w & 0x7FE0_FFE0 == 0x2A00_03E0 {
            copies.push((w & 31, w >> 16 & 31));
        }
        a += 4;
    }
    let mut need = need;
    loop {
        let mut more = need;
        for &(rd, src) in &copies {
            if (more >> rd) & 1 != 0 {
                more |= (1u64 << src) & GP;
            }
        }
        if more == need {
            return need;
        }
        need = more;
    }
}

/// `st` where the register the flags compare is at most `most`.
fn refine(mut st: State, most: u64) -> State {
    let flags = st.flags.unwrap();
    let mut v = st.get(flags.reg);
    if flags.sf || v.hi <= M32 {
        v.hi = v.hi.min(most);
    }
    v.lo = v.lo.min(most);
    st.regs.insert(flags.reg, v);
    st
}

type Jumps = BTreeMap<u64, BTreeSet<u64>>;

/// `(address, state)` after the branch `w` at `a` (`st`: after it), nothing when it is none that ends a block.
fn succ(a: u64, w: u32, st: &State, jumps: &Jumps) -> Option<Vec<(u64, State)>> {
    let to = |words: i64| (a as i64 + words * 4) as u64;
    let mut out = Vec::new();
    if w >> 26 == 0x05 {
        // b
        out.push((to(sx(w & 0x3FF_FFFF, 26)), st.clone()));
    } else if w & 0xFF00_0010 == 0x5400_0000 {
        let mut taken = st.clone();
        let mut falls = st.clone();
        let cond = w & 15;
        if let Some(flags) = st.flags {
            let imm = flags.imm;
            if cond == 8 {
                // hi
                falls = refine(st.clone(), imm);
            } else if cond == 9 {
                // ls
                taken = refine(st.clone(), imm);
            } else if cond == 2 && imm != 0 {
                // hs
                falls = refine(st.clone(), imm - 1);
            } else if cond == 3 && imm != 0 {
                // lo
                taken = refine(st.clone(), imm - 1);
            }
        }
        out.push((to(sx(w >> 5 & 0x7_FFFF, 19)), taken));
        out.push((a + 4, falls));
    } else if w >> 25 & 0x3F == 0x1A {
        // cbz, cbnz
        out = vec![
            (to(sx(w >> 5 & 0x7_FFFF, 19)), st.clone()),
            (a + 4, st.clone()),
        ];
    } else if w >> 25 & 0x3F == 0x1B {
        // tbz, tbnz
        out = vec![
            (to(sx(w >> 5 & 0x3FFF, 14)), st.clone()),
            (a + 4, st.clone()),
        ];
    } else if w >> 25 == 0x6B && w & 0xFFFF_FC1F != 0xD63F_0000 {
        // br, ret
        if let Some(j) = jumps.get(&a) {
            for &t in j {
                out.push((t, st.clone()));
            }
        }
    } else {
        return None;
    }
    Some(out)
}

fn join(x: &State, y: &State) -> State {
    let mut out = State::default();
    if x.flags.is_some() && x.flags == y.flags {
        out.flags = x.flags;
    }
    let mut regs: BTreeSet<u32> = BTreeSet::new();
    regs.extend(x.regs.keys().copied());
    regs.extend(y.regs.keys().copied());
    for r in regs {
        let v = x.get(r);
        let o = y.get(r);
        let all: BTreeSet<u64> = v.consts[..v.n as usize]
            .iter()
            .chain(o.consts[..o.n as usize].iter())
            .copied()
            .collect();
        let many = v.many || o.many || all.len() > MAX_CONSTS;
        let mut nv = Value {
            many,
            ..Value::default()
        };
        if !many {
            nv.n = all.len() as u32;
            for (i, c) in all.iter().enumerate() {
                nv.consts[i] = *c;
            }
        }
        nv.only = v.only && o.only && !many;
        nv.lo = v.lo.max(o.lo);
        nv.hi = v.hi.max(o.hi);
        if nv != Value::default() {
            out.regs.insert(r, nv);
        }
    }
    out
}

/// A compressed jump table's `br`: where the run of its instructions starts, where its entry is loaded, and how.
#[derive(Debug, Clone, Copy)]
struct Table {
    start: u64,
    load: u64,
    anchor: i64,
    size: i64,
    base: u32,
    index: u32,
    ext: u32,
}

impl Table {
    /// Every target the table can have in `f`: what its entries can give.
    fn window(&self, insns: &Insns, f: &Function) -> BTreeSet<u64> {
        let mut out = BTreeSet::new();
        let span = 4 * if self.size == 1 { 256 } else { 65536 };
        let end = (f.end as i64).min(self.anchor + span);
        let mut t = self.anchor.max(f.start as i64);
        while t < end {
            if insns.contains(t as u64) {
                out.insert(t as u64);
            }
            t += 4;
        }
        out
    }
}

/// The `Table` of the `br`, nothing when it is not one: the instructions that make it, with nothing in between that
/// branches or is branched to (joins).
fn table_of(br: u64, f: &Function, words: &[u32], t0: u64, joins: &BTreeSet<u64>) -> Option<Table> {
    let add = before(br, word(words, t0, br) >> 5 & 31, f, words, t0, joins)?;
    let w = word(words, t0, add);
    if w & 0xFFE0_FC00 != 0x8B00_0800 {
        // add x, x, x, lsl #2
        return None;
    }
    let adr = before(add, w >> 5 & 31, f, words, t0, joins)?;
    let load = before(add, w >> 16 & 31, f, words, t0, joins)?;
    let wa = word(words, t0, adr);
    let ld = word(words, t0, load);
    // adr; ldrb or ldrh with a (scaled) register offset, and not from SP
    if wa & 0x9F00_0000 != 0x1000_0000
        || ld & 0x3E0 == 0x3E0
        || (ld & 0xFFE0_0C00 != 0x3860_0800 && ld & 0xFFE0_1C00 != 0x7860_1800)
    {
        return None;
    }
    let mut start = adr.min(load);
    let mut made = before(load, ld >> 5 & 31, f, words, t0, joins); // the table's address, when made in the same run
    if let Some(m) = made {
        let wm = word(words, t0, m);
        if wm & 0xFFC0_0000 == 0x9100_0000 {
            // an adrp's add
            made = before(m, wm >> 5 & 31, f, words, t0, joins);
        }
    }
    if let Some(m) = made {
        let wm = word(words, t0, m);
        if wm & 0x1F00_0000 == 0x1000_0000 {
            // adr, adrp
            start = start.min(m);
        }
    }
    Some(Table {
        start,
        load,
        anchor: adr as i64 + sx(((wa >> 5 & 0x7_FFFF) << 2) | (wa >> 29 & 3), 21),
        size: if ld >> 30 == 0 { 1 } else { 2 },
        base: ld >> 5 & 31,
        index: ld >> 16 & 31,
        ext: ld >> 13 & 7,
    })
}

/// The last instruction before `a` that writes `reg`, scanning back within `f` and stopping at a join or a branch.
fn before(
    a: u64,
    reg: u32,
    f: &Function,
    words: &[u32],
    t0: u64,
    joins: &BTreeSet<u64>,
) -> Option<u64> {
    let mut p = a as i64 - 4;
    let lo = (a as i64 - 128).max(f.start as i64);
    while p >= lo {
        if joins.contains(&((p as u64) + 4)) {
            return None;
        }
        let w = word(words, t0, p as u64);
        if (gp_writes(w) >> reg) & 1 != 0 {
            return Some(p as u64);
        }
        if w >> 26 & 7 == 5 {
            return None;
        }
        p -= 4;
    }
    None
}

/// Whether what is at `a` cannot change: in the read-only data or the code.
fn is_constant(m: &Module, a: u64) -> bool {
    (a >= m.ro.0 && a - m.ro.0 < m.ro.1) || m.in_text(a)
}

/// `{load: the state that reaches it}`, over the paths from `roots`. `joins`: where blocks start.
#[allow(clippy::too_many_arguments)]
fn flow(
    f: &Function,
    roots: &BTreeSet<u64>,
    words: &[u32],
    t0: u64,
    jumps: &Jumps,
    mut joins: BTreeSet<u64>,
    loads: &BTreeSet<u64>,
    need: u64,
) -> BTreeMap<u64, State> {
    for ts in jumps.values() {
        joins.extend(ts.iter().copied());
    }
    let mut seen: BTreeMap<u64, State> = BTreeMap::new();
    let mut out: BTreeMap<u64, State> = BTreeMap::new();
    for &r in roots {
        seen.insert(r, State::default());
    }
    let mut work: BTreeSet<u64> = roots.clone();
    while let Some(first) = work.pop_first() {
        let mut a = first;
        let mut st = seen.get(&a).cloned().unwrap_or_default();
        while f.start <= a && a < f.end {
            let w = word(words, t0, a);
            if w >> 16 == 0 || w & 0xFFE0_001F == 0xD420_0000 {
                // udf, brk
                break;
            }
            if loads.contains(&a) {
                out.insert(a, st.clone());
            }
            step(a, w, &mut st, words, t0, need);
            let mut after = succ(a, w, &st, jumps);
            if after.is_none() {
                a += 4;
                if !joins.contains(&a) {
                    continue;
                }
                after = Some(vec![(a, st.clone())]);
            }
            for (t, s) in after.unwrap() {
                if !(f.start <= t && t < f.end) {
                    continue;
                }
                let old = seen.get(&t).cloned();
                let next = match &old {
                    None => s.clone(),
                    Some(prev) => join(prev, &s),
                };
                if old.as_ref() != Some(&next) {
                    seen.insert(t, next);
                    work.insert(t);
                }
            }
            break;
        }
    }
    out
}

/// `(targets, misses)` of the table at `table`; `count`: how many entries it has, None when that is not known.
#[allow(clippy::too_many_arguments)]
pub fn read_entries(
    m: &Module,
    insns: &Insns,
    f: &Function,
    table: i64,
    anchor: i64,
    size: i64,
    is_signed: bool,
    shift: i64,
    count: Option<i64>,
    limit: i64,
) -> (Vec<u64>, i64) {
    let mut out = Vec::new();
    let mut misses = 0i64;
    let open = count.is_none();
    let n = count.unwrap_or(limit);
    for k in 0..n {
        let p = table + k * size;
        if p < 0 || p > m.image.len() as i64 - size {
            break;
        }
        let mut raw = 0u64;
        for b in 0..size as usize {
            raw |= u64::from(m.image[p as usize + b]) << (8 * b);
        }
        let v = if is_signed {
            match size {
                1 => raw as u8 as i8 as i64,
                2 => raw as u16 as i16 as i64,
                4 => raw as u32 as i32 as i64,
                _ => raw as i64,
            }
        } else {
            raw as i64
        };
        let t = anchor.wrapping_add(v.wrapping_shl(shift as u32));
        if t == f.end as i64 {
            continue;
        }
        if !(f.start as i64 <= t && t < f.end as i64) || !insns.contains(t as u64) {
            misses += 1;
            if open && misses > 4 {
                break;
            }
            continue;
        }
        out.push(t as u64);
    }
    (out, misses)
}

/// What the tables of `f`'s `br`s can give.
#[derive(Debug, Default)]
pub struct TableTargets {
    /// `br` -> targets.
    pub found: BTreeMap<u64, BTreeSet<u64>>,
    /// `br` -> its window.
    pub windows: BTreeMap<u64, BTreeSet<u64>>,
    /// `br` -> how many targets it can have, of the tables whose address is not known and that can have too many.
    pub wide: BTreeMap<u64, usize>,
}

/// What the tables of `f`'s `br`s can give, with the targets found so far (`an.jump_tables`, `an.jump_windows`) and
/// the other entries in `f` (`roots`).
#[allow(clippy::too_many_arguments)]
pub fn resolve_tables(
    m: &Module,
    insns: &Insns,
    an: &Analysis,
    f: &Function,
    brs: &[u64],
    mut roots: BTreeSet<u64>,
    words: &[u32],
    t0: u64,
) -> TableTargets {
    let mut out = TableTargets::default();
    roots.insert(f.start);
    let mut branches = BTreeSet::new();
    let mut joins = roots.clone();
    let mut a = f.start;
    while a < f.end {
        let w = word(words, t0, a);
        if w >> 26 & 7 == 5 {
            branches.insert(a);
            if let Some(s) = succ(a, w, &State::default(), &BTreeMap::new()) {
                if let Some(first) = s.first() {
                    joins.insert(first.0);
                }
            }
        }
        a += 4;
    }
    let mut tables: BTreeMap<u64, Table> = BTreeMap::new();
    for &br in brs {
        if let Some(t) = table_of(br, f, words, t0, &joins) {
            tables.insert(br, t);
        }
    }
    if tables.is_empty() {
        return out;
    }
    let mut inside: BTreeSet<u64> = BTreeSet::new();
    let mut a = f.start + 4;
    while a < f.end {
        // an adrp's add
        let w = word(words, t0, a);
        if w & 0xFFC0_0000 == 0x9100_0000
            && (w & 31) == (w >> 5 & 31)
            && word(words, t0, a - 4) & 0x9F00_001F == (0x9000_0000 | (w & 31))
        {
            inside.insert(a);
        }
        a += 4;
    }
    for (&br, t) in &tables {
        let mut a = t.start + 4;
        while a <= br {
            inside.insert(a);
            a += 4;
        }
    }
    for a in &joins {
        inside.remove(a);
    }
    for a in &branches {
        joins.insert(a + 4);
    }
    let mut jumps: Jumps = BTreeMap::new();
    for &br in brs {
        let js = jumps.entry(br).or_default();
        for t in an.br_targets(f, br) {
            if !inside.contains(&t) {
                js.insert(t);
            }
        }
    }
    let mut loads = BTreeSet::new();
    let mut need = 0u64;
    for t in tables.values() {
        loads.insert(t.load);
        need |= (1u64 << t.base) | (1u64 << t.index);
    }
    need = needed(f, words, t0, need & GP);
    loop {
        let states = flow(f, &roots, words, t0, &jumps, joins.clone(), &loads, need);
        let mut grown = false;
        for (&br, t) in &tables {
            let Some(st) = states.get(&t.load) else {
                continue; // nothing gets here
            };
            let mut base = st.get(t.base);
            let index = if t.index == 31 {
                constant(0)
            } else {
                st.get(t.index)
            };
            let most = match t.ext {
                2 => index.lo,                          // uxtw
                3 | 7 => index.hi,                      // lsl, sxtx
                6 if index.lo < 1u64 << 31 => index.lo, // sxtw
                _ => M64,
            };
            let mut got: BTreeSet<u64> = BTreeSet::new();
            for k in 0..base.n as usize {
                let b = base.consts[k];
                if !is_constant(m, b) {
                    base.only = false;
                    continue;
                }
                let limit = if most < MAX_PROVEN {
                    most as i64 + 1
                } else {
                    MAX_ENTRIES
                };
                let (r, _) = read_entries(
                    m, insns, f, b as i64, t.anchor, t.size, false, 2, None, limit,
                );
                if r.is_empty() {
                    base.only = false;
                }
                got.extend(r);
            }
            if !got.is_empty() {
                out.found.entry(br).or_default().extend(got.iter().copied());
            }
            if !base.only {
                let window = t.window(insns, f);
                if window.len() > MAX_WINDOW {
                    out.wide.insert(br, window.len());
                } else {
                    got.extend(window.iter().copied());
                    out.windows.insert(br, window);
                }
            }
            let js = jumps.get_mut(&br).unwrap();
            for g in got {
                if !inside.contains(&g) && js.insert(g) {
                    grown = true;
                }
            }
        }
        if !grown {
            return out;
        }
    }
}

/// Whether the code before the `br` (of the function from `start`) adds its address up as jump tables do.
pub fn looks_like_table(br: u64, start: u64, words: &[u32], t0: u64) -> bool {
    let reg = word(words, t0, br) >> 5 & 31;
    let mut add = false;
    let mut a = br as i64 - 4;
    let lo = (br as i64 - 64).max(start as i64);
    while a >= lo {
        let w = word(words, t0, a as u64);
        if w >> 26 & 7 == 5 {
            return false;
        }
        if add {
            if w & 0x3F20_0C00 == 0x3820_0800 && w & 0xC0_0000 != 0 && w >> 30 < 3 {
                return true;
            }
        } else if (gp_writes(w) >> reg) & 1 != 0 {
            if w & 0xFFC0_0000 != 0x8B00_0000 {
                // add (64-bit, two registers)
                return false;
            }
            add = true;
        }
        a -= 4;
    }
    false
}
