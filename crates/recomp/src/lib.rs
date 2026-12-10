//! `acnh-recomp`: Ahead-of-time AArch64-to-C++ static recompiler for Switch NSO executables.
//!
//! # Role in ACNH Universal
//! Rather than emulating ARMv8 instructions at runtime via an interpreter or JIT, **ACNH Universal**
//! runs `acnh-recomp` once during game preparation (`crates/core/src/prepare/recompile.rs`) on the
//! user's legally dumped `exefs/main`, `exefs/sdk`, and `exefs/subsdk0` modules. It produces
//! portable C++ translation units (`funcs.h`, `table.cpp`, `code_NNN.cpp`) that Clang compiles
//! into a native host shared library linked against `runtime/include/nx/game.h`.
//!
//! Neither the user's NSO inputs nor the generated C++ files ever enter this repository or any
//! distributed package (`SPEC.md` M14). Correctness of instruction emission is continuously checked
//! against the Unicorn ARM64 CPU oracle (`tests/difftest.py` and `tests/recomp_emit.py`).
//!
//! # Recompilation Pipeline (Module Reading Order)
//! If you are studying this crate to learn how static binary recompilation works, follow the six
//! stages below in order:
//!
//! 1. **[`mod@load`]**: Unpacks Switch `NSO0` headers, decompresses LZ4 `.text`/`.rodata`/`.data`
//!    segments into a flat module-relative memory image, and parses the `MOD0` dynamic linker
//!    tables (`.dynamic`, `.dynsym`, `DT_RELA`, `DT_JMPREL`, and compact `DT_RELR` relocations).
//! 2. **[`ehframe`]**: Reads DWARF `.eh_frame_hdr` and Frame Description Entries (`FDE`s) so exact
//!    C++ function start/end boundaries are recovered before control-flow scanning begins.
//! 3. **[`decode`]**: A fast, zero-allocation bitfield decoder covering branches, PC-relative
//!    addressing, loads/stores, and register writes—used during whole-module control-flow analysis
//!    so Capstone only needs to run during final C++ code emission.
//! 4. **[`analyse`] & [`jumptables`]**: Discovers all function entrypoints (FDEs, PLT stubs,
//!    symbols, `BL` targets, init/fini arrays, and out-of-range branches) and runs a fixed-point
//!    reaching-definitions solver to recover exact `switch` target sets for indirect `BR` jump
//!    tables.
//! 5. **[`clobbers`]**: Computes inter-procedural register-clobber masks across the call graph,
//!    detecting non-AAPCS64 outlined compiler helpers that mutate `x19`–`x29`, `SP`, or `v8`–`v15`.
//! 6. **[`emit`] & [`driver`]**: Translates every function's instructions into C++ via Capstone,
//!    rewrites hot register accesses into C++ stack locals (`emit/regcache.rs`), shards functions
//!    across balanced `code_NNN.cpp` files for parallel compilation, and emits the runtime module
//!    descriptor table (`table.cpp`).

pub mod analyse;
pub mod clobbers;
pub mod decode;
pub mod driver;
pub mod ehframe;
pub mod emit;
pub mod jumptables;
pub mod load;
pub mod stats;

/// Build-time SHA-256 hex digest of `crates/recomp/src/` (computed in `build.rs`).
///
/// Any edit to the loader, control-flow analyzer, register cache, or C++ instruction emitters
/// changes this fingerprint so `acnh_core` knows when an existing `gen/` directory is stale and
/// must be regenerated.
pub const EMITTER_FINGERPRINT: &str = env!("ACNH_RECOMP_FINGERPRINT");

pub use driver::{recompile, RecompileOptions, Report, INSNS_PER_FILE, REF_BASE};
pub use load::{
    load, load_bytes, load_file, plt_imports, Error, Module, Reloc, Symbol, DT_FINI, DT_FINI_ARRAY,
    DT_FINI_ARRAYSZ, DT_GNU_HASH, DT_HASH, DT_INIT, DT_INIT_ARRAY, DT_INIT_ARRAYSZ, DT_JMPREL,
    DT_NEEDED, DT_NULL, DT_PLTGOT, DT_PLTRELSZ, DT_REL, DT_RELA, DT_RELAENT, DT_RELASZ, DT_RELR,
    DT_RELRENT, DT_RELRSZ, DT_STRSZ, DT_STRTAB, DT_SYMENT, DT_SYMTAB, R_AARCH64_ABS64,
    R_AARCH64_GLOB_DAT, R_AARCH64_JUMP_SLOT, R_AARCH64_RELATIVE, SHN_UNDEF, STT_FUNC,
};
