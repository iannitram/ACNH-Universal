//! `acnh-core`: the pure-Rust engine powering ACNH Universal across desktop and mobile (`docs/code-map.md`).
//!
//! Both desktop faces — the Slint GUI launcher (`app/`) and the `acnh-universal` command-line tool
//! (`crates/cli`) — delegate all domain logic to this crate. On iOS and Android, `crates/runtime`
//! also links `acnh-core` (with `default-features = false` to exclude Capstone C code) for in-app
//! prepared-game downloads ([`appgame`]), LAN/Tailscale hub pulls ([`hub`]), and cloud save sync
//! ([`relay`]).
//!
//! # Architecture & Subsystem Map
//!
//! 1. **Switch Dump Verification & Nintendo Binary Formats**:
//!    - [`gamefolder`] & [`version`]: Validates decrypted ExeFS + RomFS game dumps (`01006F8002326000`)
//!      and identifies update versions via NSO0 build IDs.
//!    - [`nso`] & [`nso2bin`]: Parses Horizon `NSO0` headers (32-byte build IDs) and LZ4-decompresses
//!      `.text`/`.rodata`/`.data` segments into flat images for static recompilation.
//!    - [`sarc`] & [`msg`]: Reads and rebuilds Zstandard-compressed `SARC` (`SFAT`/`SFNT`) archives
//!      and `MSBT` message bundles (including fan localization word-wrap layout).
//!    - [`maxwell`] & [`shaders`]: Extracts NVN / Tegra X1 Maxwell shader banks (`BNSH`,
//!      `ResShaderArchive`) from RomFS and orchestrates offline Maxwell-to-SPIR-V translation.
//!    - [`glyphs`]: Decodes XOR-obfuscated `BFTTF` font containers, edits raw TrueType (`glyf`,
//!      `loca`, `hmtx`, `cmap`) tables in pure Rust, and synthesizes Xbox, PlayStation, and Switch
//!      controller button glyph variants.
//!
//! 2. **Staged `Prepare` Pipeline & `.pak` Packaging**:
//!    - [`prepare`] & [`recipe`]: Idempotent multi-stage pipeline (extract -> analyze/recompile ->
//!      shaders -> fonts -> mods -> native player build -> delivery) with content-addressed stamps.
//!    - [`pack`], [`pack_folder`], [`assemble`], [`archive`], & [`bundle`]: Packs hundreds of
//!      thousands of RomFS and SPIR-V files into single-file `.pak` archives, verifies SHA-256
//!      install bundles, and swaps active installations atomically.
//!
//! 3. **Device Fleet, LAN/Tailscale Build Hubs & Cloud Streaming**:
//!    - [`hub`]: mDNS discovery, X25519 + HKDF-SHA256 6-digit numeric-comparison pairing, and
//!      ChaCha20-Poly1305 authenticated chunked transfers between trusted personal devices.
//!    - [`appgame`]: Resumable range-based manifest + file downloader for iOS and Android players.
//!    - [`fleet`], [`machine`], & [`profile`]: Device identity, hardware profile auto-detection
//!      (Steam Deck, AMD handhelds, Strix Halo tablets, desktops), and cross-device version guards.
//!
//! 4. **Island Saves, Backups, Cloud Sync & Desktop Launch**:
//!    - [`saves`], [`savecard`], & [`backup`]: Save-file manifest definitions, UTF-16LE island/player
//!      conflict card parsing (`landname.dat`, `personal.dat`), and rotating timestamped backups.
//!    - [`relay`]: Canonical `save-relay` adapter for Nextcloud WebDAV, Google Drive, and Dropbox
//!      island sync, credential stores (`FileStore` / OS keyring), and OAuth loopback sign-in.
//!    - [`launch`], [`player_env`], [`config`], [`platform`], [`update`], [`vdf`], [`steam`], &
//!      [`artwork`]: Pre-launch sync/backup orchestration, OS directory rules, binary Valve `VDF`
//!      `shortcuts.vdf` editing, and Steam grid artwork installation.
//!
//! # Safety & Clean-Room Policy
//!
//! - `#![forbid(unsafe_code)]`: Every parser, archive builder, and cryptographic protocol in
//!   `acnh-core` is 100% safe Rust.
//! - **Zero Proprietary Data**: Never embed game assets, keys, firmware, or telemetry that copies,
//!   uploads, or logs personal game files beyond the user's own paired devices (`SPEC.md` M1, M14).
//! - Generic launcher infrastructure (`platform`, `vdf`, `steam`, `artwork`, `backup`, `bundle`,
//!   `fleet`, `launch`, `update`, `hub`) follows `iannitram/totk-universal` (MIT) with attribution.

#![forbid(unsafe_code)]

pub mod appgame;
pub mod archive;
pub mod artwork;
pub mod assemble;
pub mod backup;
pub mod bundle;
pub mod config;
pub mod error;
pub mod fleet;
pub mod fsutil;
pub mod gamefolder;
pub mod glyphs;
#[cfg(feature = "hub")]
pub mod hub;
pub mod launch;
pub mod machine;
pub mod maxwell;
pub mod msg;
pub mod nso;
pub mod nso2bin;
pub mod pack;
pub mod pack_folder;
pub mod platform;
pub mod player_env;
pub mod prepare;
pub mod profile;
pub mod recipe;
#[cfg(feature = "relay")]
pub mod relay;
pub mod sarc;
pub mod savecard;
pub mod saves;
pub mod shaders;
pub mod steam;
pub mod update;
pub mod vdf;
pub mod version;

pub use error::{Error, Result};
