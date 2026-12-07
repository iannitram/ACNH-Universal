# 0004: Three home build hubs

**Decided:** 2026-11-02 (`SPEC.md`, M1, M11).

## Decision

The game folder lives on three hubs only:

| Hub | Builds for |
|---|---|
| the Strix Halo tablet | both SteamOS handhelds (Linux x86-64), Android (the NDK build runs on Linux) |
| the RTX 3090 Ti desktop | Windows |
| the Mac | Mac, iPhone, iPad |

A hub runs the prepare stages (`recipe::Stage`: tools, game, version, recompile, shaders, fonts, build) and serves the result. A device without the game folder finds a hub by mDNS, pairs once with a code shown on both screens (numeric comparison over X25519 with the hub's commitment first, #822; SPAKE2 before), and pulls over a sealed stream (ChaCha20-Poly1305), on the home network or the owner's tailnet only, to paired devices (`hub::is_home_network` checks every address: private ranges, link-local, and the tailnet range 100.64.0.0/10). A hub listens on its home-network address and, when it has one, its tailnet address at the same port, so a paired device can pull either way; mDNS stays on the LAN and the tailnet address is also in the TXT record.

Status 2026-11-26: the three hubs and the home-network rule stand. The one exception is my own Dropbox: the final builds go to `Dropbox/_transfers/ACNH-Universal/`, and the Android and Apple apps download the game from it at first start (`SPEC.md`, M18 and the Dropbox exception, approved 2026-11-18 and 2026-11-23).

Status 2026-12-02 (`SPEC.md`, M1, M11, M18, the Dropbox exception; issue #321): a second exception, for desktop PCs. A Linux or Windows PC may download its prepared game from a private folder in my own cloud account: Dropbox, Google Drive or Nextcloud, never a shared or public link. My rulings, both in the question tool:

- 2026-12-01 (Harmon session): "Keep it, in save-relay (Recommended)". The desktop cloud game download stays. The ranged read (`get_range` for Drive and WebDAV) lives in save-relay, not in ACNH core.
- 2026-12-02 (Project Manager session): "Unencrypted OK, private (Recommended)". The prepared game sits in my own private account unencrypted for 1.0. This supersedes "encrypted; keys stay on the device" of my comment on #68 (2026-11-18) for 1.0. Encryption of the cloud game folder with device-held keys is an after-1.0 issue: #485.

`cloud-upload` supports `--os linux` today; Windows follows under the same rule. The apps for Android and Apple keep their own Dropbox download (M18). Game data still never goes into this repo, a release, CI or a log (M14).

Two kinds of transfer, kept apart:

- **The bundle** (`bundle`): the player we built, listed with sizes and SHA-256. It never holds game data: `bundle::is_forbidden` refuses the game folder, the game library, `romfs.pak`, `spirv.pak`, `gen/` and saves.
- **The game data a prepare made** (the game library, `romfs.pak`, `spirv.pak`, fonts): sent only to my own paired devices, never stored anywhere else, never logged.

The fleet view (`fleet`) keeps what each paired device last reported and warns before play on a version or build drift.

## Why

A lost handheld or phone then holds a build, never the game folder (user story 5). Each hub builds what its own toolchain builds best.

## Cost

A device away from home cannot pull a new build until it is home again; it keeps playing the one it has.
