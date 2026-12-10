//! AdvSIMD widening (`*l`/`*l2`/`*w`), narrowing (`*n`/`*n2`), lane permutations, and reductions.
//!
//! # Purpose & Why It Exists
//! Handles NEON instructions where destination lane width differs from source lane width or where
//! lanes are combined/reordered across a vector:
//!
//! - **Widening (`*l` / `*l2` and `*w` / `*w2`)**: Expands `N`-bit lanes into `2N`-bit lanes
//!   (`8 -> 16`, `16 -> 32`, `32 -> 64`). Mnemonics ending in `'2'` read the **upper 64-bit half**
//!   of the 128-bit source vector (`k + n`), while `*w` ("wide") forms keep the first source operand
//!   at full `2N`-bit destination width and widen only the second operand (`second_wide = true`).
//! - **Narrowing (`*n` / `*n2`)**: Compresses `2N`-bit lanes down to `N`-bit lanes (with optional
//!   right shift, rounding, and signed/unsigned saturation). Mnemonics without `'2'` write the low
//!   64 bits and zero the upper 64 bits (`nx::vzero()`), whereas `'2'` forms preserve the existing
//!   low 64 bits of `c.v[d]` and pack into the upper half (`base = n / 2`).
//! - **Permutations, Table Lookups & Horizontal Reductions**: `ext` byte concatenation, `zip`/`uzp`/
//!   `trn`/`rev*` shuffles (via `__builtin_shufflevector`), `tbl` byte-table lookups, pairwise adds
//!   (`addp`, `faddp`, `saddlp`, `uaddlp`), and across-vector reductions (`addv`, `uaddlv`,
//!   `umaxv`, `smaxv`, `fmaxnmv`, `fminnmv`).

use super::{unsupported, Emitter, Instruction, Result};
use capstone::arch::arm64::{Arm64OperandType, Arm64Vas};

impl Emitter<'_> {
    /// Reusable widening-lane emitter (`N`-bit -> `2N`-bit) supporting lower/upper-half (`2` suffix),
    /// mixed-width (`second_wide`), lane-indexed scalar multipliers, and immediate shift counts.
    pub(super) fn widen(
        &self,
        i: &Instruction<'_>,
        expr: &str,
        signed: bool,
        second_wide: bool,
    ) -> Result<String> {
        let (dbits, n) = self.vinfo(i.op(0)?)?;
        let sbits = dbits / 2;
        let hi = i.mnemonic.ends_with('2');
        let kind = if signed { "s" } else { "u" };
        let ty = if signed { "int" } else { "uint" };
        let d = self.reg_at(i, 0)?.index()?;
        let count = if i
            .operands
            .get(2)
            .is_some_and(|o| matches!(o.op_type, Arm64OperandType::Reg(_)))
        {
            2
        } else {
            1
        };
        let mut pre = Vec::new();
        let mut src = Vec::new();
        for k in 0..count {
            let op = i.op(k + 1)?;
            let r = self.reg(op)?.index()?;
            pre.push(format!("nx::V128 S{k} = c.v[{r}];"));
            let (bits, idx) = if let Some(lane) = op.vector_index {
                (sbits, lane.to_string())
            } else if second_wide && k == 0 {
                (dbits, "k".to_owned())
            } else {
                (
                    sbits,
                    if hi {
                        format!("k + {n}")
                    } else {
                        "k".to_owned()
                    },
                )
            };
            src.push(format!("{ty}64_t(S{k}.{kind}{bits}[{idx}])"));
        }
        let imm = i
            .operands
            .get(2)
            .and_then(|o| {
                if let Arm64OperandType::Imm(v) = o.op_type {
                    Some(v)
                } else {
                    None
                }
            })
            .unwrap_or(0);
        let e = expr
            .replace("{a}", &src[0])
            .replace("{b}", src.get(1).map_or("0", String::as_str))
            .replace("{n}", &imm.to_string())
            .replace("{o}", &format!("O.{kind}{dbits}[k]"));
        Ok(format!(
            "{{ {} nx::V128 O = c.v[{d}]; nx::V128 r = nx::vzero(); for (int k = 0; k < {n}; k++) r.{kind}{dbits}[k] = {ty}{dbits}_t({e}); c.v[{d}] = r; }}",
            pre.join(" ")
        ))
    }

    /// Reusable narrowing-lane emitter (`2N`-bit -> `N`-bit), zeroing the upper half on non-`2`
    /// mnemonics and inserting into the upper half (`base = n / 2`) while preserving the lower half
    /// on `*2` mnemonics.
    pub(super) fn narrow(
        &self,
        i: &Instruction<'_>,
        expr: &str,
        src_kind: &str,
        dst_kind: &str,
    ) -> Result<String> {
        let (dbits, n) = self.vinfo(i.op(0)?)?;
        let hi = i.mnemonic.ends_with('2');
        let sbits = dbits * 2;
        let d = self.reg_at(i, 0)?.index()?;
        let a = self.reg_at(i, 1)?.index()?;
        let cnt = if hi { n / 2 } else { n };
        let base = if hi { n / 2 } else { 0 };
        let imm = i
            .operands
            .get(2)
            .and_then(|o| {
                if let Arm64OperandType::Imm(v) = o.op_type {
                    Some(v)
                } else {
                    None
                }
            })
            .unwrap_or(0);
        let sty = if src_kind == "s" {
            "int64_t"
        } else {
            "uint64_t"
        };
        let ty = if dst_kind == "s" { "int" } else { "uint" };
        let init = if hi {
            format!("c.v[{d}]")
        } else {
            "nx::vzero()".to_owned()
        };
        let e = expr
            .replace("{a}", &format!("{sty}(S.{src_kind}{sbits}[k])"))
            .replace("{n}", &imm.to_string())
            .replace("{dbits}", &dbits.to_string());
        Ok(format!(
            "{{ nx::V128 S = c.v[{a}]; nx::V128 r = {init}; for (int k = 0; k < {cnt}; k++) r.{dst_kind}{dbits}[{base} + k] = {ty}{dbits}_t({e}); c.v[{d}] = r; }}"
        ))
    }

    /// Top-level dispatcher for AdvSIMD widening, narrowing, pairwise, permutation, table-lookup,
    /// and horizontal-reduction instructions.
    pub(super) fn neon_wide(&self, i: &Instruction<'_>) -> Result<Option<String>> {
        if let Some(stmt) = self.neon_widen_or_narrow(i)? {
            return Ok(Some(stmt));
        }
        if !matches!(
            i.mnemonic,
            "saddlp"
                | "uaddlp"
                | "fcvtn"
                | "fcvtn2"
                | "fcvtl"
                | "fcvtl2"
                | "ext"
                | "zip1"
                | "zip2"
                | "uzp1"
                | "uzp2"
                | "trn1"
                | "trn2"
                | "rev16"
                | "rev32"
                | "rev64"
                | "tbl"
                | "addv"
                | "uaddlv"
                | "umaxv"
                | "smaxv"
                | "fmaxnmv"
                | "fminnmv"
                | "addp"
                | "faddp"
        ) {
            return Ok(None);
        }
        let d = self.reg_at(i, 0)?.index()?;
        let a = self.reg_at(i, 1)?.index()?;
        if let Some(stmt) = self.neon_pairwise_or_fp_convert(i, d, a)? {
            return Ok(Some(stmt));
        }
        if let Some(stmt) = self.neon_permute_or_table(i, d, a)? {
            return Ok(Some(stmt));
        }
        self.neon_across_vector(i, d, a)
    }

    /// Emits integer widening (`ushll`, `sshll`, `uxtl`, `sxtl`, `uaddw`, `saddw`, `uaddl`, `saddl`,
    /// `umull`, `smull`, `umlal`, `smlal`, `shll`) and integer narrowing (`xtn`, `shrn`, `sqshrn`,
    /// `sqrshrn`, `sqxtun`, `sqxtn`, `uqxtn`, `sqshrun`, `sqrshrun`) instructions.
    fn neon_widen_or_narrow(&self, i: &Instruction<'_>) -> Result<Option<String>> {
        let base = i.mnemonic.strip_suffix('2').unwrap_or(i.mnemonic);
        let wide = match base {
            "ushll" | "sshll" => Some(("{a} << {n}", false)),
            "uxtl" | "sxtl" => Some(("{a}", false)),
            "uaddw" | "saddw" => Some(("{a} + {b}", true)),
            "usubw" | "ssubw" => Some(("{a} - {b}", true)),
            "uaddl" | "saddl" => Some(("{a} + {b}", false)),
            "usubl" | "ssubl" => Some(("{a} - {b}", false)),
            "umull" | "smull" => Some(("{a} * {b}", false)),
            "umlal" | "smlal" => Some(("{o} + {a} * {b}", false)),
            _ => None,
        };
        if let Some((expr, second)) = wide {
            if self.reg_at(i, 0)?.gp {
                return Ok(None); // Scalar GP `smull` / `umull` belong to `emit/integer.rs`.
            }
            return self.widen(i, expr, base.starts_with('s'), second).map(Some);
        }
        if base == "shll" {
            let bits = self.vinfo(i.op(0)?)?.0 / 2;
            return self
                .widen(i, &format!("{{a}} << {bits}"), false, false)
                .map(Some);
        }
        let narrow = match base {
            "xtn" => Some(("{a}", "u", "u")),
            "shrn" => Some(("{a} >> {n}", "u", "u")),
            "sqshrn" => Some(("nx::sat<int{dbits}_t>({a} >> {n})", "s", "s")),
            "sqrshrn" => Some((
                "nx::sat<int{dbits}_t>(({a} + (int64_t(1) << ({n} - 1))) >> {n})",
                "s",
                "s",
            )),
            "sqxtun" => Some(("nx::sat<uint{dbits}_t>({a})", "s", "u")),
            "sqxtn" => Some(("nx::sat<int{dbits}_t>({a})", "s", "s")),
            "uqxtn" => Some((
                "{a} > uint{dbits}_t(~0ull) ? uint{dbits}_t(~0ull) : {a}",
                "u",
                "u",
            )),
            "sqshrun" => Some(("nx::sat<uint{dbits}_t>({a} >> {n})", "s", "u")),
            "sqrshrun" => Some((
                "nx::sat<uint{dbits}_t>(({a} + (int64_t(1) << ({n} - 1))) >> {n})",
                "s",
                "u",
            )),
            _ => None,
        };
        match narrow {
            Some((expr, src, dst)) => self.narrow(i, expr, src, dst).map(Some),
            None => Ok(None),
        }
    }

    /// Emits pairwise additions (`addp`, `faddp`, `saddlp`, `uaddlp`) and floating-point precision
    /// narrowing/widening vector conversions (`fcvtn`/`fcvtn2`, `fcvtl`/`fcvtl2` across `f16`/`f32`/`f64`).
    fn neon_pairwise_or_fp_convert(
        &self,
        i: &Instruction<'_>,
        d: u8,
        a: u8,
    ) -> Result<Option<String>> {
        let stmt = match i.mnemonic {
            "addp" | "faddp" => {
                let fp = i.mnemonic == "faddp";
                let kind = if fp { "f" } else { "u" };
                if i.op(0)?.vas == Arm64Vas::ARM64_VAS_INVALID {
                    if fp {
                        let bits = self.vinfo(i.op(1)?)?.0;
                        super::fp::write(
                            self.reg_at(i, 0)?,
                            &format!("c.v[{a}].f{bits}[0] + c.v[{a}].f{bits}[1]"),
                        )?
                    } else {
                        format!(
                            "{{ nx::V128 r = nx::vzero(); r.u64[0] = c.v[{a}].u64[0] + c.v[{a}].u64[1]; c.v[{d}] = r; }}"
                        )
                    }
                } else {
                    let (bits, n) = self.vinfo(i.op(0)?)?;
                    let b = self.reg_at(i, 2)?.index()?;
                    let h = n / 2;
                    format!(
                        "{{ nx::V128 A_ = c.v[{a}], B_ = c.v[{b}]; nx::V128 r = nx::vzero(); for (int k = 0; k < {h}; k++) {{ r.{kind}{bits}[k] = A_.{kind}{bits}[2 * k] + A_.{kind}{bits}[2 * k + 1]; r.{kind}{bits}[k + {h}] = B_.{kind}{bits}[2 * k] + B_.{kind}{bits}[2 * k + 1]; }} c.v[{d}] = r; }}"
                    )
                }
            }
            "saddlp" | "uaddlp" => {
                let (dbits, n) = self.vinfo(i.op(0)?)?;
                let sbits = dbits / 2;
                let signed = i.mnemonic.starts_with('s');
                let kind = if signed { "s" } else { "u" };
                let ty = if signed { "int" } else { "uint" };
                format!(
                    "{{ nx::V128 S = c.v[{a}]; nx::V128 r = nx::vzero(); for (int k = 0; k < {n}; k++) r.{kind}{dbits}[k] = {ty}{dbits}_t({ty}64_t(S.{kind}{sbits}[2 * k]) + S.{kind}{sbits}[2 * k + 1]); c.v[{d}] = r; }}"
                )
            }
            "fcvtn" | "fcvtn2" => {
                let (bits, n) = self.vinfo(i.op(0)?)?;
                let hi = i.mnemonic.ends_with('2');
                let cnt = if hi { n / 2 } else { n };
                let base = if hi { n / 2 } else { 0 };
                let init = if hi {
                    format!("c.v[{d}]")
                } else {
                    "nx::vzero()".to_owned()
                };
                let body = if bits == 32 {
                    format!("r.f32[{base} + k] = float(S.f64[k]);")
                } else {
                    format!("r.u16[{base} + k] = nx::f32_to_f16(S.f32[k]);")
                };
                format!(
                    "{{ nx::V128 S = c.v[{a}]; nx::V128 r = {init}; for (int k = 0; k < {cnt}; k++) {body} c.v[{d}] = r; }}"
                )
            }
            "fcvtl" | "fcvtl2" => {
                let (bits, n) = self.vinfo(i.op(0)?)?;
                let off = if i.mnemonic.ends_with('2') {
                    format!("k + {n}")
                } else {
                    "k".to_owned()
                };
                let body = if bits == 64 {
                    format!("r.f64[k] = double(S.f32[{off}]);")
                } else {
                    format!("r.f32[k] = nx::f16_to_f32(S.u16[{off}]);")
                };
                format!(
                    "{{ nx::V128 S = c.v[{a}]; nx::V128 r = nx::vzero(); for (int k = 0; k < {n}; k++) {body} c.v[{d}] = r; }}"
                )
            }
            _ => return Ok(None),
        };
        Ok(Some(stmt))
    }

    /// Emits byte-slice extraction (`ext`), interleave/de-interleave/transpose/reverse shuffles
    /// (`zip1`/`2`, `uzp1`/`2`, `trn1`/`2`, `rev16`/`32`/`64`), and dynamic byte-table lookups (`tbl`).
    fn neon_permute_or_table(&self, i: &Instruction<'_>, d: u8, a: u8) -> Result<Option<String>> {
        let stmt = match i.mnemonic {
            "ext" => {
                let (bits, n) = self.vinfo(i.op(0)?)?;
                let count = bits * n / 8;
                let b = self.reg_at(i, 2)?.index()?;
                let imm = i.immediate(3)?;
                format!(
                    "{{ uint8_t t_[32]; std::memcpy(t_, &c.v[{a}], {count}); std::memcpy(t_ + {count}, &c.v[{b}], {count}); nx::V128 r = nx::vzero(); std::memcpy(&r, t_ + {imm}, {count}); c.v[{d}] = r; }}"
                )
            }
            "zip1" => return self.v_shuffle(i, |j, _| (j % 2, j / 2)).map(Some),
            "zip2" => return self.v_shuffle(i, |j, n| (j % 2, n / 2 + j / 2)).map(Some),
            "uzp1" => {
                return self
                    .v_shuffle(i, |j, n| (j / (n / 2), j % (n / 2) * 2))
                    .map(Some);
            }
            "uzp2" => {
                return self
                    .v_shuffle(i, |j, n| (j / (n / 2), j % (n / 2) * 2 + 1))
                    .map(Some);
            }
            "trn1" => return self.v_shuffle(i, |j, _| (j % 2, j - j % 2)).map(Some),
            "trn2" => return self.v_shuffle(i, |j, _| (j % 2, j - j % 2 + 1)).map(Some),
            "rev16" | "rev32" | "rev64" => {
                if i.op(0)?.vas == Arm64Vas::ARM64_VAS_INVALID {
                    return Ok(None); // Scalar GP `rev16` / `rev32` belong to `emit/integer.rs`.
                }
                let bits = self.vinfo(i.op(0)?)?.0;
                let container = i.mnemonic[3..]
                    .parse::<u32>()
                    .map_err(|_| unsupported("reverse"))?;
                let per = container / bits;
                return self
                    .v_shuffle(i, move |j, _| (0, j / per * per + per - 1 - j % per))
                    .map(Some);
            }
            "tbl" => {
                let (_, n) = self.vinfo(i.op(0)?)?;
                let tables = &i.operands[1..i.operands.len() - 1];
                let idx = self.reg_at(i, i.operands.len() - 1)?.index()?;
                let cp = tables
                    .iter()
                    .enumerate()
                    .map(|(k, o)| {
                        Ok(format!(
                            "std::memcpy(t_ + {}, &c.v[{}], 16);",
                            16 * k,
                            self.reg(o)?.index()?
                        ))
                    })
                    .collect::<Result<Vec<_>>>()?
                    .join(" ");
                format!(
                    "{{ uint8_t t_[64]; {cp} nx::V128 I_ = c.v[{idx}]; nx::V128 r = nx::vzero(); for (int k = 0; k < {n}; k++) r.u8[k] = I_.u8[k] < {} ? t_[I_.u8[k]] : 0; c.v[{d}] = r; }}",
                    16 * tables.len()
                )
            }
            _ => return Ok(None),
        };
        Ok(Some(stmt))
    }

    /// Emits horizontal across-vector reductions (`addv`, `uaddlv`, `umaxv`, `smaxv`, `fmaxnmv`,
    /// `fminnmv`) writing scalar lane 0 of `c.v[d]` and zeroing upper bits.
    fn neon_across_vector(&self, i: &Instruction<'_>, d: u8, a: u8) -> Result<Option<String>> {
        let stmt = match i.mnemonic {
            "addv" | "uaddlv" => {
                let (bits, n) = self.vinfo(i.op(1)?)?;
                let out = if i.mnemonic == "uaddlv" {
                    bits * 2
                } else {
                    bits
                };
                format!(
                    "{{ uint64_t s_ = 0; for (int k = 0; k < {n}; k++) s_ += c.v[{a}].u{bits}[k]; nx::V128 r = nx::vzero(); r.u{out}[0] = uint{out}_t(s_); c.v[{d}] = r; }}"
                )
            }
            "umaxv" => {
                let (bits, n) = self.vinfo(i.op(1)?)?;
                format!(
                    "{{ uint{bits}_t s_ = 0; for (int k = 0; k < {n}; k++) s_ = c.v[{a}].u{bits}[k] > s_ ? c.v[{a}].u{bits}[k] : s_; nx::V128 r = nx::vzero(); r.u{bits}[0] = s_; c.v[{d}] = r; }}"
                )
            }
            "smaxv" => {
                let (bits, n) = self.vinfo(i.op(1)?)?;
                format!(
                    "{{ int{bits}_t s_ = c.v[{a}].s{bits}[0]; for (int k = 1; k < {n}; k++) s_ = c.v[{a}].s{bits}[k] > s_ ? c.v[{a}].s{bits}[k] : s_; nx::V128 r = nx::vzero(); r.s{bits}[0] = s_; c.v[{d}] = r; }}"
                )
            }
            "fmaxnmv" | "fminnmv" => {
                let op = if i.mnemonic == "fmaxnmv" {
                    "fmaxnm"
                } else {
                    "fminnm"
                };
                format!(
                    "{{ nx::V128 S = c.v[{a}]; float s_ = nx::{op}(nx::{op}(S.f32[0], S.f32[1]), nx::{op}(S.f32[2], S.f32[3])); nx::V128 r = nx::vzero(); r.f32[0] = s_; c.v[{d}] = r; }}"
                )
            }
            _ => return Ok(None),
        };
        Ok(Some(stmt))
    }
}
