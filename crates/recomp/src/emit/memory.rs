//! Scalar and pair memory loads, stores, addressing modes, and acquire/release/exclusive atomics.
//!
//! # Purpose & Why It Exists
//! Because `acnh_runtime::memory` reserves the Switch's 39-bit virtual address space directly inside
//! the host process, every guest address `a` is already a valid host virtual pointer. Memory loads
//! (`nx::ld<T>(a)`) and stores (`nx::st<T>(a, val)`) therefore compile down to single unaligned-safe
//! host memory dereferences (`memcpy` / native load-store) with zero page-table lookup overhead!
//!
//! # Subtle ARMv8 Semantics Preserved Here
//! - **Pair Load Ordering (`ldp x0, x1, [x0], #16`)**: `ldp` reads *both* memory words into
//!   temporaries `v0`, `v1` and applies base writeback *before* writing destination registers, so
//!   cases where a destination overlaps the base register (or an exception occurs mid-access)
//!   observe exact architectural order.
//! - **Constrained Unpredictable Writeback**: Single-register `ldr x0, [x0], #8` where destination
//!   equals the writeback base register is architecturally constrained-unpredictable in ARMv8 and
//!   explicitly rejected (`"load writeback to base"`).
//! - **Scalar SIMD Zero-Extension**: Loading an 8/16/32/64-bit scalar into a `B`/`H`/`S`/`D` SIMD
//!   register (`ldr s0, [x1]`) zeroes the upper bits of the 128-bit `V` register (`nx::vzero()`).

use super::{hex_signed, unsupported, Emitter, Instruction, Reg, Result, B};
use capstone::arch::arm64::{
    Arm64Extender, Arm64OpMem, Arm64Operand, Arm64OperandType, Arm64Shift,
};

impl Emitter<'_> {
    /// Emits C++ for scalar (`ldr*`/`str*`/`ldur*`/`stur*`), PC-relative literal (`ldr reg, label`),
    /// and register-pair (`ldp`/`ldnp`/`ldpsw`/`stp`/`stnp`) transfers, falling through to
    /// [`Self::atomic`] for acquire/release and load/store-exclusive mnemonics.
    pub(super) fn memory(&self, i: &Instruction<'_>) -> Result<Option<String>> {
        let (size, signed, store, pair) = match i.mnemonic {
            "ldr" | "ldur" => (None, false, false, false),
            "ldrb" | "ldurb" => (Some(1), false, false, false),
            "ldrh" | "ldurh" => (Some(2), false, false, false),
            "ldrsb" | "ldursb" => (Some(1), true, false, false),
            "ldrsh" | "ldursh" => (Some(2), true, false, false),
            "ldrsw" | "ldursw" => (Some(4), true, false, false),
            "str" | "stur" => (None, false, true, false),
            "strb" | "sturb" => (Some(1), false, true, false),
            "strh" | "sturh" => (Some(2), false, true, false),
            "ldp" | "ldnp" => (None, false, false, true),
            "ldpsw" => (Some(4), true, false, true),
            "stp" | "stnp" => (None, false, true, true),
            _ => return self.atomic(i),
        };
        let Some(at) = i
            .operands
            .iter()
            .position(|op| matches!(op.op_type, Arm64OperandType::Mem(_)))
        else {
            // PC-relative literal load (`ldr x0, #offset` -> `NXB + offset`).
            let d = self.reg_at(i, 0)?;
            let addr = hex_signed(i.immediate(i.operands.len() - 1)?);
            return Ok(Some(load(
                d,
                &format!("{B} + {addr}ull"),
                size.unwrap_or(d.bits / 8),
                signed,
            )?));
        };
        let regs: Vec<_> = i.operands[..at]
            .iter()
            .map(|op| self.reg(op))
            .collect::<Result<_>>()?;
        let first = *regs
            .first()
            .ok_or_else(|| unsupported("missing register"))?;
        let size = size.unwrap_or(first.bits / 8);
        let memo = i.op(at)?;
        let Arm64OperandType::Mem(mem) = memo.op_type else {
            unreachable!()
        };
        let base = self.reg_id(mem.base())?.index()?;
        let (address, writeback) = self.address(i, memo, mem, i.operands.get(at + 1))?;
        let mut parts = vec![format!("uint64_t a = {address};")];
        if store {
            for (k, r) in regs.iter().enumerate() {
                let addr = if k == 0 {
                    "a".to_owned()
                } else {
                    format!("a + {}", k as u32 * size)
                };
                parts.push(store_value(*r, &addr, size)?);
            }
            parts.extend(writeback);
        } else if pair {
            let t = memory_type(size, signed);
            for k in 0..regs.len() {
                parts.push(format!("auto v{k} = nx::ld<{t}>(a + {});", k as u32 * size));
            }
            parts.extend(writeback);
            for (k, r) in regs.iter().enumerate() {
                parts.push(load_result(*r, &format!("v{k}"), size, signed)?);
            }
        } else {
            if writeback.is_some() && first.gp && first.n == Some(base) {
                return Err(unsupported("load writeback to base"));
            }
            parts.extend(writeback);
            parts.push(load(first, "a", size, signed)?);
        }
        Ok(Some(format!("{{ {} }}", parts.join(" "))))
    }

    /// Computes `(effective_address_expr, optional_base_writeback_stmt)` for an ARM64 memory operand:
    /// - Base + optional extended/shifted index register (`[xBase, wIdx, sxtw #2]`),
    /// - Post-index (`[xBase], #imm` or `[xBase], xInc` -> accesses `xBase`, then adds `inc`), or
    /// - Signed/unsigned displacement with optional pre-index writeback (`[xBase, #disp]!`).
    pub(super) fn address(
        &self,
        i: &Instruction<'_>,
        operand: &Arm64Operand,
        mem: Arm64OpMem,
        after: Option<&Arm64Operand>,
    ) -> Result<(String, Option<String>)> {
        let base = self.reg_id(mem.base())?.index()?;
        let mut addr = format!("c.x[{base}]");
        if mem.index().0 != 0 {
            use Arm64Extender::*;
            let index = self.reg_id(mem.index())?.read()?;
            let mut index = match operand.ext {
                ARM64_EXT_SXTW => format!("uint64_t(int64_t(int32_t({index})))"),
                ARM64_EXT_UXTW => format!("uint64_t(uint32_t({index}))"),
                ARM64_EXT_SXTX => format!("uint64_t({index})"),
                _ => index,
            };
            if let Arm64Shift::Lsl(n) = operand.shift {
                if n != 0 {
                    index = format!("(uint64_t({index}) << {n})");
                }
            }
            addr.push_str(&format!(" + uint64_t({index})"));
        }
        if let Some(post) = after {
            let inc = match post.op_type {
                Arm64OperandType::Imm(v) => Some(format!("{:#x}ull", v as u64)),
                Arm64OperandType::Reg(id) => Some(self.reg_id(id)?.read()?),
                _ => None,
            };
            if let Some(inc) = inc {
                return Ok((addr, Some(format!("c.x[{base}] += {inc};"))));
            }
        }
        if mem.disp() != 0 {
            addr.push_str(&format!(" + {:#x}ull", i64::from(mem.disp()) as u64));
        }
        let writeback = i.writeback.then(|| format!("c.x[{base}] = a;"));
        Ok((addr, writeback))
    }

    /// Emits C++ for ARMv8.0 one-way barrier atomics (`ldar*` load-acquire, `stlr*` store-release)
    /// and LL/SC exclusives (`ldxr*`/`ldaxr*` and `stxr*`/`stlxr*` paired with `c`'s exclusive
    /// monitor reservation).
    fn atomic(&self, i: &Instruction<'_>) -> Result<Option<String>> {
        let op = match i.mnemonic {
            "ldar" | "ldarb" | "ldarh" => "ld_acq",
            "stlr" | "stlrb" | "stlrh" => "st_rel",
            "ldaxr" | "ldaxrb" | "ldaxrh" | "ldxr" | "ldxrb" | "ldxrh" => "ldxr",
            "stlxr" | "stlxrb" | "stlxrh" | "stxr" | "stxrb" | "stxrh" => "stxr",
            _ => return Ok(None),
        };
        let mem = i
            .operands
            .iter()
            .find_map(|op| match op.op_type {
                Arm64OperandType::Mem(mem) => Some(mem),
                _ => None,
            })
            .ok_or_else(|| unsupported("expected memory operand"))?;
        let base = self.reg_id(mem.base())?.index()?;
        let d = self.reg_at(i, 0)?;
        // Note: on `stxr wStatus, xVal, [xBase]`, operand 0 is the 0/1 status destination `Ws` and
        // operand 1 is the stored value `Xt`!
        let value = if op == "stxr" { self.reg_at(i, 1)? } else { d };
        let bits = match i.mnemonic.as_bytes().last() {
            Some(b'b') => 8,
            Some(b'h') => 16,
            _ => value.bits,
        };
        let v = value.read()?;
        let statement = match op {
            "ld_acq" => d.write(format!("nx::ld_acq<uint{bits}_t>(c.x[{base}])"))?,
            "st_rel" => format!("nx::st_rel<uint{bits}_t>(c.x[{base}], uint{bits}_t({v}));"),
            "ldxr" => d.write(format!("nx::ldxr<uint{bits}_t>(c, c.x[{base}])"))?,
            _ => d.write(format!(
                "nx::stxr<uint{bits}_t>(c, c.x[{base}], uint{bits}_t({v}))"
            ))?,
        };
        Ok(Some(statement))
    }
}

/// Maps `(byte_size, is_signed)` onto its C++ scalar or 128-bit vector type (`uint32_t`, `int16_t`,
/// `nx::V128`, etc.).
fn memory_type(size: u32, signed: bool) -> String {
    match (size, signed) {
        (16, _) => "nx::V128".to_owned(),
        (_, true) => format!("int{}_t", size * 8),
        (_, false) => format!("uint{}_t", size * 8),
    }
}

/// Writes an already-loaded `value` expression into GP or SIMD destination register `r`, applying
/// sign extension (`ldrsw`, `ldrsh`, `ldrsb`) or SIMD upper-lane zeroing as required.
fn load_result(r: Reg, value: &str, size: u32, signed: bool) -> Result<String> {
    if r.gp {
        if signed {
            let bits = r.bits;
            return r.write(format!("uint{bits}_t(int{bits}_t({value}))"));
        }
        return r.write(value);
    }
    let n = r.index()?;
    if size == 16 {
        Ok(format!("c.v[{n}] = {value};"))
    } else {
        let bits = size * 8;
        Ok(format!(
            "{{ nx::V128 t_ = nx::vzero(); t_.u{bits}[0] = {value}; c.v[{n}] = t_; }}"
        ))
    }
}

/// Emits `nx::ld<T>(addr)` assigned into register `r`.
fn load(r: Reg, addr: &str, size: u32, signed: bool) -> Result<String> {
    load_result(
        r,
        &format!("nx::ld<{}>({addr})", memory_type(size, signed)),
        size,
        signed,
    )
}

/// Emits `nx::st<T>(addr, val)` reading `size` bytes from GP or SIMD source register `r`.
fn store_value(r: Reg, addr: &str, size: u32) -> Result<String> {
    if r.gp {
        let v = r.read()?;
        let bits = size * 8;
        return Ok(format!("nx::st<uint{bits}_t>({addr}, uint{bits}_t({v}));"));
    }
    let n = r.index()?;
    if size == 16 {
        Ok(format!("nx::st<nx::V128>({addr}, c.v[{n}]);"))
    } else {
        let bits = size * 8;
        Ok(format!(
            "nx::st<uint{bits}_t>({addr}, c.v[{n}].u{bits}[0]);"
        ))
    }
}
