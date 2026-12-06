# Code map: ACNH Universal

The shape of the repo against 1.0 (`SPEC.md`, approved again 2026-12-06 on #788: the Galaxy Tab S12 at 30 FPS for 1.0, `Home` as the Android start screen, the iPhone and iPad after 1.0; M13's C++ list is the owner's ruling of 2026-12-04 on #352): **one Rust engine, two faces, one recompiler, one runtime, three hubs, four 1.0 platforms (Linux and SteamOS, Windows, macOS, Android; iPhone and iPad after 1.0)**. The engine (`crates/core`, library `acnh_core`) checks my game folder and its version, prepares a build for each device family on a hub, serves it to my other devices, writes the Steam shortcut with artwork, and wraps every start in a save-relay pull and push. The recompiler (`crates/recomp`, `acnh_recomp`) turns `exefs/main` into the C++ the game library is built from. The runtime (`crates/runtime`, `acnh_runtime`) is the host side behind the C ABI the game library uses (`runtime/include/nx/game.h`, `nx_game_abi()`); the C++ beside it that stays for 1.0 is listed in [C++ that stays](#c-that-stays-spec-m13). The NVN renderer, `games/acnh/` and the in-game overlay stay C++ (ADR 0001). The faces are the Slint launcher (`app/`, ADR 0003) on Linux, Windows and the Mac, and the `acnh-universal` command line (`crates/cli`). Android keeps upstream's route with `Home`, the Java shell, as its start screen (ADR 0005, #363); the Mac builds the same recompiled code (ADR 0006), and so will the iPhone and iPad after 1.0.

**How to read the status column.** **present**: built and reached by a face or a build. **partial**: built, with a named gap. **library only**: built and tested, but no face or build step reaches part of it. **stays**: C++ or Java that SPEC M13 names as staying for 1.0. A status that an open issue qualifies carries the issue number. "Musts" cite `SPEC.md` (M1–M18). An issue that changes a module moves its row in the same PR.

**How this map was checked.** Against `main` at `e0658889` (2026-12-05) on 2026-12-06, by reading the tree: the file lists, the module doc comments, `CMakeLists.txt`, `.github/workflows/check.yml`, `tools/build_android.sh`, the Android manifest and the issues closed since the last audit (2026-11-25). Nothing was built or run for it. Open pull requests are not in any row until they merge. Line counts are `wc -l` of tracked files at that commit.

## Size, by language

Tracked first-party lines outside `private/` and `third_party/` (counted on 2026-12-06 at `e0658889`):

| Language | Lines | Files | Where |
|---|---|---|---|
| C++ and headers | 154,855 | 338 | `runtime/` 133,989 (most of it the renderer); `prepare/` 13,858; `tests/` 5,067; `games/` 1,790 |
| Rust | 119,472 | 297 | `crates/` 104,370 (`crates/runtime/src` 42,780); `app/` 15,102 |
| Shell | 5,066 | 53 | `tools/` 2,933; `tests/` 2,133 |
| Java | 3,992 | 16 | `android/` (with `tests/DriverFileTest.java`) |
| Python | 3,228 | 29 | `tools/` 2,005 (developer tools and upstream's generators, none shipped); `tests/` 1,131; two fixture generators in `crates/` |
| C# | 2,207 | 6 | `tools/maxwell/spirv_harness` |
| CMake | 1,393 | 5 | `CMakeLists.txt` 1,097; `prepare/` and `third_party/patches` |
| Slint | 1,005 | 7 | `app/ui/` |
| Objective-C++ | 858 | 2 | `runtime/src/appgame_ios.mm` 773; `tests/metal_shader_check.mm` |
| PowerShell | 185 | 2 | `tools/` (developer capture tools) |

## Platforms (R04)

| Device family | 1.0 device | Game code | Renderer | Built on (hub) | Front door | Save sync | CI |
|---|---|---|---|---|---|---|---|
| Linux / SteamOS | the AMD handheld, the Strix Halo tablet | recompiled, x86-64 (v3, or v2 as `acnh_compat`, chosen by `prepare/level_rule.rs`, #503) | NVN on Vulkan (RADV) | the Strix Halo tablet; the AMD handheld pulls the player and the prepared game from it over the home network or the tailnet (#357, #358) | Slint launcher; the release is an AppImage and `pack_folder` makes the contained folder on the device (#191) | the launcher: Nextcloud, Google Drive or Dropbox | ubuntu-24.04: the workspace, the save-relay link check, the game-data check, the pins and `cargo deny`, the Rust emitter smoke test and Unicorn oracle, the C++ unit tests, the fake-game boot; ubuntu-24.04-arm: clippy for `aarch64-unknown-linux-gnu` (#684) |
| Windows | the RTX 3090 Ti desktop | recompiled, x86-64 | NVN on Vulkan | the desktop | Slint launcher; a zip, and `pack_folder` makes the contained folder (#190) | the launcher | windows-2025: the Rust workspace, and `cpp-windows` (the C++ parts and tests, ctest, the player, LLVM 23.1.3) |
| macOS | a Mac with Apple silicon + controller | recompiled, ARM64 | MoltenVK, then upstream's Metal | the Mac | Slint launcher inside `ACNH-Universal.app`; Prepare's `mac` target makes the zipped app into Dropbox | the launcher | macos-15: the workspace with all features, the MoltenVK assemble test, the layout tests, the Mac player (built, not run), the Mac package test and its Info.plist keys, the staging and `build_common` tests |
| iOS / iPadOS | none for 1.0 (iPhone or iPad + controller after 1.0, #439, #788) | recompiled, ARM64 (no JIT) | Metal (or MoltenVK) | the Mac, by Prepare's `ios` target: `ACNH-Universal-<version>.ipa` with the game inside, and a small one with no game in `ios/small/` plus its game folder; installed with SideStore | the game app itself | in the player through save-relay's Rust API: Nextcloud or Dropbox (not tried on a device) | macos-15, kept building though it is after 1.0: the Rust target check, the runtime static library, the C++ compile for both SDKs, stub bundles and their checks, Prepare's `.ipa` with stub stages, the iOS package test |
| Android | the Galaxy Tab S12 and the Pixel Fold, both 30 FPS for 1.0 (60 on the S12 is #674, after 1.0), each + controller | recompiled, ARM64 | NVN on Vulkan: the device's own driver (both 1.0 devices are Mali); the bundled Turnip on Adreno stays optional code | the Strix Halo tablet (ADR 0004): Prepare's `android` target builds `libacnh_game.so` and `acnh.apk` and stages the game for the in-app download (#365, #516); the game is never prepared on the phone (#721) | `Home` (the Java shell: hub pull, Dropbox download, folder copy, the save-sync step, start) is the icon's activity (#363). The Slint `LauncherActivity` is not exported and is packed only by `build_android.sh --launcher`; nothing reaches it (#784) | in the app through save-relay's C interface and JNI: **Dropbox only** | ubuntu-24.04: `cargo build --workspace --target aarch64-linux-android`, the Slint launcher's cdylib, and `tests/android_app_check.sh` (`Home` is the only MAIN/LAUNCHER activity and the only shortcut target, `LauncherActivity` is not exported). No APK and no Android C++ in CI yet (#783) |

Device classes (#670, #693; `runtime/src/device_class.h`): a phone plays at 720p, the Pixel Fold at 720p, a tablet at 1080p, all at 30 FPS for 1.0; computers default to 60 FPS with the SpeedFix bundled (#669, #710). `android/res/xml/game_mode_config.xml` declares Android's Game Mode config with the same targets (#681).

### Where each platform keeps the game and saves

`plat::game_root()` (`runtime/src/game_root.h`) is `NX_GAME_ROOT` when set; else, on macOS and iOS, `game/` beside SDL's base when it holds `analysis/main.bin`; else, on iOS, the game the small `.ipa` downloaded; on Android `<files>/game` when it holds `analysis/main.bin`; else the data root. The launcher starts the player with `NX_DATA_ROOT`, `NX_LOG` and `NX_GAME_ROOT` (`acnh_core::player_env::player_env`, one builder for the app, `app/src/player_env.rs`, and the CLI's `play`).

| Platform | The game (read-only) | Saves and settings | How the game gets there |
|---|---|---|---|
| Linux, Windows | `ACNH-Universal/game/` in the contained folder; after a local Prepare the prepared folder (`<data>/acnh-universal/prepare`) | `<data>/acnh-universal/install/root/`: `user/device_save`, `user/backups`, `config.ini`. It sits inside the install folder a hub pull replaces; `bundle::install` moves `root/` and `logs/` into the new install and `recover_install` restores them after a kill (#340) | Prepare on the device. A pull from a hub brings the player, then the prepared game into `<install>/game/`, which `bundle::install` keeps (#358; a second pull reuses unchanged files, #685). The cloud download from my own private folder (Linux, owner rulings on #321) |
| macOS | `ACNH-Universal.app/Contents/Resources/game/` | `~/Library/Application Support/ACNH-Universal` (`user/`, `config.ini`, `logs/`) | inside the zipped app Prepare delivers to `<dropbox>/_transfers/ACNH-Universal/mac/` |
| iOS / iPadOS (after 1.0) | `ACNH.app/game/`, or `Library/Application Support/game/` with the small `.ipa` | the app's Documents folder (`user/`, `config.ini`, `logs/nx.log`); save-relay's config in `Library/save-relay` | inside the `.ipa` in `<dropbox>/_transfers/ACNH-Universal/ios/`; or downloaded at first start from `Apps/save-relay/acnh-universal-game/ios/` (I upload `ios/small/acnh-universal-game/ios/` there by hand) |
| Android | `<files>/game/` (`analysis/`, `romfs.pak`, `spirv.pak`, `fonts/`, `aoc/`, `libacnh_game.so`) | `<files>/root/`; never in a cloud backup or device transfer (`allowBackup="false"`, `res/xml/data_extraction_rules.xml`) | downloaded from `Apps/save-relay/acnh-universal-game/android/` (put there by Prepare's `android` target, which builds and stages `libacnh_game.so`, `acnh.apk` and `manifest.json` there, #365, #516, or by `tools/stage_dropbox_game.sh`); pulled from a hub (`HubPull.java`); or copied from a folder prepared on a computer |

`<dropbox>` is `launcher.ini`'s `dropbox` key, else `Dropbox` in the home folder (`prepare::delivery_folder`); for Android it is the folder the app downloads from, `<relay app folder>/acnh-universal-game/android/`, where the relay app folder is `launcher.ini`'s `relay_app_folder` key, else `<dropbox>/Apps/save-relay` (`prepare::relay_app_folder`, #365). The Mac hub's Prepare writes both Apple targets into one prepared folder, `<data root>/prepared/`.

Rules that keep it portable: `crates/core` links no OpenSSL (the hub's crates are `mdns-sd`, RustCrypto `spake2`, `chacha20poly1305`, `sha2`, behind feature `hub`) and has `#![forbid(unsafe_code)]`, though it always pulls in the recompiler and Capstone's C through `acnh-recomp`, also in the Android and iOS runtime builds (#778); it does run host programs (see [What Prepare needs on a hub](#what-prepare-needs-on-a-hub)). No `std::os::*` outside `platform` and `steam` except `#[cfg(unix)]` file modes and tests; every OS rule takes its folders from `platform::Vars`, so Linux, Windows and Mac rules are tested on every runner; tests build temporary folders and never read a real game file. The runtime holds the `unsafe` and FFI, apart from the Android app's JNI entry and device query (`app/src/android_launcher.rs`, `app/src/input/android.rs`).

## How it fits together

```mermaid
flowchart TD
    subgraph Faces
      App["app/: Rust + Slint<br/>Continue, first run, Saves, Settings, Fleet, About"]
      CLI["crates/cli: acnh-universal check | build | play | sync | steam-add | hub | fleet | manifest | playlog | cloud-upload"]
    end
    Steam["Steam Game Mode shortcut + artwork"] -->|"opens the app full screen"| App
    App --> Core
    CLI --> Core
    subgraph Core["crates/core: acnh_core"]
      Folder["gamefolder, nso, version (the gate)"] --> Prepare["prepare: stages tools, game, version, recompile, shaders, fonts, build; delivery"]
      Prepare --> Assemble["assemble, pack_folder: the contained app"]
      Launch["launch: status, pull, run, push"] --> Saves["saves, savecard, backup"]
      Launch --> Relay["relay: save-relay adapter, cloud game download"]
      Hub["hub, bundle, fleet (the CLI and the desktop launcher serve and publish; the launcher pulls)"]
      SteamMod["steam, vdf, artwork"]
      Update["update"] --> Prepare
    end
    Prepare -->|"recompile stage"| Recomp["crates/recomp: acnh_recomp"]
    Prepare -.->|"dotnet, zstd"| Host["host tools"]
    Recomp -->|"C++ in gen/"| GameLib["the game code: gen/ + games/acnh/ (C++, built on the hub, linked into the player)"]
    Launch -->|"NX_DATA_ROOT, NX_GAME_ROOT"| Player["the player"]
    subgraph PlayerParts["the player"]
      RT["crates/runtime (Rust): 11 groups, the SDL hosts and main, relay, appgame"]
      Wr["runtime/src: *_wrapper.cpp shims, host glue, Android native side, saves, local play, amiibo, NookKit (C++, stays for 1.0, #352)"]
      NVN["runtime/src/nvn, vk_*, mtl/, ui/ (C++, stays)"]
    end
    Player --> PlayerParts
    Wr --> RT
    NVN --> VK["Vulkan, MoltenVK, Metal"]
    Relay --> SR[("iannitram/save-relay")]
    Shell["android/: Home (the start screen), HubPull, GameDownload, DropboxAuth, Relay"] -->|"the game into <files>/game/"| Player
    Hub <-->|"home network or tailnet, paired only"| Peers[("my other launchers")]
```

## Modules: `crates/core` (`acnh_core`)

| Module | Status | Owns | Musts |
|---|---|---|---|
| `error` | present | `Error` with a stable `code()` and a plain message per variant (`RelayUnreachable`, `RelaySignIn`, …); messages name files, never their contents. `RelaySignIn` is a rejected credential; a missing one is not a variant but `Error::Saves(relay::SIGN_IN_MISSING)`, compared by equality (`crates/cli/src/sync.rs`). `NotBuilt` and `not_built!` were removed (PR #408) | all |
| `platform` | present | `Os` with `key`/`from_key`; `Vars`; `AppDirs::for_os` (`<config>/acnh-universal`; `<data>/acnh-universal` with `install/`, the data root `install/root`, logs `install/logs`; on the Mac both are `~/Library/Application Support/ACNH-Universal`); `atomic_write`, `atomic_write_with` (#245); `link_dir`, `unlink_dir`, `is_dir_link` | M1, M2 |
| `version` | present | `Version` (3.0.2, 3.0.3, 2.0.7, 1.0.0) with name, build id, `native60`, `from_name`; `RECOMMENDED`; `from_build_id`, the gate that refuses any other build | M1 |
| `nso` | present | `build_id` from the first 0x60 bytes of `exefs/main`, `read_build_id` | M1, M14 |
| `nso2bin` | present | `parse` (pure-Rust `lz4_flex`), `Nso::image`, `write` (through `platform::atomic_write`, PR #373) | M1, M13 |
| `gamefolder` | present | `GameFolder` (root, `exefs/`, `romfs/` or `extract/romfs/`, `aoc/<index>/`, `from_importer`, version), `check` naming the first missing file | M1 |
| `config` | present | `Config` of `Line`s: `parse`, `get` (last wins), `enabled`, `set`, `to_text`; `config.ini` in the data root and `launcher.ini` in the settings folder | M2 |
| `profile` | present | `DeviceProfile` (amd-handheld 30 fps, strix-halo-tablet 60 fps, desktop), `builtin`, `by_id`, `detect`; settings as `config.ini` entries | M2 |
| `recipe` | present | `Hub` (strix-halo, desktop, mac), `hub_for`, `serves`, `hub_by_key`; `Stage` (tools, game, version, recompile, shaders, fonts, build) with `from_line`; `output` per target; `MAC_APP` | M1, M11 |
| `prepare` | present | See [Prepare](#prepare) below. `prepare/`: 15 files, 7,649 lines (`mod`, `runner`, `tools`, `game`, `recompile`, `shaders`, `build`, `deliver`, `toolchain`, `redact`, `local` (one local build for the CLI's `build` and the launcher, #348), `media` (libvpx, libvorbis and libogg for a Linux player, built when the system has none, #532), `dev` (the hidden `acnh-universal dev` commands), and `level`, `level_rule` (#503: the x86-64 level rule, one pure file the prepare, the runtime's `files/ffi_extra.rs` and the launcher share; `cpu.txt` and `rev.txt` written after the Build stage; the Build stage is redone when the level differs; the player refuses a library above the CPU's before loading it) | M1, M13, M14, M18 |
| `pack_folder` | present | The contained Linux and Windows app folder (#191, #190): `app_out_dir`, `app_out_dir_for`, `PackContext`, `pack_folder_with`, the `app_dir` key in `launcher.ini`, `check_prepared`, refusal inside a git work tree; it rebuilds a pack without a current key through `prepare::pack_prepared` when the game's RomFS is at hand (PR #373) | M2, M3, M18 |
| `assemble` | present | After the build stage, the self-contained player (1.22b): `assemble`, `Plan`, `assemble_with` behind a `Tools` seam (`patchelf`, `install_name_tool`, `codesign`). Linux: `acnh` and the libraries a stock system may lack beside it, found through `$ORIGIN`. Windows: `acnh.exe` and the DLLs it imports. Mac: `ACNH-Universal.app` with `Contents/MacOS/acnh`, the Vulkan loader and MoltenVK in `Contents/Frameworks`, an ad-hoc signature, arm64 only, refused inside a git work tree. `player`: the program a launcher starts. The recompiled code is linked into the player; no game library is shipped on desktop | M1, M4, M11, M14 |
| `appgame` | present | The phone game download and Android's private storage layout. `install`, `install_with` (copy a prepared folder into `<files>/game/`); `Manifest`, `ManifestFile` (`manifest.json`, the one writer: `Manifest::new`/`scan` refuse an empty build id or ABI, `write_to` checks the files before it renames, reached by `acnh-universal manifest` (#368); `version`, `build_id`, `nx_game_abi`, each file's path, size and SHA-256; a hand-written JSON parser); the blocking `DownloadTransport` trait and `download` (resume over `game.partial/`, hash check with one refetch, free-space check, one rename, read-only); `partial_bytes`, `verify_partial`, `install_partial` for iOS's background session; `sha256_file`. Used by the desktop cloud download and by iOS. **Android's download does not use it**: `GameDownload.java` is its own implementation, with the same build id and ABI refusal | M14, M18 |
| `msg` | present | Reflows extracted dialogue, mail and tutorial messages for the pt-BR mod (1.30): SARC order, MSBT sections and UTF-16 control tags preserved, archives replaced as a batch. Font advances are read in Rust from the game's own dialogue font (`ttf-parser`, the unhinted advance at 100 px in 1/64 px; no Python, #335) and compression comes from the `zstd` program; when `zstd` is missing the reflow stays pending with a message naming it, so the next Prepare retries it (#334) | M1, M13 |
| `pack` | present | `romfs`, `romfs_range`, `romfs_size`, `spirv` write the `NXRP` and `SPK1` packs. Both write a temp file, sync and rename, so a killed run leaves the old pack; the deliver paths rebuild a pack whose key record is missing (#333 / PR #373) | M1, M13 |
| `sarc` | present | Parse and rewrite endian-aware SARC archives; `fix_archives` (an error naming `zstd` when there are archives and `zstd` cannot run, PR #388) | M1, M13 |
| `shaders` | present | `plan`, `extract`, `cleanup`, `Runner`, `stage_with`: plan and extract shader groups in Rust (`crates/core/src/maxwell/`: `yaz0`, `containers`, `exefs`, `model`; the Python is gone, #456, #491–#495), find a .NET 10 SDK and the harness (`tools/maxwell/spirv_harness`, built to `private/build/spirv_harness/`), translate with optional SPIR-V validation, check the summary. When the extract summary has failed groups `extract` returns an error, so `.shaders.key` is not written and the next run extracts again (PR #388). On macOS the translator runs with `DOTNET_TieredCompilation=0` and `DOTNET_EnableWriteXorExecute=0` | M1, M13 |
| `glyphs` | present | The shared button TrueType font and the ParkExt rewrite for Xbox, PlayStation and Switch layouts (`button_font`, `controller`, `geometry`, `truetype`, `variants`); uses the `zstd` program; writes no `shared.ttf` when no host font is found | M1, M5, M13 |
| `saves` | present | `save_dir` (`<data root>/user/device_save`), `backups_dir`, `REQUIRED`, `is_synced`, `check_island`, `relay_manifest` | M6 |
| `savecard` | present | `SaveCard` (save time, device, play time, version, picture), `read_card` from `launcher-card.txt` (the relay's `saved` and `file_modified_ns` lines override the `main.dat` time), `latest`, `side_by_side` and `readable_stamp` (save-relay's RFC 3339 stamp in the card form; used by Continue's held message) in UTC, and `side_by_side_with` and `readable_stamp_with`, which take a UTC offset: the launcher shows local time through them (`app/src/local_time.rs`, #433) | M10 |
| `backup` | present | `stamp` (UTC), `is_stamp`, `backup_saves`, `backup_saves_pruned`, `backup_before_replacing` (what the launcher's Play anyway and keep-the-relay's-island and the CLI's `--keep relay` call: `None`, writing nothing, when the save folder does not exist, as on a device that never played; otherwise `backup_saves_pruned`), `list`, `prune` (`KEEP` = 10): flat `user/backups/<stamp>/`, copied into `.backup-staging-<stamp>`, read back and checked, then renamed into place (#465). `list` and so `prune` count only `YYYYmmdd-HHMMSS` names, so the game's own `<island> <hash>/<stamp>/` folders are left alone (PR #386; the runtime's stamp is UTC too). The two layouts are still two | M7 |
| `update` | present | `update` backs up, prunes, rebuilds, checks the saves afterward and reports the backup on failure; with no save folder yet (a device that never played) it only runs `rebuild` and returns `Updated { backup: None, files_before: 0, files_after: 0 }` (`Updated.backup` is an `Option<PathBuf>`). The only caller of `prune` | M7 |
| `launch` | present | `Relay` and `Game` traits; `RelayOff` and `Player` (the two faces' one copy); `RelayStatus` (Ready, RelayNewer, LocalNewer, Held, Unavailable, Conflict, Off); `Sync`, `Keep`, `Played`; `play` (pull, conflict with both cards, run, push). `Sync::Offline` at the pull refuses play (#168) | M6, M10 |
| `bundle` | present | `Bundle` (target, version, commit, build id, files with size and SHA-256), `DEVICE_OWNED` (`root`, `logs`), `is_forbidden`, `to_text`/`from_text`, `manifest`/`verify`, `check_sizes` (existence and size only, for the window thread), `install`, `recover_install`. `install` renames the install to `.old`, moves the new one in, then moves `root/` and `logs/` over, so the island is in `.old` or in the install at every step; `recover_install` (also called at the start of `play`) finishes an interrupted install (#340 / PR #394). `hub::publish_build` calls `manifest` | M11, M14 |
| `fleet` | present | `DeviceRecord`, `Drift`, `drift`, `warning`, `to_line`/`from_line` | M11 |
| `hub` (feature `hub`) | present | `is_home_network`; `announce`, `discover` (mDNS `_acnh-universal._tcp`, `SERVICE`); `Transport`, `TcpTransport`, `MemoryTransport`; `PairingSession`, `pair`/`pair_in` (six-digit SPAKE2; `MAX_FAILED_ATTEMPTS` = 3, `CODE_LIFETIME` = 5 min; `generate_code` makes the code), `read_peers`, `remove_peer`; `serve`/`pull` (sealed, chunked: `CHUNK_SIZE` 64 KiB, `IO_TIMEOUT` 5 min); `Found`, `Peer`, `Clock`. `hub/publish.rs` (#357 / PR #378): `publish_build` seals an install into `builds/<build id>/` with `bundle.txt` written last (the newest two builds per target are kept) and `resume_dir`, the stable `<data>/.hub-pull` cache. `hub/host.rs`: `HubHost` announces and serves with a generated code that is replaced when used up or expired, one thread per connection (at most 32), a failed accept skipped, a bad `bundle.txt` skipped by `newest` (#359 / PR #379). `hub/prepared.rs`: `serve_prepared`/`pull_prepared`/`pull_prepared_desktop`, the prepared-data protocol, per-target `Layout` (Android; Linux and Windows serve `romfs.pak`, `spirv.pak`, `analysis/`, `aoc/`, `fonts/`, `mods/` for the contained `game/` folder; the manifest target must equal the pulling target; unchanged files of the installed `game/` are reused by their cached hashes, #685); `lock_install_and_sweep` takes the install lock and removes stale staging folders. `hub/service.rs`: `serve_request`, `pair_hub`, `pull_hub`, `pull_hub_prepared`, `pull_hub_prepared_app`, `pull_hub_prepared_desktop`, `prepared_root` (Android from the prepared folder, Linux and Windows from its `linux/` and `windows/` folders; `serve_request` serves only the targets the hub's role builds), `report_hub`, `report_hub_build`, `read_fleet`. `acnh-universal hub serve` and the desktop launcher's Fleet page host; the launcher also discovers, pairs and pulls. A hub listens on its home-network address and, when it has one, its tailnet address at the same port, serving and pairing identically on both; `local_tailnet_address` and `pick_listen_addresses` find those addresses, mDNS stays on the LAN, and the tailnet address is shown to the owner and added to the TXT properties as `tailnet=<ip:port>`. A hub serves the prepared game only to its paired devices, over the home network or the tailnet (owner ruling on #358, 2026-12-01); `hub serve` logs one line per request (#539). [Peer scan](peers.md) | M9, M11, M18 |
| `vdf` | present | Steam binary KeyValues `Value`, `write`, `read` (`MAX_DEPTH` = 64) | M2 |
| `steam` | present | `crc32`, `shortcut_app_id`, `rungameid`, `userdata_roots`, `shortcut_entry`, `upsert` and `upsert_replacing` (the same app id, or the launcher's own older entry by name and AppImage or packed exe; the replaced entry's grid files are removed), `write_shortcut` (Steam closed; the first `.bak` is kept), `steam_running` (one check for the app and the CLI; fails closed), `game_mode`, `CLOSE_STEAM`, `launcher_shortcut`, `launcher_shortcut_for`, `add_launcher` (find the user folder, write the icon, build and write the shortcut: the app's Add to Steam and the CLI's `steam-add` both call it), `assets_dir`, `assets_dir_for` | M2 |
| `artwork` | present | `Art` (grid, wide grid, hero, logo, icon), `file_name`, `size`, `grid_dir`, `paths`, `build` (the images, made by the app and the CLI alike); made from the game folder's icon, else `assets/acnhrecomp.png` | M2 |
| `relay` (feature `relay`) | present | `SaveRelay`: `open` (`Ok(None)` only when there is no config; set up but with its password or token gone from the credential store, Nextcloud or OAuth, it is `Err(Error::Saves(SIGN_IN_MISSING))`, "the save sync sign-in on this device is missing: sign in again in Settings", so Play does not drop to sync off and let the island drift), `with_root`, `with_version`, `pull_with`, `map_sync`, `checkpoint` (`Checkpointed`, `Remark`), `remote`, `service`, `dropbox_tokens`; `setup_nextcloud`, `start_code_sign_in` (the code flow in any environment, used by the iPad, PR #376), `start_sign_in`, `finish_sign_in`, `finish_sign_in_cancellable` (`CANCELLED`), `forget`. The cloud game download: `RemoteDownloadTransport`, `download_game_from_remote`, `download_game_from_relay` (and `_watched` forms for progress); the bytes come in bounded ranges from save-relay's own range reads, so a big file is never held whole and a resume continues at its offset (#339, #466); feature `cloud-stream` adds `relay/cloud_stream.rs` (`DropboxStreamTransport`, `upload_game_to_dropbox`, `collect_linux_cloud_files`, #321). `relay/file_store.rs`: the Mac keeps the save-sync login in one `0600` file instead of the keychain (#431). `relay/loopback.rs`: the OAuth loopback listener, its request head capped at 8 KB (#611). `open_or_off` (the adapter or `RelayOff`, for the app and the CLI). The device name (`machine::machine_name`, public, shared with the launcher and `sync setup`) tries the environment, then the `hostname` command, then `device-<6 hex>`, keeps the part before the first dot (`Name.local` is `Name`, `short_host_name`), and is stored at setup; the launcher card write after a finished pull or push is best effort (#338 / PR #382) | M6, M18 |
| `archive` | present | unpacks the archives Prepare downloads (`.tar.gz`, `.tar.zst`, `.zip`) and the fan-mod zip in Rust, with no host Python, `tar` or `zstd`; an absolute path or `..` is refused and a link out of the destination skipped | M1, M13 |
| `player_env` | present | the environment the launcher hands the player (`NX_DATA_ROOT`, `NX_LOG`, `NX_GAME_ROOT`), one builder for the app and the CLI; on the Mac it makes the data root and `logs/` first | M1, M4 |
| `machine` | present | this machine's name, one rule for the app and `sync setup` (see `relay`) | M6, M11 |
| `fsutil` | present | read-only and writable trees, a streaming SHA-256, the git work tree check and a filtered tree copy, shared by the packers and the Mac assembler | M1, M14 |

`platform`, `vdf`, `steam`, `artwork`, `backup`, `bundle`, `fleet`, `launch`, `update`, `hub` and the shapes of `error`, `savecard`, `profile` and `recipe` are copied from iannitram/totk-universal (MIT) with credit in the file header.

### Prepare

`Request` (game, out, target, jobs, source, `FanMods`, `delivery`, `install`); `prepare`, `prepare_with`, `prepare_installed`. A packaged source is copied to `<data>/source/<commit>/` on every run and the build runs there (a refresh keeps `private/`, and a copy for a new commit inherits `private/` from the newest earlier copy, #332 / PR #393); a package from another commit is refused. Stages run in order (`rust_tools`, `rust_game`, `rust_version`, `rust_recompile`, `rust_shaders`, `rust_fonts`, `rust_build`), each skipped when its outputs are there (the Tools stage also reruns when `tools_current` finds a tool missing or its pin changed, and the Build stage also reruns when the player's source hash is missing or changed, `build/.player-hash`); a skip says so (PR #388); a failure is a redacted `Error::Build` naming the stage. The stages run through the `ScriptRunner` trait (`prepare/runner.rs`, whose `run` doc still names the removed `Step::Script`); `Step` and the script-following code were removed in PR #408 (#336).

- **Records in the prepared folder:** `.prepare-tools.json` (the Tools stage is skipped when it exists), `.fan-mod-settings`, `game_source.txt`, `gen/.recomp-hash`, `build/.player-hash`, `.speedfix-old-patch`, `.shaders.key`, `.romfs.pak.key`, `.spirv.pak.key`, and `private/.tools-stamp` (the imgui, Ryubing, CMake, Ninja and private .NET pins and a tree hash of the shader harness) (`redo_unless_current`, `tree_key`, `file_key`: paths, sizes and modification times, PR #319).
- **The recompiler staleness check** (`recomp_hash`, #227) hashes `acnh_recomp::EMITTER_FINGERPRINT` (a SHA-256 of the recompiler crate's `src/`, from its `build.rs`) and the four `NX_REGCACHE*` switches, so a changed emitter invalidates `gen/`; `driver::recompile` removes chunks past the new count and `prepared_gen` compares `gen/.recomp-hash` (#331 / PR #381). The "version" term of the three pack and shader keys is `build_version()`, `<workspace version>+<fingerprint of core's `src/`>`.
- **The player staleness check** (`player_hash`, #575) hashes the player's inputs under the source (`runtime/`, `crates/`, `games/`, `prepare/`, `third_party/`, `assets/`, the top-level `CMakeLists.txt`, `Cargo.toml`, `Cargo.lock`, and `cmake/` if present; build outputs, `private/`, `.git/` and symlinks are skipped) with the target's key; `build/.player-hash` records it, and a missing or different one rebuilds the player.
- **Tool pins** (`tools/versions.env`, embedded by `include_str!`: `VK_HEADERS`, `LLVM` 23.1.3, `SDL3` 3.4.16 (`SDL3_IOS` 3.4.18), `MOLTENVK`, `IMGUI`, `RYUBING`, `DOTNET`, `FFX`, `DLSS`, `CMAKE_VERSION` 4.4.5, `NINJA_VERSION` 1.13.2; vcpkg at a commit): `download_file` checks each download against `tools/downloads.sha256` and stops on a mismatch or an unlisted URL; `.tools-stamp` makes a changed imgui, Ryubing, CMake, Ninja or .NET pin or a changed harness refetch and rebuild (#328 / PR #413, #332 / PR #393). `tools/check_pins.sh` runs in CI.
- **Fan mods:** `install_mods`, `install_mod_archive`, `find_speedfix_patch`, `speedfix_args`. `find_speedfix_patch` looks for `speedfix_main.pchtxt` (or `speedfix_main_302.pchtxt`) in the game folder, its `exefs/`, `private/mods_cache/` and the output folder, which the owner puts into each machine's game folder by hand (ruling on #669); without it a computer builds at 30 FPS and says so. The copies in `prepare/recomp/acnh/` are read only by upstream's C++ Prepare and a recompiler test (#780).
- **Targets.** `mac` (`mac_deliver`): preflight, stages, packs if missing, `assemble`, `tools/package_mac.sh` → `<delivery>/ACNH-Universal-<version>.zip`. `ios` (`ios_deliver`): preflight, stages, packs, refusal without a 32-hex build id or the runtime ABI, `tools/build_ios.sh iphoneos <out>/gen <out>/build-ios`, optional `tools/bundle_mods.sh`, `tools/package_ios.sh --game`, then `--small --no-folder` and `stage_ios_delivery` → `<delivery>/small/` with `manifest.json` (`IOS_SMALL_FOLDER`, `nx_game_abi`). `android` (`android_deliver`, `stage_android_delivery`): preflight (`check_android_delivery`: the relay app folder exists), packs, the same build-id and ABI refusal as iOS (`game_build_and_abi`), then always `tools/build_android.sh --no-phone-prepare --gen <out>/gen --build <out>/build-android --out <out>/apk-android`, and stages only the `libacnh_game.so` that run made, with the game files and `manifest.json`, into `<relay app folder>/acnh-universal-game/android/` (#365). The deliver paths call `pack_stage` every time, a no-op while the pack keys match (PR #373). `stage_game_delivery` swaps folders through `.<name>.new` / `.<name>.old` with `remove_dir_retrying` (5 tries, 1 s apart, PR #318).
- **Checks:** `toolchain`, `toolchain_with`, `Missing`, `preflight`, `check_delivery`, `check_outside_git`, `redact`. They check cargo, clang, curl, Xcode tools and Homebrew formulae on the Mac, SDL3/libvpx/libvorbis on Linux, MSVC on Windows; for `ios`, the SDK, cargo and the Rust target. Since PR #388 they also check `tar`, `zstd` (a warning) and `patchelf` on Linux (a warning), with SteamOS hints. They still do not check `bash`, `cmake`, `ninja` or the Vulkan headers for `ios`, or anything for Android (#334 follow-up).

### What Prepare needs on a hub

Every hub needs, at run time (no Python since #335, #456, #498):

| Need | Used by | Checked by `toolchain`? |
|---|---|---|
| .NET 10 SDK | the shader translator (`spirv_harness`, built from Ryubing fetched from Codeberg) | downloaded when absent |
| `zstd` (program) | `sarc`, `msg`, `glyphs` | yes (a warning, #334) |
| `curl`, `tar`, `git`, `bash`; `patchelf` and `patch` on Linux; `codesign`, `install_name_tool`, `xcrun` on the Mac; `cmd`, `vswhere`, vcpkg on Windows | fetching, assembling, signing, the shader tool's build | `curl`, `tar`, `patchelf` (a warning) and `patch` on Linux (#529) |
| network during Prepare | GitHub, Codeberg, Microsoft; SPIRV-Cross through CMake `FetchContent`; SDL3, MoltenVK and libvpx for iOS; the mods from upstream's release | no offline mode |
| iOS target: Xcode's `iphoneos` SDK, the `aarch64-apple-ios` Rust target, Homebrew `cmake`, `ninja`, `vulkan-headers` | `build_ios.sh` | the first two |
| Android target: the Android SDK (`ndk;28.2.13676358`, `build-tools;35.0.0`, `platforms;android-35`), JDK 17+, the `aarch64-linux-android` Rust target; libvpx is built by `build_android.sh` when missing, kept under the prepared folder (#366, #516) | `build_android.sh` (its own preflight) | none in `toolchain` |
| a host font (five fixed paths, DejaVu on Linux) | `shared.ttf` | no |

## Modules: `crates/recomp` (`acnh_recomp`)

The recompiler on every hub (3.05, #49). It replaced upstream's Python `recomp/`, deleted in commit `40bd295` (PR #286); the file headers no longer cite those Python files (#350 / PR #385). `load.rs`, `ehframe.rs` and `analyse.rs` return an error on hostile NSO input instead of looping or allocating without bound; `examples/recomp-bench.rs` times analyse and emit on a synthetic module.

| Part | Status | Files | Order |
|---|---|---|---|
| `Load` | present | `load.rs`: segments (its own LZ4), symbols, relocations | 3.01 |
| `Analyse` | present | `analyse.rs`, `ehframe.rs`, `decode.rs` (targeted AArch64 decoding: branch targets, jump tables) | 3.02 |
| `Emit` | present | `emit/mod.rs (branches, the jump-table switch, setjmp, system registers, function assembly), `integer.rs`, `memory.rs`, `regcache.rs`, `fp.rs`, `neon.rs`, `neon_wide.rs`, `structured.rs`, `extension.rs`. Capstone 5.0.6 (`capstone-sys`, ADR 0007) supplies operands. Saturating and rounding NEON forms on 64-bit lanes go through 128-bit intermediates since PR #380 (checked against Unicorn; how often the game uses them is not counted, #349) | 3.03, 3.04 |
| driver | present | `driver.rs` (chunking, workers, `.pchtxt` patches with `@flag offset_shift`, removes chunks past the new count, logs progress while workers run), `stats.rs`, `main.rs` (the `acnh-recompiler` binary), `examples/recomp-emitter.rs` | 3.05 |

Upstream's C++ recompiler `prepare/recomp/` is a second, separate recompiler (about 5,900 lines with Capstone 5.0.7 vendored in `third_party/capstone`), still built on desktop as `nx_recomp`, `acnh_recomp` (the Rust binary is `acnh-recompiler`, ADR 0007) and `recomp_test`; the APK no longer carries it (#721). Only its source guard `recomp_source_test` left the build (#247); the file was deleted in PR #385. One recompiler is #351.

**The check.** `tests/recomp_emit.py` runs the Rust `recomp-emitter` example in four cache and hook modes, checks three substrings in the output, then runs `tests/difftest.py`, which executes Rust-emitted statements against Unicorn. There is no comparison with a Python driver any more. It now includes the 64-bit-lane corpus words of PR #380 (`--per-shape 6 --states 24`). An instruction the emitter does not handle (`unhandled <mnemonic>`, or a statement with `unimpl`) fails the run: `recomp_emit.py` passes `--max-unhandled 0`, since the handwritten corpus is meant to be fully handled. Linux CI runs it with `capstone==5.0.6 lz4==4.4.5 unicorn==2.1.4` and the runner's `clang++`.

```sh
cargo build -p acnh-recomp --example recomp-emitter
python3 -m tests.recomp_emit target/debug/examples/recomp-emitter
```

If the default scratch address is unavailable on macOS, pass `--buffer-addr 0x600000000000`.

## The player: `crates/runtime` (`acnh_runtime`) and `runtime/src`

`crates/runtime` is a static library linked into the player; each Rust group exports `extern "C"` symbols (header from `cbindgen`, not checked in) that a C++ file in `runtime/src` calls. `build.rs` can drive the CMake build of `runtime/`; `tests/fake_game/` is the synthetic game of the boot smoke test. A player cannot link without the Rust archive.

**What is Rust and what is not.** Rust: 42,780 lines in `crates/runtime/src`. C++ outside the renderer and the overlay in `runtime/src`: 45 top-level `.cpp`/`.mm` files, 18,861 lines. All of it stays for 1.0 under the owner's ruling of 2026-12-04 on #352 (SPEC M13), with a port after 1.0, saves first (#795); [C++ that stays](#c-that-stays-spec-m13) lists each file with its category. The host for Linux, macOS, the iPad and Windows (window, event loop, input, audio, OS calls, crash handler, `main`) moved to Rust in 4.17b (#517–#522, #629, #630, #633, #638, #639, #656, #657).

| Group | Rust (`crates/runtime/src`) | C++ beside it (`runtime/src`, all staying for 1.0) |
|---|---|---|
| `Config` | `config.rs` 1,929 | `config_wrapper.cpp` 170 |
| `Time` | `time.rs` 868 | `time_wrapper.cpp` 364 |
| `Audio` | `audio.rs` 1,596 | `audio_wrapper.cpp` 325 |
| `Memory` | `memory.rs` 1,152 (compact layout on an iOS device, desktop layout elsewhere) | `memory_wrapper.cpp` 293, `compact_layout.cpp` 58 |
| `Input` | `input/` (5 files, 3,787) | `input_wrapper.cpp` 367, `touch_layout_wrapper.cpp` 106, `touch_input.cpp` 201 |
| `Loader` | `loader/` (3 files, 2,320; `acnh_loader_boot(dynamic, expected_abi)` stops the boot when the player's `nx::kRuntimeAbi` is not `RUNTIME_ABI_VERSION`, and `tests/abi.rs` checks the two agree) | `loader_wrapper.cpp` 382 |
| `Kernel` | `kernel/` (6 files, 3,828: state, svc, ipc, ipc_trace, diag; the one handle table, the yield back-off; IPC replies are clamped to the 0x100-byte message area, #353) | `kernel_wrapper.cpp` 547: the C++ objects behind host handles, event state, the `sm:` registry |
| `Saves` | `saves/` (6 files, 3,228: save folder, users, zip, the game's own backups, the JKSV scan, storage) | `saves_wrapper.cpp` 442 (the `acc:u0` services), `save_storage.cpp` 583, `save_profiles.cpp` 455, `save_unlink.cpp` 359, `save_lock.cpp` 89, `hle_olsc.cpp` 445 |
| `Files` | `files/` (3 files, 2,707: romfs, packs, fonts, glyphs, shaders, aoc, mods, the library level) | `files_wrapper.cpp` 545 (also loads a from-folder game library) |
| `Services` | `services/` (9 files, 6,257: am, set, process, fonts and vi, ldn, net, nfp, movie, the vblank rate) | `services_wrapper.cpp` 1,868 (the service-object graph, movie decode, the registrations); local play `hle_vsock.cpp`, `ldn_link.cpp`, `ldn_lan.cpp`; amiibo `nfp_host.cpp`, `amiibo_decode.cpp`, `acnh_amiibo_hook.cpp`; `nookkit.cpp` |
| `Platform` | `platform/` (17 files, 10,752: `mod.rs`, `unix.rs`, `unix_main.rs`, `windows.rs`, `windows_main.rs`, `thermal.rs`, `perf_hint.rs`, and `sdl/` with the window, event loop, input, pads, audio and sleep) | `platform_wrapper.cpp` 901 (forwards for thermal, performance hints, window and picker state, volume), `platform_unix_host.cpp` 346 and `platform_win_host.cpp` 226 (the settings and touch hooks, the config, loader and boot calls, the iPad's `game_root`, the crash dump), `cpu_guard.cpp`, `test_virtual_pad.cpp`, `appgame_ios.mm`; Android's native side is C++: `platform_android_wrapper.cpp` 2,090, `platform_android_input_wrapper.cpp` 469, `platform_android_audio_wrapper.cpp` 290, `platform_android_rumble.cpp` 374, `relay_android.cpp`, `hub_android.cpp`, `amiibo_import.cpp` |

Also in `crates/runtime`:

- **`ffi.rs`**: the helpers every group shares: `host_log` and the C-string readers. **`env.rs`**: sets the process environment for Rust and the C++ `getenv` alike (Windows needs both). **`sync.rs`**: poison-tolerant locks (below).
- **`relay`** (iOS and Android only): the player's save sync. `relay.rs` (1,367, with `relay_android_parts.rs` 418) is platform-free: `decide` and `Action`, the `Prompt`, `Connector` and `Settings` traits, `FileSettings`, `Roots`, `Player::before_game`/`after_game`/`checkpoint`/`resume`. `relay_ios.rs` (841): the Keychain store, the `UIAlertController` prompts (Nextcloud, or Dropbox through Safari and a pasted code), and the `acnh_relay_*` exports. `relay_android.rs` (563): the `acnh_relay_android_*` exports (`_terminate` bounds the final push to 3 s, #354) called from `runtime/src/relay_android.cpp` (the JNI natives of `Relay.java`); Dropbox only.
- **`appgame`, `appgame_ios`** (#231, after 1.0): `appgame.rs` drives `acnh_core::appgame` step by step as JSON; `appgame_ios.rs` holds the Dropbox sign-in for the download and the `acnh_appgame_*` exports. `runtime/src/appgame_ios.mm` shows the first-start screens and moves the bytes in a background `URLSession`.
- **`hub_android`** (Android only): the bridges `HubPull.java` calls, with `runtime/src/hub_android.cpp`.
- **`aes_ctr.rs`**: AES-128-CTR for the save unlinker (`save_unlink.cpp`).
- **Tests:** `tests/ios_relay.rs`, `tests/android_relay.rs` and `tests/ios_appgame.rs` include the platform-free sources by path so they run on every desktop runner; `tests/header.rs` checks the generated header against the hand-declared prototypes; `tests/abi.rs` the ABI number.

Every `unsafe` block in `crates/runtime` carries a `// SAFETY:` line, and `clippy::undocumented_unsafe_blocks` enforces it (#356). The from-folder player (`NX_GAME_DYNAMIC`) loads its game library from `game_root()`.

Kernel env (`kernel/`): `NX_YIELD_BACKOFF=start_us,cap_us` (default `2000,250`; empty or `0` = off) makes a guest thread that yields in a loop without changing x19..x28 sleep per yield; `NX_SPIN_NAPS=1` takes precedence with the older flat 0.5 ms nap.

### Panics and locks (#402)

Decision: the runtime keeps unwinding. No profile sets `panic = "abort"`. Why: (1) `relay.rs`, `relay_android.rs`, `relay_ios.rs` and `hub_android.rs` use `catch_unwind` so a bug in a save-relay worker or a JNI or iOS entry point shows an error instead of killing the game mid-session and losing the save push; (2) `panic = "abort"` is set per profile for the whole workspace, and `cargo test` needs unwinding; (3) a panic that reaches an `extern "C"` entry point already aborts the process, so the game path fails fast without the flag. The game thread on Unix and Windows runs under `extern "C-unwind"` with `catch_unwind`, so a panic or a foreign exception writes a crash report (#682, #696). Locks are poison-tolerant: `crate::sync::LockExt::lock_or_recover` (`crates/runtime/src/sync.rs`) takes the guard of a poisoned mutex; `CondvarExt::wait_or_recover` and `wait_timeout_or_recover` do the same for condvar waits. Use them instead of `lock().unwrap()`.

Header drift (#402): `acnh_runtime.h` is generated into `OUT_DIR` on every build and is not committed. The `*_wrapper.cpp` files include it, so the compiler checks each call against the generated prototypes. The files that still hand-declare `acnh_*` functions (`appgame_ios.mm`, `hub_android.cpp`, `relay_android.cpp`: iOS or Android only) are compared with the generated header by `crates/runtime/tests/header.rs`.

### C++ that stays (SPEC M13)

The owner's ruling of 2026-12-04 on #352, quoted in SPEC M13: the C++ below stays for 1.0, by category, and is ported after 1.0, saves first (#795). The renderer, the overlay and `games/acnh/` stay as SPEC already allowed. Online play (hostnet, ssl, npns, Nextendo, Mbed TLS) and `mod_manager` were deleted by the same ruling (#719, #720), and upstream's C++ Prepare left the APK (#721). Every top-level file in `runtime/src` at `e0658889` (45 `.cpp`/`.mm` files outside the renderer) is named in its category's row; a new C++ file there needs a place here and a category from the ruling, or the owner's word.

| Category (#352) | Files in `runtime/src` (lines) | What they are |
|---|---|---|
| Rust shims (the ABI boundary) | `config_wrapper.cpp` 170, `time_wrapper.cpp` 364, `audio_wrapper.cpp` 325, `memory_wrapper.cpp` 293, `input_wrapper.cpp` 367, `loader_wrapper.cpp` 382, `kernel_wrapper.cpp` 547, `saves_wrapper.cpp` 442, `files_wrapper.cpp` 545, `services_wrapper.cpp` 1,868, `touch_layout_wrapper.cpp` 106 | the C++ side of each Rust group: the objects the recompiled code and the renderer call, forwarding to `acnh_*` |
| Platform pieces | `platform_wrapper.cpp` 901, `platform_unix_host.cpp` 346, `platform_win_host.cpp` 226, `cpu_guard.cpp` 116, `compact_layout.cpp` 58, `touch_input.cpp` 201, `appgame_ios.mm` 773, `test_virtual_pad.cpp` 337 | the host glue the Rust hosts call; the player's CPU-level check before any constructor (#503); the iOS compact guest window; the touch stick; the iOS first-start download screens; the scripted pad for tests |
| Android native side | `platform_android_wrapper.cpp` 2,090, `platform_android_input_wrapper.cpp` 469, `platform_android_audio_wrapper.cpp` 290, `platform_android_rumble.cpp` 374, `relay_android.cpp` 235, `hub_android.cpp` 63, `amiibo_import.cpp` 154 | the `NativeActivity` host (window, Vulkan driver choice, input, AAudio, rumble), the JNI natives of `Relay.java` and `HubPull.java`, the amiibo file import |
| Local play | `ldn_link.cpp` 503, `ldn_lan.cpp` 201, `hle_vsock.cpp` 601 | local wireless over the LAN, as upstream has it (a Won't for 1.0: kept, untested) |
| Saves (ported first after 1.0) | `save_storage.cpp` 583, `save_profiles.cpp` 455, `save_unlink.cpp` 359, `save_lock.cpp` 89, `hle_olsc.cpp` 445 | the save folder's moves and checked copies, profiles, clearing the online-account link, the save lock, `olsc:u` Island Backup kept on the device |
| NookKit | `nookkit.cpp` 1,574 | NookKit JSON patches from a mod's `romfs/NookKit/` (no CI test yet, #772) |
| amiibo | `nfp_host.cpp` 399, `amiibo_decode.cpp` 64, `acnh_amiibo_hook.cpp` 47 | `nn::nfp` on the host, the keyless dump reader, the camp-gate hook |
| Extras and diagnostics | `bug_report.cpp` 182, `frame_stats.cpp` 267, `discord_presence.cpp` 373, `cpu_profile.cpp` 219, `sampler.cpp` 351, `glyphs.cpp` 88, `app_icon.cpp` 19 | problem reports, frame and thread statistics, Discord presence, two sampling profilers, the in-game button icons, the window icon |
| C ABI headers | the `runtime/src/*.h` headers (with `controller_kind.h`, `device_class.h`, `game_root.h`; the 12 unused ones in `types/` are #771) and `runtime/include/nx/` (`cpu.h`, `game.h`, `guest.h`, `module.h`, `runtime.h`) | the ABI between the game library, the runtime and the renderer |
| Renderer (as before) | `runtime/src/nvn/`, `vk_bridge.cpp`, `vk_gen.cpp`, `vk_present.cpp`, `vk_swapchain.cpp`, `runtime/src/mtl/` | the NVN renderer on Vulkan, MoltenVK and Metal: aspect and safe-edge math (`nvn/nvn_aspect.cpp`, #91), CPU BC decode, the pipeline cache header (#243), the Mali work (#268, #467), Android pre-rotation (#250) |
| Overlay (as before) | `runtime/src/ui/` | the in-game settings overlay (`ui/settings.cpp`, `ui/i18n.cpp`) |
| `games/acnh` (as before) | `games/acnh/` | the per-game C++ the recompiled code links with, `versions.txt` |
| made on a hub, never committed | `gen/` | the recompiled game code (M14) |

The Android Vulkan driver choice lives in `platform_android_wrapper.cpp` (`load_vulkan`, `vulkan_preflight`): `NX_GPU_DRIVER`, else `video.gpu_driver` (auto, turnip, system, custom). On Adreno, auto loads the bundled Turnip through libadrenotools (patched, `third_party/patches/libadrenotools/`, checked by `tests/adrenotools_patches_test.sh`, #462); any other GPU, and any failure, uses the device's own `libvulkan.so`, which is what both 1.0 devices run.

## Faces

| Path | Status | Owns | Musts |
|---|---|---|---|
| `crates/cli` (`acnh-universal`) | present | `lib.rs` (`run(args, &mut Context)`, in-process for tests; `main.rs` calls `run_process`) and one module per command (`build`, `check`, `cloud`, `dev`, `hub`, `play`, `playlog`, `sync`, with `options` and `plain`; #610); `sync.rs` is desktop only. Commands: `check`; `build` (`--target ios\|mac` on the Mac delivers to Dropbox); `play` (`--profile`, `--keep relay\|here` answers the pull only, and `--keep relay` backs the local island up first only when there is one, `backup_before_replacing`, so it works on a device that never played; play stops with the `SIGN_IN_MISSING` error when save sync is set up but its sign-in is gone; exit 3 conflict, 4 held, 5 unreachable at the pull or at the push after the game, 6 push conflict after the game, which only `sync push --keep` settles; `--anyway`); `sync setup [--device]\|sign-in gdrive\|dropbox\|status\|off\|push [--keep]`; `steam-add` (the same artwork as the app); `hub publish --out <builds> --version <v>\|serve [--pair] [--prepared]\|pair\|pull\|report` (`serve --pair` prints `Pairing code: NNNNNN`; pulls resume from `<data>/.hub-pull`); `fleet`; `cloud-upload --os linux --install <folder> --prepared <folder>` (Dropbox only, `--os linux` only, #321); `manifest` (the one `manifest.json` writer, #368); `playlog --part --day --place --result` (the M12 log, `docs/PLAYLOG.md`, #441); `dev` (hidden: `fetch-zig`, `shader-tool`); `help`; `--json` prints the error `code()`. Usage errors exit 2; `--help` exits 0; `sync status` exits 5 when the relay cannot be reached, returns 0 when save sync is not set up, prints "the sign-in is missing: run sync setup or sync sign-in again" (and returns 0) for a lost sign-in, and passes any other error through; `build` without `--out` writes to `<data root>/prepared` for every target | M1, M2, M6, M11 |
| `app/` (`acnh-app`) | partial | The Slint launcher on desktop and, with feature `android-launcher`, on Android (`android_launcher.rs`, `LauncherActivity.java`), where it is packed only by `tools/build_android.sh --launcher` and nothing reaches it since `Home` became the start screen (#363); #784 decides whether it stays. `main.rs` (`--fullscreen` for the Steam shortcut), `shell.rs` (the session and the 16 ms timer that pumps jobs and polls pads; pad navigation is dropped while the window lacks keyboard focus, and closing the window is refused while a job runs, #342 / PR #374), `lib.rs`, `hub_host.rs` (the launcher's hub: on/off, code, paired devices), `fleet_report.rs` (this device's fleet record from the installed bundle, a real free-space figure through `fs4`, and the report to the paired hub after each sync or play) | M2, M4, M9–M11 |
| `app/src/play.rs` | present | Continue's action, the player as a child process (`Command`, which is why the Android launcher cannot start the game, #363), build progress, save-sync results with conflict and hold choices; `Request::SyncNow`, `Request::Retry` | M6, M10 |
| `app/src/build_actions.rs` | present | `BuildActions` (`game_folder`, `launch_location`, `installed`, `build`, `update`): Prepare and Update off the window thread, the contained folder (`pack_folder`), the hub pull. On the Mac hub Prepare runs both Apple targets. `installed` checks existence and size of each manifest file on the window thread (`bundle::check_sizes`); the SHA-256 pass is in `bundle::install` (#345) | M1, M7, M11 |
| `app/src/player_env.rs` | present | `player_setup`: the player's program and `build_missing`, with the environment from `acnh_core::player_env` (`NX_DATA_ROOT`, `NX_LOG`, `NX_GAME_ROOT` and the folders they need) | M1, M4 |
| `app/src/first_run/` (`mod`, `runner`, `cloud_install`, `folder_picker`, `steam`; #609) | present | Local Prepare and assembly off the window thread, through `prepare::local` (#348); a hub pull of the player and the prepared game (#358); `cloud_download_and_sync` (the cloud-first path, cancellable, #346); `pick_folder_native` (kdialog or zenity, offered only on Linux; on Windows "Parent folder" at a drive root lists the drives); device defaults and the Linux Steam shortcut with artwork. `FirstRun::needed` asks `BuildActions::has_game_here` (the game contained with the player, or `<prepared>/analysis/main.bin`, #345 / PR #405) | M1, M2, M10, M11 |
| `app/src/relay.rs` | present on desktop | `system()`, `choose` (the adapter, `RelayOff` or `RelayFailed`), `opened_each_step` | M6 |
| `app/src/relay_setup.rs` | present | The `RelaySetup` seam over `acnh_core::relay`, its runner, `RelaySettings`, `RecheckWhenClosed` (the device name comes from `acnh_core::machine::machine_name()`, as in `sync setup`), `fake::FakeSetup` (only under `test` or the `test-support` feature, which `app/tests/` turn on; never in a release build). Not linked on Android and iOS | M6, M10 |
| `app/src/vm/` | partial | `continue_page/` (10 files, split in #608: the states, the waiting push, Retry; the Held text shows the holder's time as a card time (`readable_stamp`); Play anyway on a device with no save folder takes the relay's island (the backup closure in `shell.rs` is `backup_before_replacing`, which then writes nothing); a set-up device whose sign-in is gone gets `RelayFailed` (`app/src/relay.rs`) with the `SIGN_IN_MISSING` text, not sync off; in `RelayUnavailable` Retry never starts a game and a waiting push is shown before a failed exit, in `RelayError` and `PlayerFailed` it runs Play again, which still pulls first; sync turned off leaves a failed push or a conflict (#344 / PR #395); the drift warning is fed by `fleet_report` and shown from the idle Ready state, #360 / PR #387), `saves` (Sync now; lists the game's island folders as backups), `settings` (the pt-BR and SpeedFix switches (#85); the save sync rows `RelayRows`), `about` (`offered_fixes.txt`, empty; the Slint notice), `fleet`, `first_run` (the five-choice Welcome, folder choice, hub discovery and pairing on a keypad, progress, save sync, device setup), `relay_setup`, `text_entry` (the on-screen keyboard), `hints`. `vm.rs` holds `Nav` and `InputDevice` | M8, M10, M11 |
| `app/src/input.rs`, `input/android.rs` | partial (#347) | gilrs events, keyboard, and on Android key events only (no stick or HAT) to `Nav`; the shared pad-kind rule (maker vendor id, then 8BitDo and Legion product and name rules, then name), hot-plug, last-used input, stick and D-pad repeat. `Nav::Quit` is produced by pad Select and F10: idle it hides the window and ends the loop, busy it does nothing. Whether the opt-in Slint launcher on Android gets pad keys at all is unchecked | M9, M10 |
| `app/src/ui.rs`, `app/ui/` | present | View state to Slint; `main.slint` (also Settings), Continue, About, Fleet, Saves, `first_run.slint` (also the save sync pages), `hints.slint` with the 20 glyph SVGs it names (the twelve `*-north`/`*-west` files were removed in PR #412). English only; fixed text sizes | M10 |
| `app/tests/`, `crates/cli/tests/`, `app/build.rs` | present | the faces' integration tests and the Slint build | M15 |
| `docs/design/continue-screen.md` | behind the code (#348) | the Continue screen brief, shared with totk-universal. Not built: Restore on Saves, a device profile and Add to Steam in Settings, "Pair a device" and "Share this build" on Fleet, the version on About, page switching with Prev/Next. Not in the brief: the cloud-first Welcome | M10 |

## Android: `android/`

The APK shell, no Gradle; Java in `java/io/github/acnhrecomp/` and `java/org/saverelay/`.

| File | Whose | Owns |
|---|---|---|
| `LauncherActivity.java` | ours (#79 / PR #304) | an empty `NativeActivity` subclass that loads `libacnh_app.so`; not exported, no launcher filter (#363); `tools/build_android.sh --launcher` builds and packs it; nothing starts it (#784) |
| `Home.java`, `Screen.java`, `Picker.java`, `TextInput.java` | upstream's, extended | the start screen and the icon's activity (#363; two device passes on the S12+, 2026-12-03 and 2026-12-05): folder picker, hub pull, Dropbox download, the save-sync step, start. An intent to `Home` while the game is on screen no longer freezes the picture (#758). Exported for the icon only, and takes no game folder from an intent extra (#364). `<files>/game/` and `<files>/root/` (#192) |
| `SignInReturn.java` | ours (#364) | the way back from the Dropbox sign-in page: holds the `acnhrecomp://signed-in` VIEW/BROWSABLE filter, is exported for that link only, and forwards just the Uri to `Home` |
| `HubPull.java` | ours (#80 / PR #296) | a paired hub pull into `<files>/game/` |
| `GameDownload.java`, `GameDownloadJob.java` | ours (#230 / PRs #233, #298) | the in-app download: a user-initiated `JobService` on API 34+ or a `dataSync` foreground service; its own manifest parse, HTTP Range resume, SHA-256 and move-in, no Rust; refuses a list with no build id or with another NX_GAME_ABI (`nativeGameAbi` in `platform_android_wrapper.cpp`) before fetching, removes the files the new list dropped, and a start while a stopped worker winds down starts a fresh one (#367) |
| `DriverFile.java` | ours | which imported GPU driver in `drivers/` the game loads (case rules of shared storage and the app's folder), tested on a PC by `tests/DriverFileTest.java` |
| `DropboxAuth.java` | ours | OAuth 2 with PKCE through save-relay's Dropbox app (#261, #262) |
| `Relay.java`, `org.saverelay.*`, `third_party/save-relay/save_relay_jni.c` | ours and save-relay's | save sync (#81 / PR #259) |
| `AndroidManifest.xml`, `res/` | | `allowBackup="false"`, Vulkan 1.1, the game's resizable `NativeActivity` (not exported), `LauncherActivity` (`exported="false"`, no launcher filter), `Home` `singleTask` (exported, with the MAIN/LAUNCHER filter and the `android.app.shortcuts` meta-data, so the icon opens `Home`; no sign-in filter), `SignInReturn` (exported, holds the sign-in filter), `RUN_USER_INITIATED_JOBS`, `MANAGE_EXTERNAL_STORAGE` (for the folder picker), `res/xml/shortcuts.xml` (the long-press "Change game folder" into `Home`), `res/xml/game_mode_config.xml` (Android Game Mode: performance and battery modes, no OS downscaling or frame-rate override, #681). Some start-screen and notification text still says "ACNH Recomp" (#785) |

## Upstream's Prepare in C++: `prepare/` (from the sync, #246)

Upstream's own preparation, ported from ACNHRecomp-Importer v1.0.7 (MIT). Our hubs prepare with `crates/core` and `crates/recomp`; this C++ preparation is built on desktop CI (`acnh_prepare`, for `prepare_e2e`), shipped nowhere, and no longer in the APK (#721).

| Path | Owns |
|---|---|
| `prepare/prepare.h`, `prepare.cpp`, `prepare.cmake` | `prep::start`, `status`, `cancel`: Check, ExeFS, Recompile, Shaders, Packs, Compile, Finish on a worker thread |
| `prepare/prepare_cli.cpp` | `acnh_prepare` (exit 0 ready, 1 a stage failed, 2 refused, 4 cancelled, 64 a wrong command line) |
| `prepare/io/` | the probe of the picks, the NSOs, `romfs.pak` and `spirv.pak` (`prepare_io_test`); included by every desktop configure |
| `prepare/gamelib/` | the game library from `gen/` with zig |
| `prepare/recomp/` | upstream's C++ recompiler (see the recompiler section); `acnh/speedfix-3.0.2.pchtxt` and `speedfix-3.0.3.pchtxt` are tmouh's SpeedFix (CC BY-NC 4.0, `acnh/SPEEDFIX.md`; #329), embedded only into `acnh_prepare`; our Prepare reads the owner's own `speedfix_main.pchtxt` instead (#780) |
| `prepare/prepare_e2e_test.cpp`, `fake_shader_tool.cpp` | end-to-end tests on synthetic input; CI runs `prepare_e2e` on Linux and Windows; only `prepare_e2e_zig` needs zig and stays out |

## Tools and scripts

| Path | State | What it is |
|---|---|---|
| `tools/build_ios.sh`, `tools/check_ios_compile.sh`, `ios/Info.plist.in` | live | the iOS build: the Rust static library, CMake, static SDL3 (3.4.18 here, 3.4.16 in Prepare) and MoltenVK, libvpx built when missing (stops without it), `UIFileSharingEnabled`; takes the generated-code and build folders as arguments. Picks the newest runtime header by modification time (`tools/build_common.sh`, #369 / PR #384) |
| `tools/package_ios.sh` | live (#362 / PR #377) | `<version> <build dir> --game <prepared>\|--no-game\|--small <prepared> --build-id <32 hex> [--abi <12 hex>] [--no-folder] <out folder> [--mods <dir>]`: the arm64 device bundle as `<out>/ACNH-Universal-<version>.ipa`, staged outside the out folder on the same volume (`tools/package_common.sh`; a leftover stage is cleared by the next run); refuses on any git error; under CI the out folder must be in `$RUNNER_TEMP` and game items empty |
| `tools/package_mac.sh` | live (#362) | `<version> <app> <game folder>\|--no-game <out folder> [--mods <folder>]`: `ACNH-Universal.app` with the game in `Contents/Resources/game/`, an ad-hoc signature, zipped without `.DS_Store`, staged outside the out folder as the iOS script does, and refuses on any git error. The app's Info.plist comes from `assets/mac/Info.plist.in`: `LSAppNapIsDisabled` (so the launcher, hidden behind the full-screen game, is not throttled and takes the exit push's result at once), `LSApplicationCategoryType` (simulation games, for Game Mode), `NSLocalNetworkUsageDescription`; `tests/package_mac_test.sh` asserts the App Nap key. Only Prepare's `mac` target runs it |
| `tools/package_common.sh` | live (#362) | Sourced by both packaging scripts: the git and CI refusals, the stage path (`$ACNH_STAGE_ROOT`, `$TMPDIR` or `~/Library/Caches`, same volume as the out folder) and its clean-up |
| `tools/remove_tree.sh` | live | removal that tries 5 times, 1 s apart, while Finder or Dropbox writes a `.DS_Store` (PR #318) |
| `tools/stage_dropbox_game.sh` | works | `--build-id <id> [--abi <abi>] <prepared> <game library> <dest>` (Android) or `... --os linux --install <install> <prepared> <dest>`: copies the game into `<dest>/acnh-universal-game/<os>/` through `.new`/`.old` and writes `manifest.json` last with `acnh-universal manifest` (`tools/write_manifest.sh`), which refuses an empty build id or ABI and checks sizes before the swap |
| `tools/build_android.sh`, `tools/build_version.sh` | live (#365, #366, #369, #516, #721) | the APK: `[--install] [--jobs N] [--no-game] [--launcher] [--gen DIR] [--build DIR] [--out DIR]` (`--no-phone-prepare` is accepted and ignored: the on-phone Prepare is gone, #721). Builds `libacnh_runtime.a`, `libacnh_app.so` (only with `--launcher`), CMake with the NDK, then javac, d8, aapt2, zipalign and apksigner with the one signing key outside the checkout (`ACNH_ANDROID_KEYSTORE`, else `~/.config/acnh-universal/android.keystore`; #366). The game code goes beside the APK as `libacnh_game.so`. A preflight checks the SDK, NDK, JDK and Rust target first; libvpx (`NX_VPX_DIR`) is built when missing. `build_version.sh` takes the base version from the workspace version in `Cargo.toml` (#324) |
| `tools/build_libvpx.sh`, `tools/build_libvpx_android.sh`, `tools/build_libvorbis.sh` | live (two libvpx scripts for Android: #777) | `android\|iphoneos\|iphonesimulator`: libvpx v1.16.0 as a static VP8/VP9 decoder into `private/third_party/libvpx-android/` or `libvpx-ios/<sdk>/`. `build_libvorbis.sh`: libogg and libvorbis static for a Linux player without them (#532) |
| `tools/build_turnip.sh`, `tools/patches/`, `tools/build_common.sh` | live (#369 / PR #384) | Mesa Turnip for Adreno with the NDK; a patch that neither applies nor is already applied stops the build, naming it. `build_common.sh` also holds the Android ninja lock, which records its owner and is reclaimed when the owner is gone |
| `tools/make_fake_gen.py`, `acnh-universal dev fetch-zig`, `acnh-universal dev shader-tool` | live | the stand-in `gen/` for `prepare_e2e_zig`, and the zig and the NativeAOT shader tool the desktop preparation carries (`crates/core/src/prepare/dev.rs`) |
| `tools/maxwell/` | live, on every hub | `spirv_harness` (.NET 10, with `extract/*.cs` and `translator/*.patch`); the shaders stage itself runs the Rust modules in `crates/core/src/maxwell/` |
| `tools/bundle_mods.sh`, `tools/check_bundled_mods.sh` | live | the fan mods a package carries, and the check the package scripts run |
| `tools/check_no_game_data.sh`, `tools/check_release_files.sh`, `tools/game_data_rules.sh`, `tools/check_release_tag.sh` | live (#326 / PR #404) | the commit and CI game-data check, the release file-list check, the one list of game file types and folders both source, and the release tag against the workspace version (#458) |
| `tools/package_source.sh`, `tools/release_licences.sh`, `tools/copy_notice.sh`, `tools/licence-templates/` | live (#323 / PR #414, #329 / PR #416) | the source package every release job builds, and the licence and notice texts each desktop release carries |
| `tools/versions.env`, `tools/downloads.sha256`, `tools/fetch_pinned.sh`, `tools/check_pins.sh` | live (#328 / PR #413) | the one file of tool versions, a SHA-256 per download, a checked fetch, and the CI check that the pins agree |
| `tools/boot_smoke.sh` | live | the fake-game boot and frame gate (4.01), Linux CI |
| `tools/upstream_behind.sh` | live (#440) | how far `main` is behind upstream's `main` (M8; `docs/upstream-sync.md` is the log) |
| `tools/boot_gate.sh` | live | the local boot gate (#536): a prepared game must reach `nnMain` and present frames, on a machine that holds the game; never touches saves |
| `tools/gen_shaders.py`, `tools/gen_spirv_inc.py`, `tools/gen_vk.py`, `tools/shaders/`, `tools/fonts/make_ui_cjk_font.py`, `tools/make_emblem.py` | live, by hand | upstream's generators of committed sources and assets, and the app icon's drawing |
| `tools/translate_shader_misses.sh`, `tools/bc/`, `tools/play/`, `tools/cpu_profile.py`, `tools/symbolize.py`, `tools/find_*.py`, `tools/frames.py`, `tools/burst_anomalies.py`, `tools/detect_explode.py`, `tools/capture.ps1`, `tools/record_run.ps1` | developer only | upstream's analysis and play-test tools (M13 lets them stay) |
| `tools/push_android.sh`, `tools/android_install.sh`, `tools/setup_60fps.sh`, `tools/probe.py`, `tools/gen_mods.py`, `tools/intel/`, `tools/regress.ps1`, `tools/capture_burst.ps1`, `.github/workflows/discord-guard.yml`, `tools/discord_guard.py`, `.github/FUNDING.yml` | removed (#327) | broken or dead: they called the deleted `tools/pack_romfs.py`, `tools/pack_spirv.py`, `tools/setup_acnh.py` or `python -m recomp`, or were referenced by nothing. `docs/ANDROID.md`, `docs/NATIVE60.md`, `docs/ACNH.md` and `README.md` (upstream's) still describe some of them: left for upstream, not edited for pipeline reasons |
| `tools/acnh_mac.sh`, `tools/acnh_linux.sh`, `Jogar ACNH.command`, `tools/install_mac_shortcut.sh` | upstream's | run presets that assume `private/acnh/build`; `Jogar ACNH.command` now runs the player from `private/acnh/build` (#660) |

## Tests

| Path | Runs in CI? |
|---|---|
| `crates/*/tests/`, `app/tests/` | yes: Linux and Windows (`rust`), macOS (`rust-macos`, all features); clippy also on Linux arm64 |
| `tests/recomp_emit.py` (runs `tests/difftest.py`, Unicorn) | Linux |
| every `tests/*_test.cpp` CMake builds with `-DNX_TESTS=ON` (aspect, astc, amiibo import, android audio, budget, controller kind, device class, driver trial, exception unwinding, finger queue, frame-rate policy, game root, glyph layout, GPU pick, guest path, host guard, JPEG size, LDN net, pacing, pad keys, pipeline cache blob, polygon offset, save profiles, soft FMA, test virtual pad, tiling, touch safe), `prepare_io_test`, `recomp_test`, `prepare_e2e` | Linux (`cpp`: every `*_test` target but `shader_cache_test`); Windows (`cpp-windows`: every `*_test` target it configures but `shader_cache_test`, with `memguard_test`) |
| `tests/layout_test.cpp`, `desktop_layout_test.cpp`, `touch_input_test.cpp` | macOS (with the runtime archive) |
| `tests/loader_unwind_test.cpp`, `touch_layout_test.cpp` | **no**: defined in `CMakeLists.txt` but never built or run (#770) |
| `tests/shader_cache_test.cpp` (needs another game's folder), `prepare_e2e_zig` (needs zig), upstream's `nookkit_test` (needs the game's RomFS; not built) | **no** (a synthetic NookKit test is #772) |
| `tests/no_game_data_test.sh`, `check_pins_test.sh`, `adrenotools_patches_test.sh`, `user_facing_name_test.sh`, `boot_gate_test.sh`, `game_root_check.sh`, `package_source_test.sh`, `build_version_test.sh`, `release_tag_test.sh`, `release_tag_probe_test.sh`, `upstream_behind_test.sh`, `no_retired_python_refs.sh`, `android_app_check.sh`, `tests/data/pad_kinds.tsv` (read by the launcher, runtime and C++ pad tests) | Linux |
| `tests/package_mac_test.sh`, `package_ios_test.sh`, `build_common_test.sh`, `tests/ios_stub_gen/`; `stage_dropbox_game_test.sh` (with `race_rm.sh`) | macOS; the staging test also on Linux |
| `tests/metal_shader_check.mm`, `tests/recomplauncher_test.py`, `tests/DriverFileTest.java` | no, by hand |
| `tests/jump_tables.py`, `tests/switch_fuzz.py` | no: they import the deleted Python recompiler (#781) |

## Build and test

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --workspace --all-features    # with the hub and the cloud stream
cmake -B build -G Ninja -DNX_TESTS=ON -DNX_GAME=acnh && ninja -C build && ctest --test-dir build   # NX_GAME defaults to a game that is not here
```

CI (M15), `.github/workflows/check.yml`, on every push and pull request:

| Job | Runner | Runs |
|---|---|---|
| `no-game-data` | ubuntu-24.04 | `tools/check_no_game_data.sh` over every tracked file, and `tests/no_game_data_test.sh` |
| `pins` | ubuntu-24.04 | `tools/check_pins.sh` (toolchain, save-relay `rev`, Action SHAs, `--locked`, the checksum table) and its test, the libadrenotools patch test, `tests/user_facing_name_test.sh`, `tests/boot_gate_test.sh` |
| `deny` | ubuntu-24.04 | cargo-deny with `deny.toml`: advisories, licences, sources; six advisories are ignored with reasons, two by owner ruling (#782 for the rest) |
| `rust-arm64-clippy` | ubuntu-24.04-arm | clippy for `aarch64-unknown-linux-gnu`, default and all features (#684) |
| `rust` (Linux, Windows) | ubuntu-24.04, windows-2025 | fmt, clippy and tests (default and all features), the save-relay link check, the Dropbox staging test; on Linux the emitter smoke test and Unicorn oracle |
| `cpp` | ubuntu-24.04 | CMake with `NX_TESTS`, every `*_test` but `shader_cache_test`, ctest but `prepare_e2e_zig`, `tests/game_root_check.sh`, the source package, build-version, release-tag and upstream-behind tests |
| `boot-smoke` | ubuntu-24.04 | SDL3 and Vulkan-Headers from `tools/versions.env`, `tools/boot_smoke.sh`, then `tests/boot_gate_test.sh --e2e-only` |
| `cpp-windows` | windows-2025 | clang-cl (LLVM 23.1.3, unpacked with `zstd --long=31`), the runtime archive, the C++ parts and tests (with `memguard_test`), ctest, the player (linked with `lld-link`) |
| `android` | ubuntu-24.04 | NDK 28.2.13676358, `cargo build --workspace --target aarch64-linux-android`, the Slint launcher's cdylib, `tests/android_app_check.sh`; no Android C++ and no APK (#783) |
| `rust-macos` | macos-15 | clippy and tests with all features, the iOS check and runtime library, the layout tests and `touch_input_test`, the Mac player (release, arm64), `check_ios_compile.sh`, `build_ios.sh` for both SDKs, the bundle checks, Prepare's `.ipa` with stub stages, the Mac, staging, `build_common` and iOS package tests |

`release.yml` (a `v*` tag, or by hand) builds `acnh-app` and `acnh-cli` for Linux (AppImage), Windows (zip) and the Mac (zipped app), packages the source an installed launcher prepares from with `tools/package_source.sh`, adds `LICENSE.txt`, `NOTICE.txt` and `licences/` with `tools/release_licences.sh`, checks each file list and publishes a draft release; only the publish job has `contents: write`, and it refuses a tag that is not `v<workspace version>` (#458). It has never run: origin has no tags and no release yet; the first is the 1.0 cut (#439). No workflow builds the APK, Android's libvpx or any Android C++, or signs or notarises anything. The Rust toolchain is pinned (`rust-toolchain.toml`, 1.100.0), actions by commit SHA, `save-relay` by `rev = 1bb84b8` (#328, #466). The workspace version is `0.12.0` (#324); PR #716 sets `1.0.0` at the cut.

## Build hubs (ADR 0004)

| Hub | Builds for | Clients |
|---|---|---|
| the Strix Halo tablet | linux, android | itself; the AMD handheld (by pull over the home network or the tailnet: the player and the prepared game, #357, #358); the Android devices (the game library and `acnh.apk` staged into my Dropbox for the in-app download, or pulled from the hub by `HubPull.java`) |
| the RTX 3090 Ti desktop | windows | itself |
| the Mac | mac (ios after 1.0) | itself, as `ACNH-Universal.app` zipped into `Dropbox/_transfers/ACNH-Universal/mac/`; after 1.0 the iPhone or iPad as `ACNH-Universal-<version>.ipa` in `ios/`, with the small `.ipa` and its game folder in `ios/small/`, installed with SideStore |

A hub runs its launcher from a checkout until the first release (#439). Under M18 the Linux and Windows folders are built on each device or pulled from a hub, Android keeps its game in private storage, and the Mac app goes to my own Dropbox. A Linux PC may also download its prepared game from my own private Dropbox, Google Drive or Nextcloud folder (`cloud-upload --os linux`; owner rulings on #321). Game data stays out of Git, CI, releases and logs (M14).

## Not verified yet

What needs a device is the owner's beta (`owner-beta`: #67, #68, #69, #71, #82, #83, #347, #483; the Apple runs #74, #76, #78 are after 1.0 too); agents do not claim device results they did not see.

- The four build ids are upstream's (`games/acnh/versions.txt`); only 3.0.3 has been built for real.
- A release: `release.yml` has never run, so an installed launcher preparing from a packaged source and the file-list check on real artefacts are untested.
- The APK and Android's C++ are not built in CI (#783); the Android builds are made on the hubs.
- A Linux or Windows hub pull between two real machines over the tailnet; mDNS from Game Mode; macOS's Local Network prompt and Windows Firewall for a hub.
- The round trip of one island across all 1.0 devices (#83).
- The Galaxy Tab S12 at 60 FPS is after 1.0 (#674); the Pixel Fold's two screens were checked on an emulator.
- The Slint launcher on Android: built in CI, packed only with `--launcher`, reached by nothing (#784).
- Whether the game uses the NEON forms #349 listed.
- The play time on the save card: written by the launcher to `launcher-card.txt` after each session, since the game's own count needs a save reader (after 1.0).

## Docs

| Path | What it is |
|---|---|
| `SPEC.md`, `ROADMAP.md`, `GLOSSARY.md`, `PIPELINE.md`, `AGENTS.fork.md`, `CLAUDE.md`, `PEERS.md`, `CHANGELOG.fork.md`, `NOTICE`, `LICENSE` | ours: the spec, the plan, the words, the stage, the agent rules, peers, our changelog, credits. `NOTICE` and `PEERS.md` lag the imported code (#776); the 1.0 changelog entry is drafted in PR #649 |
| `docs/adr/` (0001–0007, `README.md`) | decisions; 0007 names the two recompilers and settles Capstone (#389) |
| `docs/design/continue-screen.md` | the launcher brief (#348) |
| `docs/MAC.md` | ours: the Mac app's delivery note: how to open an ad-hoc-signed app on macOS 15 |
| `docs/PLAYLOG.md`, `docs/playlog.template.jsonl` | ours: the M12 play log and the JKSV import (#441) |
| `docs/upstream-sync.md` | ours: the upstream sync log (M8, #440); the 2026-12-02 sync is not logged yet (#787) |
| `docs/apple-ios.md`, `docs/IOS.md`, `docs/peers.md` | ours: the address-space finding (#72), the iOS build notes, the peer scan of 2026-11-17 |
| `README.md`, `docs/ANDROID.md`, `docs/STATUS.md`, `docs/ACNH.md`, `docs/NATIVE60.md`, `docs/NATIVE_METAL.md`, `docs/PARALLEL_REPLAY.md`, `docs/LOCAL_PLAY.md`, `docs/VERSIONS.md`, `docs/REFERENCES.md`, `docs/UI_DESIGN.md` | upstream's. `README.md` and `docs/ANDROID.md` still point at upstream's removed tools and releases, and there is no install guide of ours (#789); the SpeedFix docs name the deleted `tools/setup_60fps.sh` (#780). `docs/ANDROID.md` also has our additions (the Dropbox download). We do not edit upstream's text for pipeline reasons |
