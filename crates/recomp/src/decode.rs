//! Lightweight, zero-allocation AArch64 bitfield decoder used by whole-module control-flow analysis.
//!
//! # Purpose & Why It Exists
//! Why does `acnh-recomp` have both this module *and* Capstone (`emit/`)?
//! During [`crate::analyse`], the recompiler scans millions of instructions across multiple
//! fixed-point passes to discover PLT trampolines, direct branch targets, PC-relative pointers, and
//! jump-table bounds checks. Invoking Capstone's full string/detail allocator on every instruction
//! during iterative fixed-point analysis would dominate runtime and allocate hundreds of megabytes.
//!
//! Instead, `decode` extracts **only** the structural properties [`crate::analyse`] needs directly
//! from 32-bit ARMv8 instruction bitfields (`Copy` enum, zero heap allocations):
//! - Control-flow transfers (`B`, `BL`, `B.cond`, `CBZ`/`CBNZ`/`TBZ`/`TBNZ`, `BR`),
//! - Constant & address materialization (`ADR`, `ADRP`, `ADD #imm`, `ADD reg`, `MOV`, bitmask
//!   immediates, zero/sign-extending copies),
//! - Bounds comparisons (`CMP #imm`) and table loads (`LDR*` with scaled register index), and
//! - Exact general-purpose register destination sets (`X0`–`X30`, including `LDP` pairs and
//!   pre/post-index base writebacks) so backward def-use searches never miss a register clobber.
//!
//! Words falling in unallocated/reserved ARMv8 encoding space return `None` (matching Capstone's
//! `skipdata` behavior) so inline data pools inside `.text` are never mistaken for code targets.

/// Reduced structural representation of a single 32-bit AArch64 instruction.
///
/// Register number `31` (`SP` or `XZR`/`WZR` depending on opcode context) is normalized out of
/// general-register def-use searches because jump-table addresses and indices never flow through `XZR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Insn {
    /// Unconditional PC-relative branch (`b target`).
    B(u64),
    /// Subroutine call with link (`bl target`).
    Bl(u64),
    /// Conditional branch (`b.cond target`) carrying its 4-bit ARM condition code (`2` = `hs`, `8` = `hi`).
    BCond(u64, u8),
    /// Compare-and-branch (`cbz`, `cbnz`, `tbz`, `tbnz`) to `target`.
    CmpBranch(u64),
    /// Indirect branch through general register `Xn` (`br xN`).
    Br(u32),
    /// 4 KiB page-aligned PC-relative address calculation (`adrp xD, page`).
    Adrp {
        /// Destination general register index (`0..=31`).
        rd: u32,
        /// Resolved 4 KiB-aligned module-relative page address.
        page: u64,
    },
    /// Byte-accurate PC-relative address calculation (`adr xD, target`).
    Adr {
        /// Destination general register index (`0..=31`).
        rd: u32,
        /// Resolved module-relative target address.
        target: u64,
    },
    /// Immediate addition (`add rd, rn, #imm`), with optional `lsl #12` already applied to `imm`.
    AddImm {
        /// Destination general register.
        rd: u32,
        /// Source base register.
        rn: u32,
        /// Pre-shifted immediate addend.
        imm: u64,
    },
    /// Shifted or extended register addition (`add rd, rn, rm{, lsl|uxtw|sxtw #shift}`).
    AddReg {
        /// Destination general register.
        rd: u32,
        /// First source register.
        rn: u32,
        /// Second (optionally shifted/extended) source register.
        rm: u32,
        /// Left-shift count (`0` for unshifted or unhandled extend forms).
        shift: u32,
    },
    /// Register-to-register move (`mov rd, rm`, encoded in ARMv8 as `orr rd, xzr, rm`).
    Mov {
        /// Destination register.
        rd: u32,
        /// Source register.
        rm: u32,
    },
    /// Immediate materialization via `movz`, `movn`, or `orr rd, xzr, #bitmask`.
    MovImm {
        /// Destination register.
        rd: u32,
        /// Resolved signed 64-bit value placed in `rd`.
        imm: i64,
    },
    /// Value-preserving low-32-bit zero/sign extension (`uxtw`, `sxtw`, `and xD, xN, #0xffffffff`),
    /// tracked so jump-table bounds checks on `wIdx` propagate through extensions into `xIdx`.
    Copy {
        /// Destination register.
        rd: u32,
        /// Source register whose 32-bit index range is preserved.
        rn: u32,
    },
    /// Unsigned immediate comparison (`cmp rn, #imm`, encoded as `subs xzr, rn, #imm`).
    CmpImm {
        /// Compared source register.
        rn: u32,
        /// Unshifted 12-bit unsigned immediate bound.
        imm: u64,
    },
    /// Non-writeback scalar load (`ldr`, `ldrb`, `ldrh`, `ldrsb`, `ldrsh`, `ldrsw`, `ldur`).
    Ldr {
        /// Loaded target register.
        rt: u32,
        /// Base address register.
        rn: u32,
        /// Optional index register for `[rn, rm{, extend #shift}]` table loads.
        rm: Option<u32>,
        /// Optional scaled byte offset for `[rn, #uoff]` GOT/PLT loads.
        uoff: Option<u64>,
        /// `true` for 64-bit unsigned `ldr xT, ...` (used to verify PLT GOT loads).
        wide: bool,
        /// Canonical load mnemonic (`"ldrb"`, `"ldrh"`, `"ldrsw"`, etc.) giving element width & sign.
        mnemonic: &'static str,
        /// `false` for unscaled `ldur`/`ldtr` forms, which are never compiler jump-table loads.
        ldr_name: bool,
    },
    /// Pre-indexed or post-indexed load/store (`[rn, #off]!` or `[rn], #off`) that mutates base `rn`
    /// in addition to any loaded target registers (`rt`, `rt2`).
    Wb {
        /// Primary loaded general register (`None` for stores, SIMD loads, or `XZR`).
        rt: Option<u32>,
        /// Secondary loaded general register for `ldp` (`None` for single-register transfers).
        rt2: Option<u32>,
        /// Base address register updated by pre/post-indexing (`None` if `SP`).
        rn: Option<u32>,
    },
    /// Any other valid ARMv8 instruction, recording up to two general registers (`0..31`) it writes.
    Other(Option<u32>, Option<u32>),
}

impl Insn {
    /// Returns the primary and secondary general-purpose registers (`0..31`) written by `self`
    /// (excluding base-register writeback, which [`Self::writes`] checks separately).
    pub fn dests(&self) -> (Option<u32>, Option<u32>) {
        let r = |x: u32| if x < 31 { Some(x) } else { None };
        match *self {
            Insn::B(_)
            | Insn::Bl(_)
            | Insn::BCond(..)
            | Insn::CmpBranch(_)
            | Insn::Br(_)
            | Insn::CmpImm { .. } => (None, None),
            Insn::Adrp { rd, .. }
            | Insn::Adr { rd, .. }
            | Insn::AddImm { rd, .. }
            | Insn::AddReg { rd, .. }
            | Insn::Mov { rd, .. }
            | Insn::MovImm { rd, .. }
            | Insn::Copy { rd, .. } => (r(rd), None),
            Insn::Ldr { rt, .. } => (r(rt), None),
            Insn::Wb { rt, rt2, .. } => (rt, rt2),
            Insn::Other(a, b) => (a, b),
        }
    }

    /// Returns `true` if executing this instruction modifies general-purpose register `reg`
    /// (`0..31`), accounting for single destinations, `ldp` register pairs, and pre/post-index
    /// base-register writebacks.
    pub fn writes(&self, reg: u32) -> bool {
        let (d1, d2) = self.dests();
        d1 == Some(reg)
            || (matches!(self, Insn::Other(..) | Insn::Wb { .. }) && d2 == Some(reg))
            || matches!(self, Insn::Wb { rn, .. } if *rn == Some(reg))
    }
}

/// Sign-extends the low `bits` of `v` to a 64-bit signed integer (`i64`).
fn sext(v: u32, bits: u32) -> i64 {
    let s = 64 - bits;
    (i64::from(v) << s) >> s
}

/// Filters out register index `31` (`SP` / `XZR`), returning `Some(r)` only for `X0`–`X30`.
fn reg(r: u32) -> Option<u32> {
    if r < 31 {
        Some(r)
    } else {
        None
    }
}

/// Wraps a single general-register write into [`Insn::Other`].
fn other(rd: u32) -> Option<Insn> {
    Some(Insn::Other(reg(rd), None))
}

/// Implements ARMv8's `DecodeBitMasks(N, imms, immr)` pseudocode for logical-immediate instructions
/// (`AND`, `ORR`, `EOR`, `TST`), returning `None` for reserved bit combinations.
///
/// ARMv8 packs repeating power-of-two bit runs (`2`, `4`, `8`, `16`, `32`, or `64` bits wide) into
/// 13 bits `(N:imms:immr)` by specifying the run length of `1`s (`s + 1`) and a right-rotation `r`.
fn bitmask(sf: bool, n: u32, imms: u32, immr: u32) -> Option<u64> {
    let x = (n << 6) | ((!imms) & 0x3F);
    if x == 0 {
        return None;
    }
    let len = 31 - x.leading_zeros();
    if len < 1 || (!sf && n == 1) {
        return None;
    }
    let esize = 1u32 << len;
    let levels = esize - 1;
    let (s, r) = (imms & levels, immr & levels);
    if s == levels {
        return None;
    }
    let welem = (1u64 << (s + 1)) - 1;
    let emask = if esize == 64 {
        u64::MAX
    } else {
        (1u64 << esize) - 1
    };
    let rot = if r == 0 {
        welem
    } else {
        ((welem >> r) | (welem << (esize - r))) & emask
    };
    let mut out = 0u64;
    let mut i = 0;
    while i < 64 {
        out |= rot << i;
        i += esize;
    }
    Some(if sf { out } else { out & 0xFFFF_FFFF })
}

/// Maps ARMv8 load `(size, opc)` fields onto the canonical scalar load mnemonic.
fn ldr_name(size: u32, opc: u32) -> &'static str {
    match (opc, size) {
        (1, 0) => "ldrb",
        (1, 1) => "ldrh",
        (2, 0) | (3, 0) => "ldrsb",
        (2, 1) | (3, 1) => "ldrsh",
        (2, 2) => "ldrsw",
        _ => "ldr",
    }
}

/// Decodes the AArch64 Load/Store encoding group (exclusives, PC-relative literals, pairs, atomics,
/// and immediate/register-indexed single-register transfers).
fn decode_loadstore(w: u32) -> Option<Insn> {
    let (rt, rn, rm) = (w & 31, (w >> 5) & 31, (w >> 16) & 31);
    let v = (w >> 26) & 1;
    let top = (w >> 27) & 7; // bits 29:27
    match top {
        0b001 => {
            // Load/store exclusive or ordered (`ldxr`, `stxr`, `ldar`, `stlr`, `ldxp`, `stxp`).
            if v == 1 || (w >> 24) & 3 != 0 {
                return Some(Insn::Other(None, None));
            }
            if (w >> 22) & 1 == 1 {
                let t2 = if (w >> 21) & 1 == 1 {
                    reg((w >> 10) & 31)
                } else {
                    None
                };
                Some(Insn::Other(reg(rt), t2))
            } else {
                // Exclusive stores write their 0/1 status result into `Rs` (`rm`).
                Some(Insn::Other(reg(rm), None))
            }
        }
        0b011 if (w >> 24) & 3 == 0 => {
            // PC-relative literal load (`ldr xT, label`).
            if v == 1 || ((w >> 30) & 3 == 3) {
                Some(Insn::Other(None, None))
            } else {
                other(rt)
            }
        }
        0b101 => {
            // Register pair (`ldp` / `stp`); bits 24:23 == 01 (post-index) or 11 (pre-index).
            let load = v == 0 && (w >> 22) & 1 == 1;
            let (d1, d2) = if load {
                (reg(rt), reg((w >> 10) & 31))
            } else {
                (None, None)
            };
            if matches!((w >> 23) & 3, 1 | 3) {
                Some(Insn::Wb {
                    rt: d1,
                    rt2: d2,
                    rn: reg(rn),
                })
            } else {
                Some(Insn::Other(d1, d2))
            }
        }
        0b111 => {
            let size = (w >> 30) & 3;
            let opc = (w >> 22) & 3;
            let unsigned = (w >> 24) & 1 == 1;
            let b21 = (w >> 21) & 1;
            let b1110 = (w >> 10) & 3;
            // Pre- and post-index forms write the updated address back into `rn`.
            let writeback = !unsigned && b21 == 0 && matches!(b1110, 1 | 3);
            if v == 1 {
                return Some(if writeback {
                    Insn::Wb {
                        rt: None,
                        rt2: None,
                        rn: reg(rn),
                    }
                } else {
                    Insn::Other(None, None)
                });
            }
            if !unsigned && b21 == 1 && b1110 == 0 {
                return other(rt); // ARMv8.1 LSE atomic memory operations.
            }
            if opc == 0 || (size == 3 && opc == 2) {
                return Some(if writeback && opc == 0 {
                    Insn::Wb {
                        rt: None,
                        rt2: None,
                        rn: reg(rn),
                    }
                } else {
                    Insn::Other(None, None)
                });
            }
            if writeback {
                return Some(Insn::Wb {
                    rt: reg(rt),
                    rt2: None,
                    rn: reg(rn),
                });
            }
            let mnemonic = ldr_name(size, opc);
            let wide = size == 3 && opc == 1;
            let (rmo, uoff, name) = if unsigned {
                (None, Some(u64::from((w >> 10) & 0xFFF) << size), true)
            } else if b21 == 1 && b1110 == 2 {
                (Some(rm), None, true)
            } else if b21 == 0 && b1110 == 0 {
                (None, None, false) // `ldur` / `ldtr`
            } else {
                (None, None, true)
            };
            Some(Insn::Ldr {
                rt,
                rn,
                rm: rmo,
                uoff,
                wide,
                mnemonic,
                ldr_name: name,
            })
        }
        _ => Some(Insn::Other(None, None)),
    }
}

/// Decodes the Data Processing — Immediate group (`ADR`, `ADRP`, `ADD`/`CMP`, logical bitmasks,
/// `MOVZ`/`MOVN`, and `UBFM`/`SBFM` 32-bit extensions).
fn decode_dp_imm(w: u32, pc: u64) -> Option<Insn> {
    let (rd, rn) = (w & 31, (w >> 5) & 31);
    let sf = (w >> 31) & 1 == 1;
    match (w >> 23) & 7 {
        0 | 1 => {
            let imm = sext(((w >> 5) & 0x7FFFF) << 2 | ((w >> 29) & 3), 21);
            if sf {
                let page = (pc & !0xFFF).wrapping_add((imm << 12) as u64);
                Some(Insn::Adrp { rd, page })
            } else {
                Some(Insn::Adr {
                    rd,
                    target: pc.wrapping_add(imm as u64),
                })
            }
        }
        2 => {
            let (op, s, sh) = ((w >> 30) & 1, (w >> 29) & 1, (w >> 22) & 1);
            let imm12 = u64::from((w >> 10) & 0xFFF);
            if op == 0 && s == 0 {
                let imm = if sh == 1 { imm12 << 12 } else { imm12 };
                Some(Insn::AddImm { rd, rn, imm })
            } else if op == 1 && s == 1 && rd == 31 && sh == 0 {
                Some(Insn::CmpImm { rn, imm: imm12 })
            } else {
                other(rd)
            }
        }
        3 => other(rd),
        4 => {
            let (opc, n) = ((w >> 29) & 3, (w >> 22) & 1);
            let mask = bitmask(sf, n, (w >> 10) & 0x3F, (w >> 16) & 0x3F)?;
            if opc == 1 && rn == 31 && rd != 31 {
                let imm = if sf {
                    mask as i64
                } else {
                    i64::from(mask as u32 as i32)
                };
                Some(Insn::MovImm { rd, imm })
            } else if opc == 0 && sf && mask == 0xFFFF_FFFF && rn != 31 && rd != 31 {
                Some(Insn::Copy { rd, rn })
            } else {
                other(rd)
            }
        }
        5 => {
            let (opc, hw) = ((w >> 29) & 3, (w >> 21) & 3);
            if opc == 1 || (!sf && hw >= 2) {
                return None;
            }
            let imm = u64::from((w >> 5) & 0xFFFF) << (16 * hw);
            let val = |v: u64| {
                if sf {
                    v as i64
                } else {
                    i64::from(v as u32 as i32)
                }
            };
            if opc == 2 && rd != 31 && !(imm == 0 && hw != 0) {
                Some(Insn::MovImm { rd, imm: val(imm) })
            } else if opc == 0 && rd != 31 && !(imm == 0xFFFF && hw != 0) {
                Some(Insn::MovImm { rd, imm: val(!imm) })
            } else {
                other(rd)
            }
        }
        6 => {
            let (opc, n) = ((w >> 29) & 3, (w >> 22) & 1);
            if opc == 3 || n != u32::from(sf) {
                return None;
            }
            let (immr, imms) = ((w >> 16) & 0x3F, (w >> 10) & 0x3F);
            let copy = immr == 0 && imms == 31 && rn != 31 && rd != 31;
            if (opc == 0 && sf || opc == 2) && copy {
                Some(Insn::Copy { rd, rn })
            } else {
                other(rd)
            }
        }
        _ => other(rd),
    }
}

/// Decodes the Data Processing — Register group, recognizing `MOV` (`ORR` from `XZR`), shifted or
/// extended `ADD` (used in jump-table target computation `anchor + entry << 2`), and flag-only
/// `CCMP`/`CCMN` instructions.
fn decode_dp_reg(w: u32) -> Option<Insn> {
    let (rd, rn, rm) = (w & 31, (w >> 5) & 31, (w >> 16) & 31);
    if (w >> 21) & 0xFF == 0xD2 {
        return Some(Insn::Other(None, None)); // `ccmp` / `ccmn` write only NZCV flags.
    }
    if (w >> 28) & 1 == 0 {
        if (w >> 24) & 1 == 0 {
            // Logical (shifted register): `orr rd, xzr, rm` with zero shift is `mov rd, rm`.
            let (opc, n, imm6) = ((w >> 29) & 3, (w >> 21) & 1, (w >> 10) & 0x3F);
            if opc == 1 && n == 0 && rn == 31 && imm6 == 0 && ((w >> 22) & 3) == 0 && rd != 31 {
                return Some(Insn::Mov { rd, rm });
            }
            return other(rd);
        }
        let (op, s) = ((w >> 30) & 1, (w >> 29) & 1);
        if op == 0 && s == 0 && rd != 31 {
            let shift = if (w >> 21) & 1 == 0 {
                if (w >> 22) & 3 == 0 {
                    (w >> 10) & 0x3F
                } else {
                    0
                }
            } else {
                let (opt, imm3) = ((w >> 13) & 7, (w >> 10) & 7);
                match opt {
                    2 | 6 => imm3,
                    3 if rd == 31 || rn == 31 => imm3,
                    _ => 0,
                }
            };
            return Some(Insn::AddReg { rd, rn, rm, shift });
        }
    }
    other(rd)
}

/// Decodes the Scalar FP & AdvSIMD encoding group solely to catch cross-bank transfers (`fcvtzs`,
/// `fcvtzu`, `fmov`, `umov`, `smov`) whose destination is a *general-purpose* register `Rd`.
fn decode_simd(w: u32) -> Option<Insn> {
    let rd = w & 31;
    if w & 0x7F20_0000 == 0x1E00_0000 && (w >> 19) & 3 == 3 && matches!((w >> 16) & 7, 0 | 1) {
        // Fixed-point `fcvtzs` / `fcvtzu` writing into a general register.
        return other(rd);
    }
    if w & 0x7F20_FC00 == 0x1E20_0000 {
        let opcode = (w >> 16) & 7;
        if matches!(opcode, 0 | 1 | 4 | 5 | 6) {
            return other(rd);
        }
    } else if w & 0xBFE0_8400 == 0x0E00_0400 && matches!((w >> 11) & 15, 5 | 7) {
        return other(rd); // `smov` / `umov` from SIMD lane to general register.
    }
    Some(Insn::Other(None, None))
}

/// Decodes the 32-bit little-endian ARMv8 word `w` located at module-relative address `pc`.
///
/// Dispatches on bits `[28:25]` (the top-level ARMv8 encoding class selector) and returns `None`
/// for unallocated encodings so inline data tables are skipped cleanly.
pub fn decode(w: u32, pc: u64) -> Option<Insn> {
    let rd = w & 31;
    match (w >> 25) & 0xF {
        0b0000 => (w >> 16 == 0).then_some(Insn::Other(None, None)), // `udf`
        0b0001 | 0b0011 => None,                                     // Reserved / SVE
        0b0010 => Some(Insn::Other(None, None)),
        0b1000 | 0b1001 => decode_dp_imm(w, pc),
        0b1010 | 0b1011 => {
            let imm26 = sext(w & 0x03FF_FFFF, 26) << 2;
            let imm19 = sext((w >> 5) & 0x7FFFF, 19) << 2;
            let imm14 = sext((w >> 5) & 0x3FFF, 14) << 2;
            Some(if w & 0x7C00_0000 == 0x1400_0000 {
                let t = pc.wrapping_add(imm26 as u64);
                if w >> 31 == 1 {
                    Insn::Bl(t)
                } else {
                    Insn::B(t)
                }
            } else if w & 0xFF00_0010 == 0x5400_0000 {
                Insn::BCond(pc.wrapping_add(imm19 as u64), (w & 15) as u8)
            } else if w & 0x7E00_0000 == 0x3400_0000 {
                Insn::CmpBranch(pc.wrapping_add(imm19 as u64))
            } else if w & 0x7E00_0000 == 0x3600_0000 {
                Insn::CmpBranch(pc.wrapping_add(imm14 as u64))
            } else if w & 0xFFFF_FC1F == 0xD61F_0000 {
                Insn::Br((w >> 5) & 31)
            } else if w & 0xFFF0_0000 == 0xD530_0000 {
                Insn::Other(reg(rd), None) // `mrs` writes `Xt`.
            } else {
                Insn::Other(None, None)
            })
        }
        0b0100 | 0b0110 | 0b1100 | 0b1110 => decode_loadstore(w),
        0b0101 | 0b1101 => decode_dp_reg(w),
        _ => decode_simd(w),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branches_and_pc_relative() {
        assert_eq!(decode(0x9400_0004, 0x1000), Some(Insn::Bl(0x1010)));
        assert_eq!(decode(0x17FF_FFFF, 0x1000), Some(Insn::B(0x0FFC)));
        assert_eq!(decode(0x5400_0088, 0x1000), Some(Insn::BCond(0x1010, 8)));
        assert_eq!(
            decode(0xB000_0010, 0x1000),
            Some(Insn::Adrp {
                rd: 16,
                page: 0x1000 + 0x1000
            })
        );
        assert_eq!(decode(0xD61F_0220, 0), Some(Insn::Br(17)));
        assert_eq!(decode(0xD65F_03C0, 0), Some(Insn::Other(None, None)));
    }

    #[test]
    fn logical_immediates() {
        assert_eq!(bitmask(true, 1, 0x1F, 0), Some(0xFFFF_FFFF));
        assert_eq!(bitmask(true, 1, 0x3F, 0), None);
    }

    #[test]
    fn zero_and_sign_extend_copies() {
        assert_eq!(decode(0xD340_7C00, 0), Some(Insn::Copy { rd: 0, rn: 0 }));
        assert_eq!(decode(0x9340_7C00, 0), Some(Insn::Copy { rd: 0, rn: 0 }));
    }

    #[test]
    fn write_back_accesses_write_the_base_register() {
        // ldr x0, [x1], #8
        let post = decode(0xF840_8420, 0).unwrap();
        assert_eq!(
            post,
            Insn::Wb {
                rt: Some(0),
                rt2: None,
                rn: Some(1)
            }
        );
        assert!(post.writes(0) && post.writes(1) && !post.writes(2));
        // str x0, [x1, #8]!
        let pre = decode(0xF800_8C20, 0).unwrap();
        assert!(pre.writes(1) && !pre.writes(0));
        // ldp x0, x1, [x2], #16
        let ldp = decode(0xA8C1_0440, 0).unwrap();
        assert!(ldp.writes(0) && ldp.writes(1) && ldp.writes(2));
        // stp x0, x1, [x2, #-16]!
        let stp = decode(0xA9BF_0440, 0).unwrap();
        assert!(stp.writes(2) && !stp.writes(0) && !stp.writes(1));
        // ldr x0, [x1, #8] does not write x1.
        let plain = decode(0xF940_0420, 0).unwrap();
        assert!(!plain.writes(1));
        // ldp x0, x1, [x2, #16] writes both loaded registers only.
        let off = decode(0xA941_0440, 0).unwrap();
        assert!(off.writes(0) && off.writes(1) && !off.writes(2));
    }

    #[test]
    fn fixed_point_conversion_to_a_general_register() {
        // fcvtzs w0, s1, #8
        assert_eq!(decode(0x1E18_E020, 0), Some(Insn::Other(Some(0), None)));
        // fcvtzu x3, d4, #1
        assert_eq!(decode(0x9E59_FC83, 0), Some(Insn::Other(Some(3), None)));
        // scvtf s0, w1, #8 writes a vector register.
        assert_eq!(decode(0x1E02_E020, 0), Some(Insn::Other(None, None)));
    }

    #[test]
    fn add_immediate_applies_lsl_12() {
        // add x0, x1, #1
        assert_eq!(
            decode(0x9100_0420, 0),
            Some(Insn::AddImm {
                rd: 0,
                rn: 1,
                imm: 1
            })
        );
        // add x0, x1, #1, lsl #12
        assert_eq!(
            decode(0x9140_0420, 0),
            Some(Insn::AddImm {
                rd: 0,
                rn: 1,
                imm: 0x1000
            })
        );
    }
}
