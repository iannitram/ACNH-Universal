//! `acnh-runtime`: the Horizon OS High-Level Emulation (HLE) host runtime in Rust
//! (`SPEC.md` M13; `docs/adr/0002-runtime-strangler.md`).
//!
//! # Role in the ACNH Universal Architecture
//!
//! Ahead-of-time (AOT) recompiled Nintendo Switch binaries (`crates/recomp`) do not execute inside
//! a full hardware virtual machine. Instead, each recompiled AArch64 instruction block manipulates
//! an explicit register-file struct ([`kernel::AcnhCpu`]) against a flat 39-bit virtual memory
//! arena ([`memory`]) and traps into this crate whenever guest code interacts with Nintendo's
//! Horizon OS microkernel or SDK libraries:
//!
//! 1. **Virtual Address Space & Write Watches ([`memory`])**: Reserves the 512 GiB (39-bit) guest
//!    address space (`modules`, `heap`, `alias`, `stack`, `kernel`, and `thunk` windows), tracks
//!    `svcQueryMemory` intervals in a `BTreeMap`, intercepts page faults (`mprotect` / Win32
//!    `VirtualProtect`) to notify the Vulkan/Metal NVN renderer when CPU writes dirty GPU textures,
//!    and runs a background `memguard` watchdog so runaway allocations stop cleanly before OS OOM.
//! 2. **Dynamic Linker & Fast Call Dispatch ([`loader`])**: Acts as Horizon's `rtld`. Loads raw
//!    NSO `.bin` segments, applies optional 60 FPS `SpeedFix` instruction patches, resolves
//!    AArch64 dynamic relocations (`R_AARCH64_RELATIVE`, `GLOB_DAT`, `JUMP_SLOT`, `ABS64`), binds
//!    `NX_HLE` symbol overrides to synthetic 16-byte thunk addresses, maintains a 64K-entry
//!    lock-free indirect-call hash cache, and runs `DT_INIT` / `.init_array` constructors in
//!    `sdk -> subsdk0 -> main` order before entering `nnMain`.
//! 3. **Horizon Microkernel & IPC ([`kernel`])**: Implements ARMv8 `SVC` traps (memory mapping,
//!    guest threads, user-space mutex/condvar/futex address arbitration, `WaitSynchronization`,
//!    19.2 MHz `CNTPCT_EL0` ticks, and progress-aware `svcSleepThread(0)` yield back-off) alongside
//!    the HIPC / CMIF / TIPC message router with read-shared handle tables and per-session-tree
//!    reentrant locks so independent OS services run concurrently across CPU cores.
//! 4. **HLE OS Services & Media Subsystems ([`services`], [`files`], [`saves`], [`audio`],
//!    [`input`], [`time`], [`platform`])**: Supplies the Horizon system modules the game talks to
//!    either via IPC ports (`sm:` -> `am`, `set:sys`, `vi:*`, `hid`, `fsp-srv`, `audout:u`,
//!    `time:*`, `nfp:user`, `ldn:u`) or via direct `NX_HLE` C++ SDK symbol hooks (`nn::fs`,
//!    `nn::audio`, `nn::hid`, `nn::oe`, `nn::ro`, `nn::image`, `movie::Decoder`).
//! 5. **C-ABI Strangler Boundary**: Replaces upstream's C++ `runtime/src` across 11 module groups
//!    (4.02 to 4.12) while exporting stable `#[no_mangle] pub extern "C"` symbols consumed by the
//!    thin `runtime/src/*_wrapper.cpp` shims, the C++ NVN renderer (`runtime/src/nvn`), and
//!    `games/acnh`. Every `unsafe` block carries an explicit `// SAFETY:` proof.

// ADR 0002: every `unsafe` block says why it is sound.
#![warn(clippy::undocumented_unsafe_blocks)]

/// How far the guest's 39-bit address space is shifted upward on macOS and iOS Simulator
/// (matching `kGuestShift` in `runtime/include/nx/runtime.h`).
///
/// Apple's 64-bit Mach-O `__PAGEZERO` segment reserves the bottom 4 GiB (`0x0..0x1_0000_0000`), so
/// shifting guest virtual addresses by `0xC0_0000_0000` places the module base at `0xC0_0800_0000`
/// without colliding with host libraries while keeping low 39-bit offsets intact.
pub const APPLE_GUEST_SHIFT: u64 = 0xC0_0000_0000;

/// Version of the player/runtime C interface this crate implements.
///
/// The C++ host's counterpart is `nx::kRuntimeAbi` in `runtime/include/nx/runtime.h`; the host
/// passes it to `acnh_loader_boot`, which aborts startup cleanly if the two numbers diverge.
/// Verified at test time by `crates/runtime/tests/abi.rs`.
pub const RUNTIME_ABI_VERSION: u32 = 1;

/// Returns [`RUNTIME_ABI_VERSION`] across the C FFI boundary so C++ callers can verify binary
/// compatibility before booting guest code.
#[no_mangle]
pub extern "C" fn acnh_runtime_abi_version() -> u32 {
    RUNTIME_ABI_VERSION
}

/// Cloud save-relay integration for iOS/iPadOS and Android players (pull before launch, push on
/// exit, conflict and held-lock prompts; issues #172 and #81).
#[cfg(any(target_os = "ios", target_os = "android"))]
pub mod relay;

pub mod aes_ctr;
/// The iPhone and iPad game download (issue #231): the plan and the checks (`appgame.rs`,
/// platform-free, tested on every runner in `tests/ios_appgame.rs`) and the Dropbox sign-in and
/// C exports (`appgame_ios.rs`) the player's Objective-C++ calls.
#[cfg(target_os = "ios")]
pub mod appgame;
#[cfg(target_os = "ios")]
pub mod appgame_ios;
pub mod audio;
pub mod config;
/// cbindgen:ignore
mod env;
pub(crate) mod ffi;
pub mod files;
#[cfg(target_os = "android")]
pub mod hub_android;
pub mod input;
pub mod kernel;
pub mod loader;
pub mod memory;
pub mod platform;
pub mod saves;
pub mod services;
pub mod sync;
#[cfg(test)]
pub(crate) mod test_lock;
pub mod time;
