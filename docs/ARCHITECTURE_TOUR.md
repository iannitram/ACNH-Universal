# ACNH Universal — Architecture & Learning Tour

This guide explains **how ACNH Universal works from top to bottom**, **why each crate and runtime layer exists**, and **where to look in the codebase** when studying static binary recompilation, operating-system high-level emulation (HLE), GPU command translation, and multi-device state synchronization.

## 1. Mental Model: Static Recompilation vs. Traditional Emulation

A traditional console emulator translates guest CPU instructions **at runtime** using an interpreter or Just-In-Time (JIT) compiler and mediates guest memory accesses through a software Memory Management Unit (MMU) or page-table fastmem layer. That runtime flexibility lets one emulator boot thousands of unmodified titles, but it costs CPU cycles, JIT warm-up stutter, and mobile code-signing headaches (where `W^X` rules forbid dynamic executable pages without special entitlements).

**Static recompilation** makes the opposite trade-off for a single known title (*Animal Crossing: New Horizons*, title ID `01006F8002326000`):

1. **Ahead-of-Time CPU Translation (`crates/recomp`)**: During the one-time **Prepare** step on your computer, the Switch's 64-bit ARMv8 (`AArch64`) executables (`exefs/main`, `exefs/sdk`, and `exefs/subsdk0`) are disassembled, analyzed for control flow, and emitted as ordinary C++ source files. A standard optimizing compiler (`clang` / `zig`) then compiles those C++ functions into native x86-64 or ARM64 machine code with full LLVM optimization passes.
2. **Direct 39-Bit Guest-to-Host Memory (`crates/runtime/src/memory.rs`)**: Because the Switch's userland uses a 39-bit virtual address space (`512 GiB`) and 64-bit desktop/mobile OSes provide far larger virtual address spaces, the runtime reserves a contiguous arena at a fixed base address on startup. Every guest pointer **is** a valid host pointer—loads and stores execute as single native memory instructions with zero address-translation overhead or endianness swapping.
3. **Horizon OS High-Level Emulation (`crates/runtime`)**: Instead of emulating Nintendo's closed-source kernel and system processes down to hardware registers, supervisor calls (`SVC`) and Inter-Process Communication (`HIPC`) messages are intercepted at the ABI boundary and fulfilled directly by native Rust services (threads, mutexes, host filesystem, SDL3 gamepads, audio streams, and `libvpx` video decoding).
4. **Ahead-of-Time Shader Translation & NVN Replay (`crates/core/src/maxwell` + `runtime/src/nvn`)**: Switch Maxwell GPU shaders are extracted offline during **Prepare** and translated into portable `SPIR-V` (`spirv.pak`). At runtime, the game's proprietary `NVN` graphics API calls are intercepted and replayed on **Vulkan** (or **Metal** on Apple devices).

## 2. End-to-End Lifecycle & Dataflow

```mermaid
flowchart TD
    Dump["User's Extracted Dump (exefs, romfs, aoc)"] --> Check["Stage 1: Verify & Unpack (crates/core/src/prepare)"]
    Check --> Recomp["Stage 2a: Static Recompiler (crates/recomp)"]
    Check --> Shaders["Stage 2b: Maxwell Shader Extractor (crates/core/src/maxwell)"]
    Check --> Pak["Stage 2c: Asset Packager (romfs.pak & fonts)"]
    Recomp --> Compile["Host C++ Compiler (clang / zig) -> Native Game Library"]
    Shaders --> Spirv["SPIR-V Archive (spirv.pak)"]
    Compile --> Bundle["Prepared Game Folder (local, LAN Hub, or private Dropbox)"]
    Spirv --> Bundle
    Pak --> Bundle
    Bundle --> Face["Stage 6: Front Door (Slint app/, CLI crates/cli, or Android Home)"]
    Face --> Pull["save-relay Pull & Lock Island Save"]
    Pull --> Loader["Stage 3: 39-Bit Arena & Module Loader (crates/runtime/src/memory.rs & loader/)"]
    Loader --> Exec["Native Recompiled Game Code Executing on Host CPU"]
    Exec <-->|"SVCs & HIPC"| HLE["Stage 4: Horizon Kernel & nn::* Services (crates/runtime/src/kernel & services)"]
    Exec <-->|"NVN API"| GPU["Stage 5: NVN Command Replay -> Vulkan / Metal (runtime/src/nvn & mtl)"]
    Exec --> Exit["Clean Exit -> save-relay Push & Rolling Local Backup"]
```

## 3. Deep Dive by Subsystem

### Stage 1 — Engine Core & Staged Preparation (`crates/core`)

`crates/core` (`acnh_core`) is the pure-Rust orchestration engine shared by both the GUI launcher (`app/`) and the CLI (`crates/cli/`). Keeping all business logic in `acnh_core` ensures neither front door duplicates validation, packaging, or networking rules.

- **Dump & Version Verification (`crates/core/src/gamefolder.rs`, `version.rs`, `games/acnh/versions.txt`)**: Reads the build ID embedded in `exefs/main`'s `.note.gnu.build-id` section and matches it against the four supported ACNH releases (`1.0.0`, `2.0.7`, `3.0.2`, `3.0.3`) so version-specific function hooks (`games/acnh/hooks-*.txt`) line up cleanly.
- **Staged `Prepare` Pipeline (`crates/core/src/prepare/`)**: Runs resumable, fingerprinted build stages—unpacking compressed Switch `NSO0` segments (`LZ4`), invoking `acnh_recomp` in-process (when the default `recomp` feature is enabled), extracting and translating Maxwell shader banks (`crates/core/src/maxwell/`), packing `romfs.pak` and `spirv.pak`, and driving `clang`/`zig` to link the native game shared library. Notice how mobile builds compile `acnh_core` with `default-features = false` so phones and tablets never carry Capstone or compiler toolchains (`Cargo.toml` feature gate).
- **Authenticated LAN / Tailscale Build Hubs (`crates/core/src/hub/`)**: Implements `mDNS-SD` discovery, 6-digit numeric-comparison pairing (`X25519` Diffie-Hellman key agreement + `HKDF-SHA256`), and bounded-memory `ChaCha20-Poly1305` encrypted transfers (`hub/pair.rs`, `hub/prepared.rs`) so one desktop or SteamOS tablet can serve prepared builds to paired handhelds or phones without re-running heavy compilation on low-power hardware.
- **Platform Paths, Backups & Steam Integration (`platform.rs`, `backup.rs`, `steam.rs`, `profile.rs`)**: Resolves OS-conventional install/save directories, rotates the 10 newest pre-session save backups, detects hardware classes (such as Steam Deck / AMD handhelds vs. Strix Halo tablets), and writes binary Steam `shortcuts.vdf` entries with grid artwork.

### Stage 2 — The AArch64 Static Recompiler (`crates/recomp`)

`crates/recomp` (`acnh_recomp`) is where raw Switch machine code becomes portable C++. If you want to learn how static recompilers work, read its modules in pipeline order:

1. **Binary Loading & Relocation (`src/load.rs`, `src/ehframe.rs`)**: Switch `NSO0` binaries contain `.text`, `.rodata`, and `.data` segments plus a `MOD0` header pointing to ELF dynamic tables (`DT_RELA`, `DT_RELR`, `DT_JMPREL`, `DT_SYMTAB`). `load.rs` decompresses these segments into a flat image at a canonical virtual base (`REF_BASE`) and resolves PLT imports and `.eh_frame` unwind ranges so function boundaries are known ahead of time.
2. **Instruction Decoding (`src/decode.rs`)**: Wraps `Capstone` (AArch64 mode) to lift 32-bit ARMv8 words into typed operands, immediates, shift/extend modifiers, and branch targets.
3. **Control-Flow & Jump-Table Recovery (`src/analyse.rs`, `src/jumptables.rs`)**: Direct branches (`b`, `bl`, `cbz`, `tbz`) explicitly encode their targets, whereas C++ `switch` statements compile down to indirect register jumps (`br xN`) computed from `.rodata` offset tables. `jumptables.rs` performs backward slice pattern matching across address calculations, bounds checks (`cmp` + `b.hi`), and table loads to reconstruct exact `switch` target sets so intra-function jumps stay fast C++ `goto` labels instead of slow runtime dispatch lookups.
4. **Clobber Analysis & Local Register Caching (`src/clobbers.rs`, `src/emit/regcache.rs`)**:
   - *Why it matters*: An ARMv8 CPU has 31 general-purpose 64-bit registers (`X0`–`X30`), 32 128-bit SIMD/FP registers (`V0`–`V31`), and `NZCV` condition flags. If every instruction read and wrote fields inside a heap/struct pointer (`cpu->x[i]`), C/C++ pointer-aliasing rules would force `clang` to reload registers from RAM after every guest memory store.
   - *How it solves it*: `regcache.rs` promotes every register touched by a function into local C++ variables (`uint64_t x0 = ...;`) and only flushes dirty registers back to the `CPU` struct across function calls, indirect branches, or SVCs—guided by inter-procedural register-clobber summaries from `clobbers.rs`. In DSP-heavy guest loops (such as ACNH's I3DL2 audio reverb), keeping guest registers inside physical host CPU registers yields ~2.2× faster execution.
5. **C++ Instruction Emission & Sharding (`src/emit/*.rs`, `src/driver.rs`)**:
   - `emit/mod.rs` coordinates specialized translators for integer ALU/bitfields (`integer.rs`, `extension.rs`), IEEE-754 floating-point (`fp.rs`), 128-bit SIMD (`neon.rs`, `neon_wide.rs`), load/store addressing (`memory.rs`), and structured control-flow emission (`structured.rs`), mapping performance-critical instructions like ARMv8 `AESE`/`AESMC` directly onto host hardware AES intrinsics (`AES-NI` on x86-64, native ARMv8 crypto on Apple Silicon/Android).
   - `driver.rs` shards the hundreds of thousands of emitted functions into balanced `.cpp` translation units (`INSNS_PER_FILE`) so Ninja can compile them across all CPU cores in parallel, stamping output with `EMITTER_FINGERPRINT` (`build.rs` SHA-256 of `crates/recomp/src/`) to invalidate stale code automatically whenever emitter semantics change.
6. **Differential Testing Oracle (`tests/difftest.py`, `tests/recomp_emit.py`)**: Compiles synthetic AArch64 instruction sequences through `acnh_recomp`, runs the same bytes inside the **Unicorn** ARM64 CPU emulator with randomized edge-case inputs (`NaN`, subnormals, signed overflow, SIMD lanes), and asserts bit-for-bit register and flag parity.

### Stage 3 — The C ABI Seam & 39-Bit Guest Memory (`runtime/include/nx/game.h` & `crates/runtime`)

`ACNH Universal` uses the **Strangler Fig pattern** (`docs/adr/0002-runtime-strangler.md`) to migrate host subsystems from C++ into memory-safe Rust without breaking the compiled game binary or the C++ Vulkan renderer:

- **Versioned Game ABI (`runtime/include/nx/game.h`)**: Defines the `nx::CPU` register context, dispatch tables, and `nx_game_abi()` hash checked at startup so a game library built against older headers refuses to boot silently with mismatched struct offsets (`crates/runtime/src/ffi.rs`).
- **Rust Staticlib & `cbindgen` (`crates/runtime/build.rs`, `cbindgen.toml`)**: `crates/runtime` compiles as both a Rust `rlib` (for workspace unit tests without needing a C++ compiler) and a `staticlib` linked into the C++ player binary, auto-generating `acnh_runtime.h` for the thin C++ bridge wrappers in `runtime/src/*_wrapper.cpp`.
- **39-Bit Virtual Memory Arena (`crates/runtime/src/memory.rs`)**: Reserves the guest address space (`mmap` / `VirtualAlloc` / Mach VM) with guard pages (`host_guard.h`) and maps `main`, `sdk`, `subsdk0`, heap, stack, and Thread-Local Storage (`TLS`) regions (`crates/runtime/src/loader/`).

### Stage 4 — Horizon OS Kernel & High-Level Services (`crates/runtime/src/kernel` & `services`)

Nintendo's Switch OS (**Horizon**) is a microkernel where userland games talk to system modules exclusively via **Supervisor Calls (`SVC`)** and **Horizon IPC (`HIPC`)** command buffers written into each thread's TLS page:

- **Supervisor Calls (`crates/runtime/src/kernel/svc.rs`, `state.rs`)**: Emulates guest thread creation/yielding, futex-style userland mutexes (`ArbitrateLock` / `ArbitrateUnlock`), condition variables (`WaitProcessWideKeyAtomic`), event handles (`WaitSynchronization`), and memory queries (`QueryMemory`).
- **HIPC Command Router (`crates/runtime/src/kernel/ipc.rs`)**: Parses incoming CMIF/TIPC descriptors (inline data words, pointer/send/receive buffer descriptors, copy/move object handles, and domain sub-objects) out of guest TLS memory and dispatches each `(service, command_id)` pair to its Rust HLE handler.
- **HLE System Services (`crates/runtime/src/services/`, `files/`, `saves/`, `audio.rs`, `input/`)**:
  - `files/` & `saves/`: Maps Horizon `fsp-srv` mounts (`rom:/`, `save:/`, `bcat:/`, `sdmc:/`) onto `romfs.pak`, LayeredFS mod overlays, and host save directories with atomic journal/commit semantics and multi-profile switching.
  - `audio.rs`: Mixes guest PCM audio buffers and streams them to SDL3 / platform audio (`AAudio` on Android) with underrun protection.
  - `input/` & `platform/sdl/pads.rs`: Translates SDL3 gamepads, keyboard bindings, mouse clicks, and mobile multi-touch gestures into Horizon `hid` shared-memory ring buffers (`Npad`, `TouchScreen`, `SoftwareKeyboard`).
  - `services/movie.rs`: Replaces the Switch's `nvdec` hardware multimedia pipeline with `libvpx` (`VP8`/`VP9`) and `libvorbis` so pre-rendered cutscenes decode cleanly on every OS.
  - `services/ldn.rs` & `nfp.rs`: Emulates local wireless (`nn::ldn`) over UDP/LAN sockets for multi-machine island visits (`docs/LOCAL_PLAY.md`) and NFC/Amiibo tag scanning (`nn::nfp`).

### Stage 5 — NVN Graphics → Vulkan & Metal (`runtime/src/nvn`, `runtime/src/mtl`, `games/acnh`)

Switch games render through **NVN**, a low-level explicit GPU API tailored to NVIDIA Tegra X1 (Maxwell) hardware:

- **NVN Entrypoint Interception (`runtime/src/nvn/nvn_vk.cpp`, `nvn_draw.cpp`, `nvn_pipeline.cpp`)**: When the game calls `nvnBootstrapLoader` to look up function pointers by string name, the runtime hands back its own C++ implementations. Guest command buffers are recorded and replayed against **Vulkan** (`vk_bridge.cpp`, `vk_swapchain.cpp`, `vk_present.cpp`) or **Metal** (`runtime/src/mtl/`).
- **Textures, Shaders & Post-Processing (`nvn_image.cpp`, `nvn_astc.cpp`, `nvn_temporal.cpp`, `nvn_ultrawide.cpp`)**: Converts Tegra block-linear tiled textures to linear host layouts, decodes `ASTC`/`BCn` compressed formats where mobile/desktop GPUs lack native support, links pre-translated `SPIR-V` modules from `spirv.pak` into cached `VkPipeline` state objects, adapts UI/camera aspect ratios for ultrawide displays, and runs FSR / DLSS temporal upscaling and RenoDX HDR tonemapping.
- **Game-Specific Hooks & Overlay (`games/acnh/`, `runtime/src/ui/`)**: `games/acnh/game.cpp` and `native60.cpp` install lightweight C++ hooks at version-specific guest addresses (`v1_0_0.cpp`, `v2_0_7.cpp`, `v3_0_3.cpp`) for 60 FPS frame pacing, diagnostics, and the Dear ImGui in-game settings menu (`runtime/src/ui/settings.cpp`, toggled via `F1` or `Minus + Plus`).

### Stage 6 — Front Doors & Multi-Device Island Sync (`app/`, `crates/cli`, `android/`, `relay.rs`)

- **Slint Desktop & Handheld Launcher (`app/`)**: `app/ui/*.slint` declares responsive, high-contrast views (`first_run.slint`, `continue.slint`, `saves.slint`, `settings.slint`, `fleet.slint`) driven by Rust view-models in `app/src/vm/` with full D-pad/stick controller focus traversal (`app/src/input.rs`).
- **Session-Wrapped Save Sync (`crates/core/src/relay.rs`, `crates/runtime/src/relay.rs`, `app/src/play.rs`)**: When you press **Play**, the launcher queries [`save-relay`](https://github.com/iannitram/save-relay) to pull any newer island revision from your Nextcloud, Dropbox, or Google Drive folder, writes an active lease/lock so two devices never overwrite an island concurrently, spawns the native player process (`play.rs`), and pushes the updated save immediately after the game exits.

## 4. Suggested 10-File Reading Path for Learners

If you are exploring the repository for the first time, read these ten files in order to see the entire system connect:

1. `Cargo.toml` — Workspace member layout and how Rust and CMake coexist.
2. `crates/core/src/lib.rs` — High-level tour of engine capabilities (`prepare`, `hub`, `relay`, `backup`, `steam`).
3. `crates/recomp/src/lib.rs` & `crates/recomp/src/load.rs` — How a Switch `NSO0` executable is unpacked and relocated.
4. `crates/recomp/src/jumptables.rs` & `crates/recomp/src/emit/regcache.rs` — How indirect `br` jump tables and local C++ register caching work.
5. `crates/recomp/src/driver.rs` — How analyzed functions are sharded into parallel C++ compilation units.
6. `runtime/include/nx/game.h` — The minimal C ABI contract between generated game C++ and the host runtime.
7. `crates/runtime/src/memory.rs` & `crates/runtime/src/loader/mod.rs` — How the 39-bit Switch address space is mapped onto host virtual memory.
8. `crates/runtime/src/kernel/svc.rs` & `crates/runtime/src/kernel/ipc.rs` — How Horizon OS threads, mutexes, and HIPC service calls are intercepted in Rust.
9. `runtime/src/nvn/nvn_vk.cpp` & `games/acnh/game.cpp` — How NVN graphics calls translate to Vulkan and where game-version hooks attach.
10. `app/ui/main.slint` & `app/src/play.rs` — How the controller-first Slint launcher wraps gameplay in a `save-relay` pull-and-push lifecycle.
