//! AdvSIMD multi-structure interleaved loads and stores (`ld1`–`ld4`, `st1`–`st4`, `ld1r`–`ld4r`).
//!
//! # Purpose & Why It Exists
//! Audio DSP, RGBA pixel unpacking, and matrix/quaternion math in Switch games frequently use
//! ARMv8's structured SIMD transfers (`ld2`–`ld4` / `st2`–`st4`) to de-interleave or interleave
//! AoS (Array-of-Structures, e.g. `R,G,B,A, R,G,B,A`) memory directly into SoA (Structure-of-Arrays)
//! SIMD registers (`v0 = R...`, `v1 = G...`, `v2 = B...`, `v3 = A...`).
//!
//! Two subtle ARMv8 invariants handled here:
//! 1. **Aliased Multi-Register Loads (`commits`)**: When `ld2`–`ld4` loads into registers, staging
//!    into temporaries `t0..tN` before committing `c.v[reg] = t<slot>` prevents partial clobbers if
//!    anything aliases or inspects intermediate state.
//! 2. **Capstone Implicit Post-Index Quirk**: On certain post-indexed structured forms (such as
//!    `ld1 {v0.16b, v1.16b}, [x0]` with implicit stride post-increment), Capstone sets
//!    `insn.writeback = true` without appending an explicit immediate operand after `[x0]`. Lines
//!    38–49 compute the exact byte stride (`per_register * registers.len()`) from the vector
//!    arrangement so `xBase` advances accurately.

use super::{unsupported, Emitter, Instruction, Result};
use capstone::arch::arm64::Arm64OperandType;

impl Emitter<'_> {
    /// Emits C++ for AdvSIMD structured memory transfers:
    /// - Single-lane indexed (`ld1 {v0.s}[2], [x0]` / `st3 {v0.h, v1.h, v2.h}[1], [x0]`),
    /// - Replicating load-all-lanes (`ld1r`–`ld4r`),
    /// - Contiguous `ld1`/`st1` (`std::memcpy` per vector register, clearing bits `127:64` on 64-bit
    ///   `D`-arrangement loads), and
    /// - Strided de-interleaving / interleaving loops (`ld2`–`ld4` / `st2`–`st4`).
    pub(super) fn structured(&self, i: &Instruction<'_>) -> Result<Option<String>> {
        let (store, structures, replicate) = match i.mnemonic.as_bytes() {
            [b'l', b'd', n @ b'1'..=b'4'] => (false, n - b'0', false),
            [b's', b't', n @ b'1'..=b'4'] => (true, n - b'0', false),
            [b'l', b'd', n @ b'1'..=b'4', b'r'] => (false, n - b'0', true),
            _ => return Ok(None),
        };
        let (at, operand, mem) = i
            .operands
            .iter()
            .enumerate()
            .find_map(|(index, operand)| match operand.op_type {
                Arm64OperandType::Mem(mem) => Some((index, operand, mem)),
                _ => None,
            })
            .ok_or_else(|| unsupported("expected memory operand"))?;
        let registers = i.operands[..at]
            .iter()
            .map(|operand| self.reg(operand)?.index())
            .collect::<Result<Vec<_>>>()?;
        let first = i.op(0)?;
        let (bits, lanes) = self.vinfo(first)?;
        let after = i.operands.get(at + 1);
        let (mut address, mut writeback) = self.address(i, operand, mem, after)?;
        let element = bits / 8;
        let size = element * lanes;
        if i.writeback && after.is_none() {
            // Capstone omits the implicit byte-count post-index operand on register-list `ldN`/`stN`
            // forms without an explicit register offset; compute total transferred bytes directly.
            let per_register = if first.vector_index.is_some() || replicate {
                element
            } else {
                size
            };
            let bytes = per_register as usize * registers.len();
            let base = self.reg_id(mem.base())?.index()?;
            address = format!("c.x[{base}]");
            writeback = Some(format!("c.x[{base}] += {bytes};"));
        }
        // Fallback parser when Capstone attaches `[lane]` to the brace list text (`}...[lane]`)
        // instead of `first.vector_index`.
        let lane = first.vector_index.or_else(|| {
            let (_, suffix) = i.op_str.split_once("}[")?;
            suffix.split_once(']')?.0.parse().ok()
        });
        let mut parts = vec![format!("uint64_t a = {address};")];
        let mut commits = Vec::new();
        for (slot, register) in registers.into_iter().enumerate() {
            let offset = slot as u32 * element;
            let lane_address = format!("a + {offset}");
            let statement = if let Some(lane) = lane {
                let value = format!("c.v[{register}].u{bits}[{lane}]");
                if store {
                    format!("nx::st<uint{bits}_t>({lane_address}, {value});")
                } else {
                    format!("{value} = nx::ld<uint{bits}_t>({lane_address});")
                }
            } else if replicate {
                format!(
                    "{{ uint{bits}_t e_ = nx::ld<uint{bits}_t>({lane_address}); nx::V128 r_ = nx::vzero(); for (int j = 0; j < {lanes}; j++) r_.u{bits}[j] = e_; c.v[{register}] = r_; }}"
                )
            } else if structures == 1 {
                let offset = slot as u32 * size;
                if store {
                    format!(
                        "std::memcpy(reinterpret_cast<void*>(a + {offset}), &c.v[{register}], {size});"
                    )
                } else {
                    format!(
                        "{{ nx::V128 r_ = nx::vzero(); std::memcpy(&r_, reinterpret_cast<const void*>(a + {offset}), {size}); c.v[{register}] = r_; }}"
                    )
                }
            } else {
                let address = format!("a + (j * {structures} + {slot}) * {element}");
                if store {
                    format!(
                        "for (int j = 0; j < {lanes}; j++) nx::st<uint{bits}_t>({address}, c.v[{register}].u{bits}[j]);"
                    )
                } else {
                    commits.push(format!("c.v[{register}] = t{slot};"));
                    format!(
                        "nx::V128 t{slot} = nx::vzero(); for (int j = 0; j < {lanes}; j++) t{slot}.u{bits}[j] = nx::ld<uint{bits}_t>({address});"
                    )
                }
            };
            parts.push(statement);
        }
        parts.extend(commits);
        parts.extend(writeback);
        Ok(Some(format!("{{ {} }}", parts.join(" "))))
    }
}
