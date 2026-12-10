//! AArch64-to-C++ function and instruction emitter (`emit`).
//!
//! # Purpose & Why It Exists
//! Once [`crate::analyse`] has partitioned a Switch NSO binary into `[start, end)` function spans
//! and recovered jump-table targets, `Emitter` translates each 32-bit AArch64 instruction into an
//! equivalent, portable C++20 statement operating on `nx::CPU` (`runtime/include/nx/cpu.h`).
//!
//! # Key Architectural Techniques
//! 1. **Batched Capstone Disassembly (`DECODE_RUN`)**: Disassembling one 4-byte word per FFI call
//!    into Capstone incurs heavy allocation overhead. `Emitter::function` hands Capstone chunks of
//!    up to 1,024 words (`4 KiB`) at once, resuming past any undecodable inline data words by
//!    emitting an `nx::unimpl(...)` trap only if execution ever reaches that address.
//! 2. **`setjmp` / `longjmp` Emulation via C++ Exceptions**: Because AArch64 code has been compiled
//!    into native host C++ stack frames, a guest `longjmp` cannot simply overwrite the host CPU's
//!    `SP` and `PC` registers! Whenever `Emitter::branch` detects a call to `setjmp` (`_setjmp` /
//!    `__setjmp`), it wraps the function body in a `for (;;) { try { ... } catch (const nx::LongJmp&) }`
//!    dispatcher that saves guest state in `nx::JmpState` and resumes at the post-`setjmp` `L_<addr>`
//!    label when `longjmp` throws `nx::LongJmp`.
//! 3. **Base-Independent `switch` Labels (`NXB`)**: Indirect jump tables switch on
//!    `uint64_t((r) - NXB)` (the module-relative offset) rather than absolute virtual addresses so
//!    C++ `case` labels remain compile-time constants even on platforms (like iOS) where `NX_BASE`
//!    is chosen dynamically at process launch.
//! 4. **Post-Emission Local Register Promotion (`regcache`)**: Individual instruction emitters
//!    write uniform `c.x[n]`, `c.v[n]`, and `c.nf`/`zf`/`cf`/`vf` accesses first; `regcache` then
//!    rewrites hot registers into C++ local variables in one clean pass over the function's lines.

mod extension;
mod fp;
mod integer;
mod memory;
mod neon;
mod neon_wide;
mod regcache;
mod structured;

pub use regcache::CacheOptions;

use crate::{
    analyse::{Analysis, Function},
    clobbers::Clobbers,
    Module,
};
use capstone::arch::arm64::{
    self, Arm64CC, Arm64Extender, Arm64Operand, Arm64OperandType, Arm64Shift,
};
use capstone::{prelude::*, Insn};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

/// C preprocessor macro defined in `funcs.h` expanding to `(NX_BASE + module_offset)`.
const B: &str = "NXB";

/// Maximum 32-bit instruction words passed to `Capstone::disasm_all` in one batch (`4 KiB`),
/// bounding Capstone's per-call FFI buffer allocation while amortizing call overhead.
const DECODE_RUN: usize = 1024;

/// Per-emitter instrumentation hooks and local register-cache settings.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Module-relative instruction addresses where `nx_hook(c, addr)` should be injected before the
    /// instruction executes (used by `games/acnh/hooks-*.txt`).
    pub hooks: BTreeSet<u64>,
    /// Module-relative function entry addresses where stack-pointer updates append `nx::trace_sp`.
    pub trace_sp: BTreeSet<u64>,
    /// Controls which register classes (`xN`, `vN`, `NZCV` flags) are promoted to C++ locals.
    pub cache: CacheOptions,
}

/// Errors produced while decoding or translating an AArch64 instruction or function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Capstone engine initialization or disassembly error.
    Decoder(capstone::Error),
    /// The 32-bit word is not a valid AArch64 instruction.
    Undecodable,
    /// Valid instruction form not yet implemented by any emitter sub-module (becomes `nx::unimpl`
    /// inside full function builds, or fails single-instruction differential tests).
    Unsupported(String),
    /// `Function` `[start, end)` bounds are unaligned or fall outside `Module::image`.
    FunctionRange { start: u64, end: u64 },
    /// Local register-cache rewriting invariant failure.
    Cache(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decoder(e) => write!(f, "{e}"),
            Self::Undecodable => f.write_str("undecodable instruction"),
            Self::Unsupported(reason) | Self::Cache(reason) => f.write_str(reason),
            Self::FunctionRange { start, end } => {
                write!(f, "invalid function range {start:#x}..{end:#x}")
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<capstone::Error> for Error {
    fn from(error: capstone::Error) -> Self {
        Self::Decoder(error)
    }
}

/// Helper constructor for [`Error::Unsupported`].
fn unsupported(reason: &str) -> Error {
    Error::Unsupported(reason.to_owned())
}

type Result<T> = std::result::Result<T, Error>;

/// Running count of translated vs. unimplemented instructions accumulated by an [`Emitter`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Coverage {
    /// Total instructions translated into native C++ statements.
    pub handled: usize,
    /// Unimplemented instruction counts keyed by mnemonic (emitted as `nx::unimpl` traps).
    pub unhandled: BTreeMap<String, usize>,
}

/// Normalized per-instruction view extracted from Capstone's ARM64 detail structure.
struct Instruction<'a> {
    /// Instruction mnemonic (e.g. `"add"`, `"ldp"`, `"fadd"`).
    mnemonic: &'a str,
    /// Raw formatted operand text from Capstone (retained for inline assembly comments and fallbacks).
    op_str: &'a str,
    /// Module-relative byte address of this instruction.
    address: u64,
    /// Raw 32-bit little-endian instruction word (used directly for `MRS`/`MSR` system registers).
    word: u32,
    /// Structured ARM64 operands decoded by Capstone.
    operands: Vec<Arm64Operand>,
    /// Condition code suffix (`EQ`, `NE`, `HI`, `LT`, etc.) for conditional instructions.
    cc: Arm64CC,
    /// `true` when the instruction uses pre-index or post-index base-register writeback.
    writeback: bool,
}

impl Instruction<'_> {
    /// Borrows the `index`-th structured operand, returning [`Error::Unsupported`] if absent.
    fn op(&self, index: usize) -> Result<&Arm64Operand> {
        self.operands
            .get(index)
            .ok_or_else(|| unsupported("missing operand"))
    }

    /// Extracts an integer immediate (`Arm64OperandType::Imm`) at `index`.
    fn immediate(&self, index: usize) -> Result<i64> {
        match self.op(index)?.op_type {
            Arm64OperandType::Imm(value) => Ok(value),
            _ => Err(unsupported("expected immediate")),
        }
    }

    /// Translates `self.cc` into a C++ boolean expression over the guest `NZCV` flags (`c.nf`,
    /// `c.zf`, `c.cf`, `c.vf`).
    fn cond(&self) -> Result<&'static str> {
        use Arm64CC::*;
        Ok(match self.cc {
            ARM64_CC_EQ => "c.zf",
            ARM64_CC_NE => "!c.zf",
            ARM64_CC_HS => "c.cf",
            ARM64_CC_LO => "!c.cf",
            ARM64_CC_MI => "c.nf",
            ARM64_CC_PL => "!c.nf",
            ARM64_CC_VS => "c.vf",
            ARM64_CC_VC => "!c.vf",
            ARM64_CC_HI => "(c.cf && !c.zf)",
            ARM64_CC_LS => "(!c.cf || c.zf)",
            ARM64_CC_GE => "(c.nf == c.vf)",
            ARM64_CC_LT => "(c.nf != c.vf)",
            ARM64_CC_GT => "(!c.zf && c.nf == c.vf)",
            ARM64_CC_LE => "(c.zf || c.nf != c.vf)",
            ARM64_CC_AL | ARM64_CC_NV => "true",
            ARM64_CC_INVALID => return Err(unsupported("condition")),
        })
    }
}

/// Parsed AArch64 architectural register reference (`X0`–`X30`, `W0`–`W30`, `SP`/`WSP`, `XZR`/`WZR`,
/// or scalar/SIMD `B`/`H`/`S`/`D`/`Q`/`V` registers).
#[derive(Clone, Copy)]
struct Reg {
    /// Architectural index (`0..=31`, where `31` in general-purpose mode represents `SP`; `None`
    /// represents the hardwired zero register `XZR`/`WZR`).
    n: Option<u8>,
    /// Access width in bits (`8`, `16`, `32`, `64`, or `128`).
    bits: u32,
    /// `true` for general-purpose integer/stack registers (`c.x[...]`), `false` for SIMD/FP (`c.v[...]`).
    gp: bool,
}

impl Reg {
    /// Parses a Capstone register name (`"x0"`, `"w19"`, `"sp"`, `"xzr"`, `"v4"`, `"s2"`, etc.).
    fn parse(name: &str) -> Result<Self> {
        let (n, bits, gp) = match name {
            "sp" => (Some(31), 64, true),
            "wsp" => (Some(31), 32, true),
            "xzr" => (None, 64, true),
            "wzr" => (None, 32, true),
            "fp" => (Some(29), 64, true),
            "lr" => (Some(30), 64, true),
            _ => {
                let Some((kind, index)) = name.split_at_checked(1) else {
                    return Err(unsupported("register without a name"));
                };
                let (bits, gp) = match kind {
                    "x" => (64, true),
                    "w" => (32, true),
                    "b" => (8, false),
                    "h" => (16, false),
                    "s" => (32, false),
                    "d" => (64, false),
                    "q" | "v" => (128, false),
                    _ => return Err(unsupported(&format!("register {name}"))),
                };
                let index: u8 = index
                    .parse()
                    .map_err(|_| unsupported(&format!("register {name}")))?;
                (Some(index), bits, gp)
            }
        };
        Ok(Self { n, bits, gp })
    }

    /// Returns the numeric register index (`0..=31`), rejecting `XZR`/`WZR` (`None`).
    fn index(self) -> Result<u8> {
        self.n
            .ok_or_else(|| unsupported("expected a numbered register"))
    }

    /// Emits a C++ rvalue reading this general-purpose register (`0` for `XZR`/`WZR`, truncated to
    /// `uint32_t` for 32-bit `Wn` views).
    fn read(self) -> Result<String> {
        if !self.gp {
            return Err(unsupported("no handler"));
        }
        Ok(match (self.n, self.bits) {
            (None, 64) => "0ull".to_owned(),
            (None, _) => "0u".to_owned(),
            (Some(n), 64) => format!("c.x[{n}]"),
            (Some(n), _) => format!("uint32_t(c.x[{n}])"),
        })
    }

    /// Emits a C++ statement writing `expr` into this general-purpose register.
    ///
    /// Note that in ARMv8, every 32-bit write to `Wn` **zero-extends** into the full 64-bit `Xn`
    /// register (`c.x[n] = uint32_t(expr);`), while writes to `XZR`/`WZR` discard the result via
    /// `(void)(expr);`.
    fn write(self, expr: impl fmt::Display) -> Result<String> {
        if !self.gp {
            return Err(unsupported("no handler"));
        }
        let bits = self.bits;
        Ok(match self.n {
            Some(n) => format!("c.x[{n}] = uint{bits}_t({expr});"),
            None => format!("(void)({expr});"),
        })
    }
}

/// Returns an unsigned bitmask with the lowest `bits` (`1..=64`) set.
fn width_mask(bits: u32) -> u64 {
    if bits == 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

/// Formats a signed 64-bit offset as hexadecimal (`0x...` or `-0x...`).
fn hex_signed(value: i64) -> String {
    if value < 0 {
        format!("-{:#x}", value.unsigned_abs())
    } else {
        format!("{value:#x}")
    }
}

/// Mutable per-function state accumulated while emitting instructions so only actually referenced
/// `L_<ADDR>` branch targets and `setjmp` recovery sites are emitted.
#[derive(Default)]
struct FunctionState {
    /// Intra-function instruction addresses targeted by at least one `goto L_<ADDR>;`.
    labels: BTreeSet<u64>,
    /// Return addresses (`bl_addr + 4`) following direct calls to `setjmp` / `_setjmp` / `__setjmp`.
    setjmp_sites: Vec<u64>,
}

/// Per-worker AArch64-to-C++ code generator holding its own `Capstone` disassembler handle and
/// instruction-coverage counters.
pub struct Emitter<'a> {
    module: &'a Module,
    analysis: &'a Analysis,
    prefix: &'a str,
    decoder: Capstone,
    entries: BTreeSet<u64>,
    /// Hook, stack-trace, and register-cache configuration.
    pub options: Options,
    /// Accumulated counts of handled and unhandled instructions emitted by this worker.
    pub coverage: Coverage,
    /// Inter-procedural callee-saved clobber table from [`crate::clobbers::analyze`] (`None`
    /// conservatively reloads every register after every call).
    pub clobbers: Option<Arc<Clobbers>>,
}

impl<'a> Emitter<'a> {
    /// Creates a new `Emitter` for `module` using C++ symbol prefix `prefix` (e.g. `"main"`).
    pub fn new(module: &'a Module, analysis: &'a Analysis, prefix: &'a str) -> Result<Self> {
        let decoder = Capstone::new()
            .arm64()
            .mode(arm64::ArchMode::Arm)
            .detail(true)
            .build()?;
        let entries = analysis.functions.iter().map(|f| f.start).collect();
        Ok(Self {
            module,
            analysis,
            prefix,
            decoder,
            entries,
            options: Options::default(),
            coverage: Coverage::default(),
            clobbers: None,
        })
    }

    /// Formats the canonical C++ identifier for the guest function starting at `address`.
    pub fn function_name(&self, address: u64) -> String {
        format!("{}_{address:08X}", self.prefix)
    }

    /// Resolves a Capstone [`RegId`] into a typed [`Reg`].
    fn reg_id(&self, id: RegId) -> Result<Reg> {
        Reg::parse(
            &self
                .decoder
                .reg_name(id)
                .ok_or_else(|| unsupported("register without a name"))?,
        )
    }

    /// Extracts a register from an [`Arm64Operand`].
    fn reg(&self, op: &Arm64Operand) -> Result<Reg> {
        match op.op_type {
            Arm64OperandType::Reg(id) => self.reg_id(id),
            _ => Err(unsupported("expected register")),
        }
    }

    /// Extracts the `index`-th operand of `insn` as a [`Reg`].
    fn reg_at(&self, insn: &Instruction<'_>, index: usize) -> Result<Reg> {
        self.reg(insn.op(index)?)
    }

    /// Emits a C++ rvalue reading the general-purpose register at operand `index`.
    fn read(&self, insn: &Instruction<'_>, index: usize) -> Result<String> {
        self.reg_at(insn, index)?.read()
    }

    /// Emits a `bits`-wide C++ rvalue for an immediate or a shifted/extended source register
    /// (`UXTB`/`UXTH`/`UXTW`/`UXTX`/`SXTB`/`SXTH`/`SXTW`/`SXTX` and `LSL`/`LSR`/`ASR`/`ROR`).
    fn read_shifted(&self, op: &Arm64Operand, bits: u32) -> Result<String> {
        if let Arm64OperandType::Imm(value) = op.op_type {
            let value = match op.shift {
                Arm64Shift::Lsl(n) => (value as u64).wrapping_shl(n),
                _ => value as u64,
            } & width_mask(bits);
            return Ok(format!("uint{bits}_t({value:#x}ull)"));
        }
        let value = self.reg(op)?.read()?;
        use Arm64Extender::*;
        let extended = match op.ext {
            ARM64_EXT_UXTB => Some(("uint8_t", false)),
            ARM64_EXT_UXTH => Some(("uint16_t", false)),
            ARM64_EXT_UXTW => Some(("uint32_t", false)),
            ARM64_EXT_UXTX => Some(("uint64_t", false)),
            ARM64_EXT_SXTB => Some(("int8_t", true)),
            ARM64_EXT_SXTH => Some(("int16_t", true)),
            ARM64_EXT_SXTW => Some(("int32_t", true)),
            ARM64_EXT_SXTX => Some(("int64_t", true)),
            ARM64_EXT_INVALID => None,
        };
        if let Some((src, signed)) = extended {
            let mid = if signed { "int" } else { "uint" };
            let extended = format!("uint{bits}_t({mid}{bits}_t({src}({value})))");
            return Ok(match op.shift {
                Arm64Shift::Lsl(n) if n != 0 => format!("uint{bits}_t({extended} << {n})"),
                _ => extended,
            });
        }
        use Arm64Shift::*;
        Ok(match op.shift {
            Lsl(n) if n != 0 => format!("uint{bits}_t(uint{bits}_t({value}) << {n})"),
            Lsr(n) if n != 0 => format!("uint{bits}_t(uint{bits}_t({value}) >> {n})"),
            Asr(n) if n != 0 => format!("uint{bits}_t(int{bits}_t({value}) >> {n})"),
            Ror(n) if n != 0 => format!("nx::ror{bits}({value}, {n})"),
            Msl(n) if n != 0 => return Err(unsupported("shift")),
            _ => format!("uint{bits}_t({value})"),
        })
    }

    /// Unpacks a Capstone [`Insn`] into our [`Instruction`] representation.
    ///
    /// Note: `MRS` and `MSR` may reference implementation-defined system registers whose Capstone
    /// operand detail varies across versions, so [`Self::system`] decodes their register and 16-bit
    /// system-register fields directly from `word`.
    fn instruction_details<'i>(&self, decoded: &'i Insn<'_>, word: u32) -> Result<Instruction<'i>> {
        let mnemonic = decoded.mnemonic().unwrap_or("");
        let op_str = decoded.op_str().unwrap_or("");
        let address = decoded.address();
        if matches!(mnemonic, "mrs" | "msr") {
            return Ok(Instruction {
                mnemonic,
                op_str,
                address,
                word,
                operands: Vec::new(),
                cc: Arm64CC::ARM64_CC_INVALID,
                writeback: false,
            });
        }
        let detail = self.decoder.insn_detail(decoded)?;
        let arch = detail.arch_detail();
        let arm64 = arch.arm64().ok_or(Error::Undecodable)?;
        Ok(Instruction {
            mnemonic,
            op_str,
            address,
            word,
            operands: arm64.operands().collect(),
            cc: arm64.cc(),
            writeback: arm64.writeback(),
        })
    }

    /// Emits a single C++ statement for raw 32-bit instruction `word` at `address` inside `f`,
    /// bypassing assembly comments, hooks, and local register caching.
    ///
    /// Used directly by unit tests (`tests/emit.rs`) and the Unicorn differential execution oracle
    /// (`tests/difftest.py`).
    pub fn instruction(&self, f: &Function, address: u64, word: u32) -> Result<String> {
        let bytes = word.to_le_bytes();
        let decoded = self.decoder.disasm_count(&bytes, address, 1)?;
        let decoded = decoded.iter().next().ok_or(Error::Undecodable)?;
        let info = self.instruction_details(decoded, word)?;
        self.statement(f, &info, &mut FunctionState::default())
    }

    /// Translates an entire guest [`Function`] `[f.start, f.end)` into a complete C++ function
    /// definition, injecting labels, `setjmp` exception frames, fall-through tail calls, and local
    /// register caching (`regcache::apply_with`).
    pub fn function(&mut self, f: &Function) -> Result<String> {
        let start = usize::try_from(f.start).ok();
        let end = usize::try_from(f.end).ok();
        let bytes = match start.zip(end) {
            Some((start, end)) if start % 4 == 0 && end % 4 == 0 => {
                self.module.image.get(start..end)
            }
            _ => None,
        }
        .ok_or(Error::FunctionRange {
            start: f.start,
            end: f.end,
        })?;
        let mut state = FunctionState::default();
        let mut body = Vec::new();
        let mut last_terminal = false;

        let words = bytes.as_chunks::<4>().0;
        let mut offset = 0;
        while offset < words.len() {
            let run = &bytes[offset * 4..(offset + DECODE_RUN).min(words.len()) * 4];
            let decoded = self.decoder.disasm_all(run, f.start + offset as u64 * 4)?;
            let count = decoded.len();
            for decoded in decoded.iter() {
                let address = f.start + offset as u64 * 4;
                let word = u32::from_le_bytes(words[offset]);
                offset += 1;
                let insn = self.instruction_details(decoded, word)?;
                let mut stmt = match self.statement(f, &insn, &mut state) {
                    Ok(stmt) => {
                        self.coverage.handled += 1;
                        stmt
                    }
                    Err(Error::Unsupported(error)) => {
                        *self
                            .coverage
                            .unhandled
                            .entry(insn.mnemonic.to_owned())
                            .or_default() += 1;
                        let text = format!("{} {}", insn.mnemonic, insn.op_str).replace('"', "'");
                        format!("nx::unimpl(c, {B} + {address:#x}ull, \"{text}\"); // {error}")
                    }
                    Err(error) => return Err(error),
                };
                if self.options.hooks.contains(&address) {
                    stmt = format!("nx_hook(c, {B} + {address:#x}ull); {stmt}");
                }
                if self.options.trace_sp.contains(&f.start)
                    && (insn
                        .op_str
                        .split(',')
                        .next()
                        .is_some_and(|first| first.contains("sp"))
                        || insn.op_str.contains("[sp") && insn.writeback)
                {
                    stmt.push_str(&format!(" nx::trace_sp(c, {B} + {address:#x}ull);"));
                }
                last_terminal = matches!(insn.mnemonic, "b" | "br" | "ret" | "udf" | "brk")
                    || stmt.ends_with("return; }");
                body.push((
                    address,
                    format!("{stmt} // {} {}", insn.mnemonic, insn.op_str),
                ));
            }
            if count == 0 {
                // Capstone stopped on an undecodable 32-bit word (e.g. embedded data): emit a
                // runtime trap at that address and resume disassembling at `offset + 1`.
                let address = f.start + offset as u64 * 4;
                let word = u32::from_le_bytes(words[offset]);
                body.push((
                    address,
                    format!("nx::unimpl(c, {B} + {address:#x}ull, \"undecodable {word:#010x}\");"),
                ));
                last_terminal = true;
                offset += 1;
            }
        }

        let mut lines = vec![format!(
            "void {}(nx::CPU& NX_RESTRICT c) {{",
            self.function_name(f.start)
        )];
        if self.options.hooks.range(f.start..f.end).next().is_some() {
            lines.push("    void nx_hook(nx::CPU&, uint64_t);".to_owned());
        }
        let setjmps = state.setjmp_sites.len();
        if setjmps != 0 {
            lines.push(format!("    nx::JmpState js_[{setjmps}]; int jr_ = -1;"));
            lines.push("    for (;;) { try {".to_owned());
            let cases: Vec<String> = state
                .setjmp_sites
                .iter()
                .enumerate()
                .map(|(k, address)| format!("case {k}: goto L_{address:X};"))
                .collect();
            lines.push(format!(
                "    switch (jr_) {{ {} default: break; }}",
                cases.join(" ")
            ));
        }
        for (address, stmt) in body {
            if state.labels.contains(&address) {
                lines.push(format!("L_{address:X}:;"));
            }
            lines.push(format!("    {stmt}"));
        }
        // If control can fall off the end of `f` into an adjacent function (because `f` was split
        // at a secondary entrypoint), chain directly into the next function!
        if !last_terminal {
            if self.entries.contains(&f.end) {
                lines.push(format!("    {}(c);", self.function_name(f.end)));
            } else {
                lines.push(format!("    nx::call(c, {B} + {:#x}ull);", f.end));
            }
        }
        if setjmps != 0 {
            lines.extend([
                "    return;".to_owned(),
                "    } catch (const nx::LongJmp& e_) {".to_owned(),
                "        jr_ = -1;".to_owned(),
                format!("        for (int k = 0; k < {setjmps}; k++) if (js_[k].buf == e_.buf) {{ jr_ = k; break; }}"),
                "        if (jr_ < 0) throw;".to_owned(),
                "        js_[jr_].restore(c); c.x[0] = e_.val ? e_.val : 1;".to_owned(),
                "    } }".to_owned(),
            ]);
        }
        lines.push("}".to_owned());
        Ok(regcache::apply_with(&lines, &self.options.cache, self.clobbers.as_deref())?.join("\n"))
    }

    /// Emits an intra-function `goto L_<ADDR>;` when `target` lies inside `[f.start, f.end)`, or a
    /// direct/dynamic tail call (`{ callee(c); return; }`) when branching out of `f`.
    fn goto_or_tail(&self, f: &Function, target: i64, state: &mut FunctionState) -> String {
        if let Ok(address) = u64::try_from(target) {
            if f.start <= address && address < f.end {
                state.labels.insert(address);
                return format!("goto L_{address:X};");
            }
            if self.entries.contains(&address) {
                return format!("{{ {}(c); return; }}", self.function_name(address));
            }
        }
        format!(
            "{{ nx::call(c, {B} + {}ull); return; }}",
            hex_signed(target)
        )
    }

    /// Emits control-flow transfer instructions (`b`, `bl`, `blr`, `br`, `ret`, `cbz`/`cbnz`,
    /// `tbz`/`tbnz`, and `b.<cond>`).
    fn branch(
        &self,
        f: &Function,
        i: &Instruction<'_>,
        state: &mut FunctionState,
    ) -> Result<Option<String>> {
        let result = match i.mnemonic {
            "b" => self.goto_or_tail(f, i.immediate(0)?, state),
            "bl" => {
                let target = i.immediate(0)?;
                let next = i.address + 4;
                let direct = u64::try_from(target).ok();
                if direct.is_some_and(|target| {
                    [
                        &self.analysis.plt,
                        &self.analysis.plt_local,
                        &self.analysis.names,
                    ]
                    .into_iter()
                    .any(|map| {
                        matches!(
                            map.get(&target).map(String::as_str),
                            Some("setjmp" | "_setjmp" | "__setjmp")
                        )
                    })
                }) {
                    let site = state.setjmp_sites.len();
                    state.setjmp_sites.push(next);
                    state.labels.insert(next);
                    format!("js_[{site}].save(c); c.x[0] = 0;")
                } else {
                    let call = match direct.filter(|t| self.entries.contains(t)) {
                        Some(t) => format!("{}(c);", self.function_name(t)),
                        None => format!("nx::call(c, {B} + {}ull);", hex_signed(target)),
                    };
                    format!("c.x[30] = {B} + {next:#x}ull; {call}")
                }
            }
            "blr" => format!(
                "{{ uint64_t t = {}; c.x[30] = {B} + {:#x}ull; nx::call(c, t); }}",
                self.read(i, 0)?,
                i.address + 4
            ),
            "br" => {
                let r = self.read(i, 0)?;
                let targets = self.analysis.br_targets(f, i.address);
                if !targets.is_empty() {
                    let cases: Vec<_> = targets
                        .iter()
                        .map(|&target| {
                            format!(
                                "case {target:#x}ull: {}",
                                self.goto_or_tail(f, target as i64, state)
                            )
                        })
                        .collect();
                    format!(
                        "switch (uint64_t(({r}) - {B})) {{ {} default: nx::call(c, {r}); return; }}",
                        cases.join(" ")
                    )
                } else {
                    format!("{{ nx::call(c, {r}); return; }}")
                }
            }
            // Non-default `ret xN` (`N != 30`, occasionally emitted by hand-written assembly stubs)
            // acts as an indirect tail return to the address in `xN` rather than the C++ caller!
            "ret" if !i.operands.is_empty() && self.reg_at(i, 0)?.n != Some(30) => {
                format!("{{ nx::call(c, {}); return; }}", self.read(i, 0)?)
            }
            "ret" => "return;".to_owned(),
            "cbz" | "cbnz" => {
                let op = if i.mnemonic == "cbz" { "==" } else { "!=" };
                format!(
                    "if ({} {op} 0) {}",
                    self.read(i, 0)?,
                    self.goto_or_tail(f, i.immediate(1)?, state)
                )
            }
            "tbz" | "tbnz" => {
                let op = if i.mnemonic == "tbz" { "==" } else { "!=" };
                format!(
                    "if ((({} >> {}) & 1) {op} 0) {}",
                    self.read(i, 0)?,
                    i.immediate(1)?,
                    self.goto_or_tail(f, i.immediate(2)?, state)
                )
            }
            mnemonic if mnemonic.starts_with("b.") => format!(
                "if ({}) {}",
                i.cond()?,
                self.goto_or_tail(f, i.immediate(0)?, state)
            ),
            _ => return Ok(None),
        };
        Ok(Some(result))
    }

    /// Top-level instruction dispatcher chaining specialized sub-emitters in precedence order:
    /// branches -> system/misc -> structured SIMD loads/stores -> architectural extensions/crypto ->
    /// NEON lane ops -> NEON widening/narrowing/permutes -> scalar FP -> scalar integer -> memory ->
    /// ARMv8.1 LSE atomics.
    fn statement(
        &self,
        f: &Function,
        i: &Instruction<'_>,
        state: &mut FunctionState,
    ) -> Result<String> {
        if let Some(statement) = self.branch(f, i, state)? {
            return Ok(statement);
        }
        if let Some(statement) = self.misc(i)? {
            return Ok(statement);
        }
        if let Some(statement) = self.structured(i)? {
            return Ok(statement);
        }
        if let Some(statement) = self.extension(i)? {
            return Ok(statement);
        }
        if let Some(statement) = self.neon(i)? {
            return Ok(statement);
        }
        if let Some(statement) = self.neon_wide(i)? {
            return Ok(statement);
        }
        if let Some(statement) = self.fp(i)? {
            return Ok(statement);
        }
        if let Some(statement) = self.integer(i)? {
            return Ok(statement);
        }
        if let Some(statement) = self.memory(i)? {
            return Ok(statement);
        }
        self.lse(i)?.ok_or_else(|| unsupported("no handler"))
    }

    /// Emits architectural hints/NOPs, `DC ZVA` 64-byte cache-line zeroing, hardware CRC32/CRC32C,
    /// memory barriers (`DMB`/`DSB`), `CLREX`, `UDF`/`BRK` traps, Horizon `SVC` supervisor calls,
    /// and `MRS`/`MSR` system-register transfers.
    fn misc(&self, i: &Instruction<'_>) -> Result<Option<String>> {
        let address = i.address;
        let result = match i.mnemonic {
            "nop" | "hint" | "prfm" | "prfum" | "yield" | "wfe" | "wfi" | "sev" | "sevl" | "ic"
            | "autia1716" | "autib1716" | "pacia1716" | "pacib1716" | "isb" | "xpaclri"
            | "csdb" => ";".to_owned(),
            "dc" if i.op_str.contains("zva") => {
                // `dc zva, xN` zeroes the 64-byte cache block containing `xN` (heavily used by Switch
                // libc `memset` implementations!).
                let register = i
                    .op_str
                    .split(',')
                    .nth(1)
                    .ok_or_else(|| unsupported("missing operand"))?;
                let n = Reg::parse(register.trim())?.index()?;
                format!("std::memset(reinterpret_cast<void*>(c.x[{n}] & ~63ull), 0, 64);")
            }
            "dc" => ";".to_owned(),
            "crc32b" | "crc32h" | "crc32w" | "crc32x" | "crc32cb" | "crc32ch" | "crc32cw"
            | "crc32cx" => {
                let size = match i.mnemonic.as_bytes().last() {
                    Some(b'b') => 1,
                    Some(b'h') => 2,
                    Some(b'w') => 4,
                    _ => 8,
                };
                // `crc32c*` uses the Castagnoli polynomial (0x82F63B78); `crc32*` uses IEEE 802.3 (0xEDB88320).
                let poly = if i.mnemonic.starts_with("crc32c") {
                    0x82F63B78u32
                } else {
                    0xEDB88320u32
                };
                self.reg_at(i, 0)?.write(format!(
                    "nx::crc32<{size}>({}, {}, {poly:#x}u)",
                    self.read(i, 1)?,
                    self.read(i, 2)?
                ))?
            }
            "dmb" | "dsb" => "nx::barrier();".to_owned(),
            "clrex" => "nx::clrex(c);".to_owned(),
            "udf" | "brk" => format!("nx::unimpl(c, {B} + {address:#x}ull, \"{}\");", i.mnemonic),
            "svc" => format!("nx::svc(c, {}, {B} + {address:#x}ull);", i.immediate(0)?),
            "mrs" | "msr" => self.system(i)?,
            _ => return Ok(None),
        };
        Ok(Some(result))
    }

    /// Translates `MRS` / `MSR` reads and writes of userland ARMv8 system registers directly from
    /// the 16-bit `(op0:op1:CRn:CRm:op2)` system-register selector (`(word >> 5) & 0xFFFF`):
    /// - `0xDE82` (`TPIDR_EL0`): writable thread-pointer register (`c.tpidr`).
    /// - `0xDE83` (`TPIDRRO_EL0`): read-only Horizon TLS page base (`c.tpidrro`).
    /// - `0xDA20` / `0xDA21` (`FPCR` / `FPSR`): floating-point control and status words.
    /// - `0xDA10` (`NZCV`): condition-flag register.
    /// - Other IDs (such as `CNTPCT_EL0` hardware tick counter) route to `nx::mrs` / `nx::msr`.
    fn system(&self, i: &Instruction<'_>) -> Result<String> {
        let index = (i.word & 31) as u8;
        let reg = Reg {
            n: (index != 31).then_some(index),
            bits: 64,
            gp: true,
        };
        let sr = (i.word >> 5) & 0xffff;
        if i.mnemonic == "mrs" {
            let value = match sr {
                0xDE82 => "c.tpidr".to_owned(),
                0xDE83 => "c.tpidrro".to_owned(),
                0xDA20 => "c.fpcr".to_owned(),
                0xDA21 => "c.fpsr".to_owned(),
                0xDA10 => "nx::get_nzcv(c)".to_owned(),
                _ => format!("nx::mrs(c, {sr:#x})"),
            };
            return reg.write(value);
        }
        if i.word >> 20 != 0xD51 {
            return Err(unsupported("msr pstate"));
        }
        let value = reg.read()?;
        Ok(match sr {
            0xDE82 => format!("c.tpidr = {value};"),
            0xDA20 => format!("c.fpcr = {value};"),
            0xDA21 => format!("c.fpsr = {value};"),
            0xDA10 => format!("nx::set_nzcv(c, uint32_t({value} >> 28));"),
            _ => format!("nx::msr(c, {sr:#x}, {value});"),
        })
    }
}
