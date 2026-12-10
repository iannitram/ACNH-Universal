<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-dark.svg">
  <img src="./assets/logo.svg" alt="ACNH Universal emblem" height="180">
</picture>

# ACNH Universal

**Native static-recompilation engine for *Animal Crossing: New Horizons* across SteamOS/Linux, Windows, macOS, and Android — one Rust engine, one controller-first launcher, one island everywhere.**

</div>

**ACNH Universal** (`v1.0.0`) runs your legally obtained Nintendo Switch copy of *Animal Crossing: New Horizons* (title ID `01006F8002326000`; versions **3.0.3**, **3.0.2**, **2.0.7**, and **1.0.0** supported) as native host code. Rather than interpreting or JIT-emulating a console at runtime, the pure-Rust static recompiler (`crates/recomp`) translates the game's AArch64 machine code ahead of time into C++ compiled for your device, pairs it with a Rust Horizon OS runtime (`crates/runtime`) and NVN-to-Vulkan/Metal graphics layer (`runtime/`), and wraps every play session in automatic cloud save synchronization via [`save-relay`](https://github.com/iannitram/save-relay).

Originally derived from upstream `Nycolazs/ACNHRecomp` (Project Dodo, MIT) and `BelmanteGu/SuperMarioWonderRecomp` (MIT), **ACNH Universal** is maintained as a standalone multi-platform Rust + C++ architecture with its own recompiler, host runtime, Slint launcher, and LAN/Tailscale build-hub distribution system.

> [!IMPORTANT]
> **Zero game files, keys, or firmware are included.** This repository contains no Nintendo code, assets, cryptographic keys, firmware, shaders, or generated recompilation output (`gen/`), and it never decrypts or unpacks `.nsp`/`.xci` containers. You supply an extracted folder (`exefs/`, `romfs/`, and optional `aoc/`) prepared from your own legally obtained copy on your own hardware. Never distribute your game folder or the resulting compiled game binaries.

## Contents

- [Supported Platforms (1.0)](#supported-platforms-10)
- [Key Capabilities](#key-capabilities)
- [How Everything Fits Together](#how-everything-fits-together)
- [Learning the Codebase](#learning-the-codebase)
- [Repository Layout](#repository-layout)
- [Installation & First-Run Setup](#installation--first-run-setup)
- [Building & Testing from Source](#building--testing-from-source)
- [Credits & Upstream Attribution](#credits--upstream-attribution)
- [License](#license)

## Supported Platforms (1.0)

| Platform | Target Hardware & Architecture | Front Door | Graphics Path | Save Sync (`save-relay`) |
|---|---|---|---|---|
| **Linux & SteamOS** | AMD handhelds, Strix Halo tablets, x86-64 (`v3` AVX2 / `v2` SSE4.2) & ARM64 desktops | Controller-first Slint launcher (`acnh-app`) + Steam Game Mode shortcut & CLI (`acnh-universal`) | NVN → Vulkan | Nextcloud, Dropbox, Google Drive |
| **Windows** | x86-64 (`v3` & `v2` compatibility build) | Slint launcher (`acnh-app`) & CLI (`acnh-universal`) | NVN → Vulkan (with optional FSR 3.1–4 / DLSS) | Nextcloud, Dropbox, Google Drive |
| **macOS** | Apple Silicon (`arm64`, contained `ACNH-Universal.app`) | Slint launcher (`acnh-app`) & CLI (`acnh-universal`) | NVN → Vulkan (MoltenVK) / Metal path | Nextcloud, Dropbox, Google Drive |
| **Android** | ARM64 tablets & phones (tested at 30 FPS on Galaxy Tab S12 & Pixel Fold) | Native Android Java `Home` shell (`android/java/`) | NVN → Vulkan (system driver / Mesa Turnip) | Dropbox |

*Note: Native iPhone and iPad (`aarch64-apple-ios`) cross-compilation targets exist in the workspace and CI (`ios/`, `tools/build_ios.sh`) and are scheduled for post-1.0 release polish.*

## Key Capabilities

- **Ahead-of-Time Rust Static Recompiler (`crates/recomp`)**: Translates Switch `main`, `sdk`, and `subsdk0` AArch64 binaries into Clang-compilable C++ with local register caching, jump-table recovery, ARMv8 crypto/NEON translation, and Unicorn differential verification (`tests/difftest.py`).
- **Rust Horizon OS Runtime (`crates/runtime`)**: Implements the 39-bit guest virtual memory layout (so guest pointers are direct host pointers with zero software MMU overhead), Horizon SVCs, HIPC/CMIF/TIPC session routing, filesystem/save mounting, SDL3 controller & touch input, audio output, and high-level `nn::*` services.
- **Controller-First Slint Launcher (`app/`) & CLI (`crates/cli/`)**: Guided first-run dump verification, hardware profile auto-detection, one-click **Add to Steam** shortcut + artwork writer for SteamOS Game Mode, and full command-line parity via `acnh-universal`.
- **Paired LAN & Tailscale Build Hubs (`crates/core/src/hub/`)**: Prepare your game dump once on a desktop or SteamOS hub, pair other personal devices using 6-digit numeric comparison (`X25519` + `HKDF-SHA256`), and stream authenticated builds (`ChaCha20-Poly1305`) over mDNS or Tailscale.
- **One Island Everywhere ([`save-relay`](https://github.com/iannitram/save-relay))**: Pulls your latest island save before launch, acquires a session lock, and pushes updates cleanly on exit—keeping 10 rolling local backups under `user/backups/`.
- **Modern Display, Input & Mod Support**:
  - Offline Maxwell-to-SPIR-V shader extraction (`crates/core/src/maxwell/`), persistent Vulkan pipeline caching, 30 FPS or 60 FPS (SpeedFix), ultrawide aspect ratios (16:10, 21:9, 32:9, foldable/mobile ratios), FSR upscaling, and HDR output.
  - Full SDL3 controller hot-plugging (Xbox, PlayStation, Switch Pro / Joy-Con, Steam Deck) with matching in-game button glyphs, Party Play (up to 4 controllers on Linux and macOS), mouse-as-touchscreen support, and native host keyboard text entry.
  - Non-destructive LayeredFS RomFS mod loading, in-memory NookKit JSON patches (`Message`, `Bcsv`, `Pack`), JKSV/Checkpoint/emulator save import & export, and Amiibo (`.bin`/NFP) support.

## How Everything Fits Together

```
  Your legally dumped game folder (exefs/, romfs/, optional aoc/)
          |
          +--> crates/core (acnh_core): build-ID check, NSO unpack, RomFS & Maxwell shader extraction
          |         |
          |         +--> crates/recomp (acnh_recomp): AArch64 NSO -> sharded C++ functions (local regcache)
          |         +--> crates/core/src/maxwell + shader tool: Maxwell GPU shaders -> SPIR-V (spirv.pak)
          |         '--> clang / zig: compiles native game library (libacnh_game) against nx/game.h ABI
          |
          v
  Front Doors: Slint Launcher (app/) | CLI (crates/cli) | Android Home Shell (android/java)
          |
          +--> 1. Pull latest island save & lock session (save-relay: Nextcloud / Dropbox / Google Drive)
          +--> 2. Boot native player:
          |         +-- crates/runtime (Rust): 39-bit guest VM, Horizon kernel SVCs, HIPC, nn::* HLE, SDL3/audio
          |         +-- runtime/src/nvn & mtl (C++/Obj-C++): NVN command replay -> Vulkan / Metal + F1 settings UI
          |         '-- games/acnh (C++): version-specific hooks (1.0.0 / 2.0.7 / 3.0.2 / 3.0.3) & 60 FPS pacing
          '--> 3. Push updated island save & rotate local backups on exit
```

## Learning the Codebase

This repository is structured and documented to serve as an educational reference for **static binary recompilation**, **operating-system high-level emulation (HLE)**, and **cross-language Rust/C++ systems architecture**:

- **Start with the Guided Architecture Tour**: Read [**`docs/ARCHITECTURE_TOUR.md`**](docs/ARCHITECTURE_TOUR.md) for a plain-English walkthrough of every subsystem, why each layer exists, how data moves from an AArch64 instruction to a rendered Vulkan frame, and a 10-file reading path through the codebase.
- **Subsystem & Status Reference**: See [**`docs/code-map.md`**](docs/code-map.md) for a file-by-file inventory, [**`GLOSSARY.md`**](GLOSSARY.md) for project terminology, and [**`docs/adr/`**](docs/adr/README.md) (ADRs 0001–0007) for key architectural decisions (including the C++-to-Rust strangler migration).
- **Browse Rust API Documentation Locally**:
  ```bash
  cargo doc --workspace --no-deps --open
  ```

## Repository Layout

| Path | Role in the Architecture |
|---|---|
| `crates/core/` (`acnh_core`) | Pure-Rust engine core: dump/version validation, staged `Prepare` pipeline, Maxwell shader container parsing, `.pak` builders, rolling backups, Steam shortcuts, LAN/Tailscale build hubs, and `save-relay` integration |
| `crates/recomp/` (`acnh_recomp`) | Pure-Rust AArch64-to-C++ static recompiler: NSO/MOD0 loader, Capstone decoder, CFG & jump-table recovery, register-clobber & local register-cache analysis, ARMv8/NEON emitters, and sharded C++ driver |
| `crates/runtime/` (`acnh_runtime`) | Rust host runtime behind the `nx/game.h` C ABI: 39-bit guest virtual memory reservation, dynamic module loader, Horizon kernel (`svc.rs`, `ipc.rs`), HLE services (`audio`, `input`, `files`, `saves`, `movie`, `ldn`, `nfp`), and platform hosts |
| `crates/cli/` (`acnh-universal`) | Command-line interface for preparing dumps, running headless checks, serving/pulling from paired build hubs, and managing cloud transfers |
| `crates/envflag/` (`acnh_envflag`) | Shared parser for `NX_*` boolean runtime and recompiler environment flags |
| `app/` (`acnh-app`) | Controller-first desktop & SteamOS launcher built with Slint (`app/ui/*.slint`) and Rust MVVM view-models (`app/src/vm/`) |
| `runtime/` | C++/Obj-C++ renderer and FFI bridge: NVN-to-Vulkan (`runtime/src/nvn/`) & Metal (`runtime/src/mtl/`), Dear ImGui F1 overlay (`runtime/src/ui/`), NookKit in-memory patcher, and `cbindgen` ABI wrappers |
| `games/acnh/` | Game-specific build-ID table (`versions.txt`), symbol hooks (`1.0.0`, `2.0.7`, `3.0.2`, `3.0.3`), and 60 FPS frame-budget diagnostics |
| `android/` & `ios/` | Native Android Java `Home` launcher + JNI packaging (`android/`) and post-1.0 iOS bundle templates (`ios/`) |
| `tools/` & `tests/` | Pinned toolchain helpers, `check_no_game_data.sh` pre-commit guard, Maxwell `.NET` SPIR-V harness, Unicorn differential tests (`difftest.py`), and cross-platform C++/Rust/shell test suites |
| `docs/` | [`ARCHITECTURE_TOUR.md`](docs/ARCHITECTURE_TOUR.md), [`INSTALL.md`](docs/INSTALL.md), [`code-map.md`](docs/code-map.md), ADRs (`docs/adr/`), and deep-dive technical notes |

## Installation & First-Run Setup

Because every build links native code generated from your own Switch dump, **no pre-compiled game binaries are distributed**.

Follow [**`docs/INSTALL.md`**](docs/INSTALL.md) for complete, device-by-device setup instructions covering:
- Preparing your extracted game folder on a desktop or SteamOS hub (`acnh-app` or `acnh-universal`).
- Native 60 FPS SpeedFix code patches: during Prepare, the engine reads `speedfix_main.pchtxt` (3.0.3) or `speedfix_main_302.pchtxt` (3.0.2) from your game folder, its `exefs/` directory, or `private/mods_cache/` (see [`prepare/recomp/acnh/SPEEDFIX.md`](prepare/recomp/acnh/SPEEDFIX.md)); without it, Prepare warns and builds for 30 FPS.
- Adding *Animal Crossing: New Horizons* to Steam Game Mode with controller profiles and artwork.
- Pairing secondary handhelds, desktops, or Android devices over your home LAN / Tailscale hub or private Dropbox folder.
- Configuring Nextcloud, Dropbox, or Google Drive island save sync and locating saves, backups, and `nx.log` run logs on each OS.

## Building & Testing from Source

1. **Install the pre-commit game-data guard** (blocks accidental staging of dumps, keys, binaries, or generated C++):
   ```bash
   ln -sf ../../tools/check_no_game_data.sh .git/hooks/pre-commit
   ```
2. **Build and test the Rust workspace** (launcher, CLI, engine core, recompiler, and Rust runtime):
   ```bash
   cargo build --release -p acnh-app -p acnh-cli
   cargo fmt --all --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```
3. **Build and test the C++ renderer & unit tests** (requires CMake ≥ 3.25, Ninja, Clang 17+, SDL3, and Vulkan headers):
   ```bash
   cmake -B build -G Ninja -DNX_GAME=acnh -DNX_TESTS=ON -DCMAKE_BUILD_TYPE=Release
   ninja -C build
   ctest --test-dir build --output-on-failure -E '^prepare_e2e_zig$'
   ```

See [`.github/workflows/check.yml`](.github/workflows/check.yml) for exact pinned dependency versions (`tools/versions.env`) across Linux, Windows (`clang-cl` / `lld-link`), macOS, and Android NDK builds.

## Credits & Upstream Attribution

**ACNH Universal** builds upon the open-source static recompilation ecosystem and credits:

- **[Nycolazs / Project Dodo (`ACNHRecomp`)](https://github.com/Nycolazs/ProjectDodo)** (MIT) and its contributors (`erickgodev`, `SirOMGitsYOU`, `vzeol`, `YaBoi69er`, `Rafacasari`, `RonyNjr`, `cashcon57`, `Norin`): foundational ACNH recompilation research, NVN-to-Vulkan renderer, in-game settings overlay, NookKit patcher, HDR/upscaling integration, and Android packaging foundations.
- **[SuperMarioWonderRecomp](https://github.com/BelmanteGu/SuperMarioWonderRecomp)** by BelmanteGu (MIT): foundational Switch static-recompilation and NVN-to-Vulkan framework.
- **[save-relay](https://github.com/iannitram/save-relay)** (MIT): pure-Rust pull-on-launch / push-on-exit cloud save synchronization core.
- **[Ryujinx / Ryubing](https://codeberg.org/Software_arch/Ryubing)** (MIT) for offline Maxwell-to-SPIR-V shader translation; **[Slint](https://slint.dev/)** for the controller-first desktop launcher UI; **[Dear ImGui](https://github.com/ocornut/imgui)** (MIT) for the in-game settings overlay; **[RenoDX](https://github.com/clshortfuse/renodx)** (MIT) for HDR tonemapping shaders; **[MHGURecomp](https://github.com/morerokk/MHGURecomp)** (MIT) & **`ldn_mitm`** protocol specs for local wireless play; **[ACNH 60 FPS + SpeedFix](https://github.com/tmouh/acnh-60fps)** by tmouh (`CC BY-NC 4.0`); **[NookKit](https://github.com/acnhmodding/nookkit)** JSON patch specification; and **[LASRecomp](https://github.com/peiikai/LASRecomp)**, **[SwitchRecomp](https://github.com/bgyss/SwitchRecomp)**, and **[uDPR](https://github.com/shatter9652/uDPR)**.

See [`NOTICE`](NOTICE) and [`PEERS.md`](PEERS.md) for complete third-party attribution details.

## License

**ACNH Universal**'s source code is released under the [MIT License](LICENSE). Inherited and third-party components retain their respective licenses as documented in [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE) (including BSD-3-Clause for `third_party/capstone/`, `CC BY-NC 4.0` for tmouh's SpeedFix patches, SIL OFL 1.1 for bundled UI fonts, and ISC/zlib for Lucide icon assets).

This license applies solely to the project's original and open-source code and grants no rights to *Animal Crossing: New Horizons*, which is a trademark and copyrighted property of Nintendo.
