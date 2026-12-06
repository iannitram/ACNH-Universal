# Roadmap

Updated: 2026-12-06

features:
- housekeeping: Build verification, release hygiene and upstream sync
- engine-core: Game preparation, launch, backups and save-relay adapters
- faces: Command line and controller-first Slint launcher
- recompiler: Rust AArch64 loader, analysis, C++ emitter and driver
- runtime: Rust host runtime behind the game ABI
- hubs: Discovery, paired transfer and fleet records on the home network
- steamos: Contained local builds and Game Mode on Linux and SteamOS
- windows: Contained local builds and controller play on Windows
- apple: The contained Mac app, controllers and saves (iPhone and iPad after 1.0)
- android: Galaxy Tab S12 and Pixel Fold at 30 FPS, Home as the start screen, private game storage, controller and save support
- one-island: The same island across every 1.0 device
- design-pass: Final launcher and Game Mode design review
- resolution: Responsive rendering, HUD and safe areas across displays

From `SPEC.md` (approved 2026-11-02; changed and approved again several times since, last on 2026-12-06 on #788: "Yes approve") to 1.0: *Animal Crossing: New Horizons* 3.0.2, 3.0.3, 2.0.7 or 1.0.0, built from my own game folder, on the AMD handheld, the Strix Halo tablet, the RTX 3090 Ti desktop, a Mac, and the Galaxy Tab S12 and the Pixel Fold (both at 30 FPS; 60 on the S12 is after 1.0, #674); a week of island life on the AMD handheld (M12); the same island on each through save-relay; and our code in Rust, with the C++ the owner kept for 1.0 (M13, #352). The iPhone and iPad are after 1.0. The code map is `docs/code-map.md`, the words are `GLOSSARY.md`, the decisions are `docs/adr/` (0001 workspace, 0002 prep tools then recompiler then runtime to Rust, 0003 Slint launcher, 0004 build hubs, 0005 Android keeps upstream's route, 0006 Apple builds the same recompiled code, 0007 the recompilers' names and Capstone), the upstream and peers are in `PEERS.md`. Every piece is an issue titled `<id>: ...` or named in its body; `Blocked by` in each issue sets the order.

## 1.0 = owner beta

Owner ruling of 2026-12-06 on #439: 1.0 is the point where the only thing left is my own beta testing. If a bug is still open, or a test an agent could run (a Haiku play tester included) is still undone, it isn't 1.0 yet. So the cut (#439) waits on the agent work below, not on my device sessions.

**Agent work left** (open issues without `after-1.0` or `owner-beta`, live from `gh issue list`, 2026-12-06, after `main` reached `5a714873`; #347 now carries `owner-beta`):

| Area | Issues |
|---|---|
| Docs | #788 and #775 (this roadmap's PR) |
| CI and housekeeping | #781 (Python tests importing the deleted recompiler; PR #807) |
| Engine core and launcher | #708 (lock the save-sync login file; its title says after 1.0 but it has no label: the PM labels it) |
| Android | #354 (the final push and sound; its device check is beta), #784 (the unreachable Slint launcher; PR #806) |
| Mac | #477 (sleep and wake: PR #757 merged, the issue stays open for its device check), #683 (a 60 FPS dip; PR #817) |
| Launcher design | #84 (the design pass, a review agents can do), #348 (launcher and CLI cleanup; part 5, Restore on the Saves page, merged) |
| Device evidence | #264 (60 FPS SpeedFix on the Pixel Fold; its iPad half is after 1.0) |
| The cut | #439 (bump to 1.0.0, PR #716; the changelog, PR #649; the tag and the first release run), #459 (the group run's tracker) |

**Owner beta** (`owner-beta`, mine, after the cut): #67 (the Strix Halo tablet as the Linux hub, an hour from Game Mode), #68 (the AMD handheld pulls its build), #69 (a week on the island, M12), #71 (an hour on the RTX 3090 Ti desktop), #82 (a session on the Android devices; its title still says Adreno), #83 (one island on every device), #347 (prompts on a real pad), #483 (the Happy Home Paradise finale). The Apple runs #74, #76 and #78 carry `owner-beta` too but are after 1.0.

## Where things stand

Audited against `main` at `e0658889` (2026-12-05) on 2026-12-06 by reading the code and the issues; nothing was built or run for this audit. Brought up to `main` at `5a714873` the same day: the 27 pull requests merged meanwhile closed #124, #666, #668, #672, #706, #749, #750, #752, #755, #765, #766, #770–#774, #776–#780, #782, #783, #785–#787, #789 and #790, and added Restore to the Saves page (#348, part 5). 183 issues closed since 2026-11-26 and 179 pull requests merged since 2026-11-27 (the [Merged pieces](#merged-pieces) list them by stage). What is true now:

- **Built and merged:** the engine and Prepare in Rust with no Python left in the build (#335, #456, #498); the launcher and the command line; the Rust recompiler; the runtime's eleven groups and the Rust hosts for Linux, macOS, the iPad and Windows (4.17b, #517–#522); hubs that serve the prepared game to paired PCs over the home network or the tailnet (#358, #457); the contained app on every platform; the Android in-app download and `Home` as Android's start screen (#363); save sync on every platform; the desktop cloud download for Linux (#321); per-device frame rates and resolutions (#669, #670, #693); the upstream sync of 2026-12-02 (#461) and its ports (#496, #500–#507).
- **M13** is settled by the owner's ruling of 2026-12-04 on #352: the C++ left in `runtime/src` stays for 1.0 by category, listed in `docs/code-map.md`; online play and `mod_manager` were deleted (#719, #720) and the on-phone Prepare left the APK (#721). The port after 1.0 is #795, saves first.
- **Android:** the Galaxy Tab S12 runs at 30 FPS for 1.0 (`runtime/src/device_class.h`, `android/res/xml/game_mode_config.xml`); 60 is #674, after 1.0. `Home` is the icon's activity, checked twice on the S12+ (2026-12-03 and 2026-12-05). The Slint launcher's Android build is reached by nothing (#784; PR #806 removes it). CI builds the Rust, the Android C++ and the APK (`android-apk`, #783).
- **Mac:** the device runs #73, #77 and #121 were closed on 2026-12-04 (owner ruling "Yes, close them (Recommended)"); the controller mapping (#124) is closed (PR #799); sleep and wake (#477; PR #757 merged, its device check open) and a 60 FPS dip (#683; PR #817) are open.
- **iPhone and iPad:** after 1.0 (owner ruling 2026-12-06 on #439): #74, #75, #76, #78, #231, #557, and the iPad half of #264. CI keeps building the iOS app.
- **Release:** the workspace version is `0.12.0` (#324); `release.yml` refuses a tag that is not `v<workspace version>` (#458) and has never run; origin has no tags. PR #716 sets `1.0.0` for the cut.
- **SPEC:** approved again on 2026-12-06 (#788): the S12 at 30 FPS for 1.0, `Home` as the Android start screen, the iPhone and iPad after 1.0, and M13 carrying the #352 ruling (#775).

### Open pull requests (2026-12-06)

`gh pr list` is the live list. Open against `main` at `5a714873`: #817 (#683), #807 (#781), #806 (#784), #793 (this docs PR), #716 (1.0.0, merged only at the cut, #439), #649 (the 1.0 changelog, #439).

## Decisions I owe

None blocks agent work today. The SPEC changes of #788 and #775 are approved (2026-12-06, "Yes approve"; 2026-12-04 on #352). Two notes for the Project Manager: #708's title says after 1.0 but it carries no `after-1.0` label, and #82's title still names an Adreno device.

## Features, by Must

"Built" is code merged in `main`. "Open" is what stands between that and the SPEC's evidence; the device evidence is the owner beta.

| Must | Built | Open |
|---|---|---|
| M1 build from my game folder, four versions only | Prepare in Rust on every hub, the version gate, one local build path (`prepare::local`, #348), the CPU level (#503), Windows Prepare fixes (#541, #551, #598), a prepared folder in a git work tree refused on every OS (#774) | a real build of the other three versions (only 3.0.3 so far); the hub runs #67 (beta) |
| M2 Steam with artwork, the handheld profile | the shortcut and artwork, Add to Steam fixed (#341), the artwork on a pulled install (#668) | #67, #68 (beta) |
| M3 the Windows desktop | the contained folder, the Rust Windows host (#656, #657), movie and pacing fixes (#726–#733, #754 closed) | #71 (beta) |
| M4 the Mac app (the `.ipa` after 1.0) | the contained Mac app, the save-sync login file (#431), the keyboard fixes (#432), sleep and wake in code (PR #757); #73 closed | #477 (its device check), #683 |
| M5 a controller on the Mac (iPhone and iPad after 1.0) | GameController input, glyphs, the shared pad rule (#347 code), late pads get the right icons (#734), the SDL3 driver audit and hot-plug logs (#124) | #347 (beta) |
| M6 save-relay before and after every game, on every 1.0 device | the relay on every platform, Dropbox on every 1.0 device, Play anyway on a device with no island (#429), a failed player start releases the playing mark (#773), empty files hashed right (#755) | #354; #83 (beta) |
| M7 updates back the island up | staged, checked backups (#465), one layout rule (#337) | none beyond the owner beta |
| M8 daily upstream sync, fixes offered upstream | the sync log and `tools/upstream_behind.sh` (#440); the 2026-12-02 sync (#461), logged (#787) | none beyond the daily sync |
| M9 Android on the S12 and the Pixel Fold, 30 FPS each, `Home` as the start screen | `Home` (#363), the download and its fixes (#367, #671, #673), device classes (#670), Game Mode config (#681), Mali fixes (#467, #662, #663, #676, #739, #740, #751, #758), one libvpx script (#777), "ACNH Universal" in the app's text (#785), the APK built in CI (#783), #672 closed | #784, #354; #82 (beta) |
| M10 Continue screen | the launcher, local time on cards (#433), the split view models (#608), Restore on the Saves page (#348, part 5), Change account (#706, #790) | #348 (the rest); #84 |
| M11 pull from a hub, fleet | hubs serve the prepared game to paired PCs, home network or tailnet (#358, #457), logs (#539), resumable reuse (#685), executable pulls (#542), prepared sets with `aoc` links (#666), `mods/` in a published build (#668), tighter prepared serving (#786) | #68 (beta) |
| M12 a week on the island | the play log and its template, `acnh-universal playlog` (#441) | #69 (beta) |
| M13 our code in Rust | the prep tools, the recompiler, the launcher, the runtime groups and the Rust hosts; no Python in the build (#335, #456, #498); the #352 ruling and its deletions (#719–#721), the recompiler off in the phone runtimes (#778), unused headers deleted (#771) | the C++ that stays is after 1.0 (#795) |
| M14 no game files | the game-data check in CI, the release file-list check, a synthetic jump-table test module (#765), `--out` in a git work tree refused (#774) | none beyond the owner beta |
| M15 every build verified | CI on Linux (x86-64 and arm64 clippy), Windows (Rust, C++ and the player), macOS (with the Mac player and the iOS builds), the Android Rust cross-build and the APK (#783), the two C++ tests on macOS (#770), a NookKit test (#772) | #781 |
| M16 fan mods off by default, a switch each | the switches; computers default to the SpeedFix at 60 FPS (#669, #710), its patch in each game folder by hand (ruling on #669), its docs (#780) | none beyond the owner beta |
| M17 every aspect, wide or tall | `nvn_aspect` (#91), the Pixel Fold's screens (on an emulator) | captures on devices (beta) |
| M18 one app with the game inside | every 1.0 platform's contained app; the desktop cloud download for Linux (#321, #339) | the iPhone/iPad download (#231) is after 1.0 |

## Decisions

- owner ruling 2026-11-17: "Fold the save relay into the Mac app via a step in the roadmap. Should be a 1.0 that exists in every universal app with and ios and Mac component. Revise all roadmaps if you need to." Here: 8.08, save-relay in the released Mac app, in stage 8 (1.0).
- owner ruling 2026-11-17: "The save relay Mac and iOS functions need to be brought into 1.0" and "Revise the roadmap" (confirmed: "Yes, all into 1.0 (Recommended)"). This replaces the earlier "Ships with iOS app" placement. Here nothing moves: the Mac app (2.09, 8.02), the iPhone/iPad app (8.03), save-relay in the iOS app (8.05) and in the released Mac app (8.08), and the round trip (10.01) were already 1.0.
- owner ruling 2026-11-17: "The ipad os and mac versions are obviously going to need to support an external controller. Make sure that's in the road map" (confirmed: "Yes, 1.0, Mac and iPad (Recommended)"). Here: 8.04 (iPhone and iPad) and 8.09 (the Mac), both 1.0, and the round trip (10.01) waits on both; M5 in `SPEC.md` now covers the Mac and a controller connected or disconnected mid-game, so the spec needed my approval again: approved 2026-11-17 ("Everything is approved").
- owner rulings 2026-11-18, in the Mac satellite session: "Let's build the whole launcher with the relay into it now. That is all 1.0"; "Minimum launcher 1.0 steps being detected button overlays, full controller support, and save relay built and incorporated should be the same for every platform of every universal app"; "Controller support and the save relay are in the build? Also detectable onscreen button prompts for any controller". Here: the launcher's save-relay, controller and button-prompt pieces are all 1.0, on every platform. The relay: 1.26a, 1.26b, 2.04a, 2.05a, 2.06a, and 8.05a on the iPad. Controllers and prompts for the pad in hand (any pad, a generic set for one the launcher cannot name): 2.02a, 2.04b, 1.30a (the game's own icons), 9.01a on Android, 8.05a on the iPad. What a hub needs to build and serve from the installed launcher: 1.22a, 1.22b, 1.29a, 2.04c, 2.04d, 2.09a.
- owner ruling 2026-11-18: "Also, can the final build be one contained app?" (yes: one app per Apple platform). Here: on the Mac, `ACNH-Universal.app` holds the launcher and the player (1.22b, 8.02a); on the iPad, the `.ipa` is the one app (8.03e, 8.05a). Every platform (Linux, Windows, Mac, Android, iOS) gets the game inside one contained app (owner ruling 2026-11-18); Android is one APK (9.01).
- owner rulings 2026-11-18, in the question tool: asked whether my prepared game folder should sit beside the app or inside it, "Game inside the app"; then, typed: "The game isn't going in the repo. Just the app the repo app creates". Here: each final Apple build holds the game prepared from my own game folder, read-only inside the app (8.02b reads it there; 8.02a and 8.05a put it there). The launcher's Prepare builds it on my Mac from my own game folder and puts it only in my own Dropbox. The game never goes into this repo, a release, a PR, CI, a log, a public place or a server of ours. `SPEC.md` (Won'ts) changes in PR #144, so the spec waits for my approval again.
- owner ruling 2026-11-18, in the question tool, asked about the Mac's data root and the packaged Mac app's folder: "Yes, those two (Recommended)". Here: on the Mac, saves, settings and logs live in `~/Library/Application Support/ACNH-Universal`, and the app goes to `Dropbox/_transfers/ACNH-Universal/mac/` (8.02a), beside the `.ipa`'s `ios/`. On the iPad, the app's Documents folder is the data root (8.03a).
- owner ruling 2026-11-18, in the question tool, asked how the save relay should be built into the iPad app: "Rust API (Recommended)". Here: 8.05 goes through save-relay's Rust API in the player (`acnh_core::relay`, as on the Mac and PC), with no C interface and no Swift bindings; 8.05a builds it, and ADR 0006 changes to match.
- owner ruling 2026-11-18, in the question tool: "Yes, file them now (Recommended)". Here: the steps above are filed as issues #156 to #174, and their blockers are added to the existing issues.
- owner ruling 2026-11-18, typed, on what tests the Apple build: "I think the real test here will be booting the mac version. Saving (using the relay.) Loading the game on the ipad and loading the save from the mac". Here: 8.05 (#76) is my acceptance test for the Apple build, four checks on my own devices in this order: the Mac app boots the game (8.02, #73); I save on the Mac and the island goes up through save-relay when the game quits (2.04a, #164); the iPad app boots the game (8.03, #74); the iPad loads the island saved on the Mac (8.05a, #172). 8.06 leaves 8.05's blockers, and 8.05 no longer asks for save-relay's release tag, because 8.08 waits on 8.05. The way back, an island saved on the iPad loading on the Mac, stays with 8.08.
- owner ruling 2026-11-18: "To test install on my iPad I'll need a file on Dropbox. I don't have direct access to the Mac so we'll need a different side load process" (confirmed: "SideStore on the iPad (Recommended)", "Free Apple ID for now (Recommended)", "All universal apps (Recommended)"). This replaces the install over a cable. Here: 8.03, the Mac builds an unsigned `.ipa` (`iphoneos`, arm64) of the iPhone/iPad app and puts it in `Dropbox/_transfers/ACNH-Universal/ios/` with its version in the file name (the Mac mini's Dropbox does not sync the Dropbox "Apps" folder; the first test `.ipa` is already there), and I install it from Dropbox with SideStore on the iPad, which signs it with my free Apple ID, re-signed every 7 days on the device; 8.04 and 8.05 now name that app instead of the one installed by cable. The 8.01 finding (`docs/apple-ios.md`) stands: a free Apple ID re-signs every 7 days and gets neither the increased-memory-limit nor the extended-virtual-addressing entitlement; the paid program stays a later upgrade. M4 in `SPEC.md` changes to match, so the spec needed my approval again: approved 2026-11-18 ("Re-approve both (Recommended)").
- owner ruling 2026-11-18: "Final deliverables getting to me via Dropbox are really the only way in this case so exception cleared". Here: the final builds (the iPad `.ipa` and the Mac app) go to my own Dropbox under `_transfers/ACNH-Universal/`, an exception to the home-network-only wording of M1, M11 and the Won'ts; game data still never goes into a repo, a public place or a server of ours. `SPEC.md` (Won'ts) records it; the changed Won't was approved with M4 on 2026-11-18 ("Re-approve both (Recommended)"). Since 2026-11-23 it also covers the prepared game's files for the in-app download (M18; "Approve, keep big .ipa").
- owner's answers 2026-11-18, between about 10:00 and 10:35 MST, in the Mac satellite session's question tool: "the game inside" covers every platform, not only the Apple apps ("Every platform"); on the PCs and handhelds the one app is built on each device by its own launcher from my game folder, never uploaded or shared ("Built on each device (Recommended)"); on Windows, and on Linux and SteamOS, it is one folder, with no installer and no AppImage ("One folder (Recommended)", both); on Android the one app copies the game into its own private storage at first start, with nothing outside the app ("App's private storage (Recommended)"). Here: 7.01a (#190, Windows), 6.01a (#191, Linux and SteamOS) and 9.02a (#192, Android) filed, and 9.02 (#80) now pulls into the app's private storage; the Apple one-app steps (8.02b #157, 1.22b #162, 8.02a #171, 8.05a #172, 8.03e #170) already put the game inside. M18 in `SPEC.md` says this, so the spec needed my approval again: approved 2026-11-18 ("Approve as described (Recommended)"; PR #193).
- owner's question 2026-11-23, in the Mac session: "Is it possible to design the android and iOS versions of the app to do that?" (store games that install small, then download the rest of the game inside the app, resuming after the app closes); on filing the steps: "Yes, file them"; the source, asked a hub on the home network or my own Dropbox: "Lets do dropbox"; and: "Yes, write it" (the SPEC change). Approved: "Approve, keep big .ipa" (PR #232; the `.ipa` with the game inside stays beside the download). Here: the SPEC change (#229), then 9.02b (#230) and 8.03f (#231).
- owner's answer 2026-11-23, in the Mac session, asked which Dropbox access the in-app download should use (with the note that the path in the Dropbox exception changes): "Reuse Save Relay's app". Here: 9.02b's Android download (#233) signs in to save-relay's Dropbox app, an App folder app, and reads only `Apps/save-relay/acnh-universal-game/android/` (the manifest and the prepared game's files, staged there by `tools/stage_dropbox_game.sh`); `SPEC.md`'s Dropbox exception names that folder. 8.03f (#231) does the same on the iPad.
- owner's choice 2026-11-23, in the Mac session: Dropbox for the Android save sync. Here: 9.03 (#81) brings save-relay into the Android app with its Dropbox backend, through save-relay's own Android bindings (its C interface and JNI, and its Kotlin wrapper ported to Java), the same Dropbox app the download signs in to.
- owner's question 2026-11-23, in the Mac session: "Can we try 60 on both platforms?" (Android and the iPad). Here: my own builds turn the SpeedFix on (`mods.speedfix`, the patch in `prepare/recomp/acnh/speedfix-3.0.3.pchtxt`). The 3.0.3 prepare with it is running on the Mac for the iPad, and the Android game library with it will be built on the Strix Halo tablet and staged to my Dropbox. The SpeedFix stays off by default with its own switch (M16), and 60 is not above 60 FPS (the Won'ts), so the spec stays approved.
- owner ruling 2026-12-01, on #321, in the question tool (Harmon session): "Keep it, in save-relay (Recommended)". Here: the desktop cloud game download stays; `SPEC.md` M18 and M11 say so; the ranged read (`get_range` for Drive and WebDAV) lives in save-relay, not in ACNH core (the 2026-12-01 consolidation order). ADR 0004 records it.
- owner ruling 2026-12-02, on #321, in the question tool (Project Manager session): "Unencrypted OK, private (Recommended)". Here: a Linux or Windows PC may download its prepared game from a private folder in my own Dropbox, Google Drive or Nextcloud account, unencrypted, for 1.0 (`cloud-upload` supports `--os linux` today; Windows follows under the same rule); this supersedes "encrypted; keys stay on the device" of my #68 comment for 1.0; encryption is after 1.0 (#485). `SPEC.md`'s approval header names the change. No code change is needed for the ruling.
- owner ruling 2026-12-02, in the Strix Halo session's question tool, on #370: "That is an error in the Spec. The two amazon devices we're aiming for are the S12 and the google pixel fold. 60 and 30 fps, respectively. Open an issue to have the PM update the spec" ("amazon" there means Android). Here: SPEC M9 and the 1.0 sentence name the Galaxy Tab S12 (SM-X840, MediaTek, Mali) at 60 FPS and the Pixel Fold (Tensor, Mali) at 30 FPS, each with a controller; no Adreno device is a 1.0 requirement, and Turnip and freedreno stay as optional code, not a Must; #82's Done when names the two devices; the changed Must was approved by me on 2026-12-02 (#547).
- owner ruling 2026-12-02: "Stay in repo + NOTICE": the SpeedFix files stay in the repository and are marked CC BY-NC 4.0 in `NOTICE`, in About and in a per-file header; releases are free and non-commercial (#329).

- owner ruling 2026-12-01, on #324: "v<version>, start 0.12.0 (Recommended)". Here: the build version is the workspace version in `Cargo.toml`, our tags are `v<workspace version>`, and 1.0 is the change that sets `1.0.0` (PR #716), then the tag `v1.0.0` (#439, #458).
- owner ruling 2026-12-01, on #358, typed in Other: "Yes. Home or tailnet". Here: hubs serve the prepared game to my own paired Linux and Windows PCs over the home network or my tailnet (5.07, 5.07b); SPEC M11, M18 and the Won'ts say so.
- owner ruling 2026-12-03, on #674: "S12 at 30 for 1.0 (Recommended)". Here: the Galaxy Tab S12 plays at 30 FPS for 1.0; 60 is the first after-1.0 project (#674). SPEC M9 says so since #788.
- owner rulings 2026-12-03 on frame rates and resolutions: "Target game settings and resolutions for all future builds. Computers: 60/1080. S12: 60/1080. Pixel Fold: 30/720" (on #669) and "Phones 30/720, iPad 60/1080" (on #670); for 1.0 the S12 stays at 30 (the ruling above). Here: #669, #670, #693, `runtime/src/device_class.h`.
- owner ruling 2026-12-03, on #669: "In each game folder (Recommended)". Here: the SpeedFix patch, `speedfix_main.pchtxt`, goes into each machine's game folder by hand; a computer without it builds at 30 FPS and says so (#780 fixed the docs).
- owner ruling 2026-12-04, on #352: "Approved as suggested. Stays for 1.0 (port after 1.0 on the roadmap): platform pieces, Android native side, Rust shims (ABI boundary), local play, saves (port first after 1.0), nookkit, amiibo, extras/diagnostics, C ABI headers. Renderer (nvn, vk_*), overlay ui and games/acnh stay as already allowed." Online play and `mod_manager` are deleted (#719, #720) and the on-phone Prepare leaves the APK (#721); "M13 is settled by this list." Here: SPEC M13 and the code map's "C++ that stays" (#775); the port after 1.0 is #795.
- owner ruling 2026-12-04: "Yes, close them (Recommended)". Here: the device issues met by the 2026-12-03 runs were closed, among them #366, #73, #77 and #121.
- owner ruling 2026-12-06, on #439: 1.0 is the point where the only thing left is my own beta testing; the device sessions are `owner-beta` and every other open issue without `after-1.0` blocks the cut. Here: [1.0 = owner beta](#10--owner-beta).
- owner ruling 2026-12-06, on #439: the iPhone and iPad move to after 1.0, the same as for save-relay; 1.0 covers Windows, Linux and SteamOS handhelds, macOS and Android. Here: stage 8's Apple runs, #231, #557 and the iPad half of #264 are after 1.0.
- owner ruling 2026-12-06, on #788: "Yes approve". Here: the SPEC changes of #788 (the S12 at 30 FPS for 1.0, `Home` as the Android start screen, the iPhone and iPad after 1.0) are approved.

Since the 2026-11 entries were written: the SPEC change of 2026-11-18 was approved the same day; the 3.0.3 prepare with the SpeedFix ran on the Mac and the Android game library was built on the Linux hub and staged (#264). My comment on #68 of 2026-11-18 ("the game folder lives in Dropbox, encrypted; keys stay on the device") is superseded for 1.0 by my rulings on #321 (the two entries of 2026-12-01 and 2026-12-02 above). The red `cpp-windows` job was accepted for the Apple merges in their merge commits; it was not an Apple fault and #322 (PR #372) made it green.


## Stages

Each stage names its platforms (R04). Stages overlap: anything not blocked can be taken. Once a module of ours is Rust, an upstream change to the code it replaced becomes an `upstream-sync` issue that ports the change by hand.

0. **Housekeeping** (Linux, Windows, macOS, Android and iOS in CI). Done: 0.01–0.14 (#2, #3, #229, #321–#330, #536), the version scheme (#324, #458), the upstream sync of 2026-12-02 (#461) and its ports (#496, #500–#507), Linux arm64 clippy (#684), CI fixes (#600), the two C++ tests and a NookKit test (#770, #772), `NOTICE` and `PEERS.md` (#776), `cargo deny` (#782), the APK in CI (#783), the sync log (#787), the install guide (#789). Open: #781.
1. **Engine core: the prep tools in Rust** (Linux, Windows, macOS in CI). Done: 1.01–1.43 (to #341, #420), the last Python (1.37b–h: #456, #491–#495, #498, #529, #532, #537, #541, #591), the stale player (#575), the SpeedFix recompile (#680), Windows Prepare (#551, #598), `--out` in a git work tree (#774), the `recomp` feature (#778), doc comments (#779), the SpeedFix docs (#780). Open: none.
2. **Faces** (Linux, Windows, macOS; Android's start screen is `Home`, stage 9). Done: 2.01–2.19 (to #346, #433, #669), the splits (#608–#611), log rotation (#599, #652), 2.17 part 5 (Restore), #706, #773, #790. Open: 2.17 (#348, the rest), #708. Beta: 2.16 (#347).
3. **Recompiler to Rust** (Linux, Windows, macOS in CI). Done: 3.01–3.07 (#45–#49, #349, #350, #389). the synthetic jump-table test (#765, M14). After 1.0: 3.08, one recompiler (#351). Open: none; #483 is beta.
4. **Runtime to Rust** (Linux, Windows, macOS, Android, iOS). Done: 4.01–4.12 (the eleven groups), 4.14, 4.16, 4.17 and its follow-ups 4.17a–f (#397–#402), the Rust hosts 4.17b (#517–#522, #629, #630, #633, #638, #639, #656, #657), 4.13 settled by the #352 ruling (#719, #720, #721), runtime fixes (#473, #474, #531, #535, #563, #682, #695, #696, #749, #750, #752, #766), the unused headers (#771). Open: 4.15 (#354). After 1.0: the C++ that stays (#795), #701, #759.
5. **Build hubs** (Linux, Windows, macOS; Android as a client). Done: 5.01–5.09 and 5.07b–e (#62–#66, #357–#360, #457, #539, #542, #685), #666, #668, #786. Open: none.
6. **SteamOS handhelds** (Linux). Done: 6.01a (#191), Add to Steam (#341). Beta: 6.01 (#67), 6.02 (#68), 6.03 (#69).
7. **Windows desktop.** Done: 7.01a (#190), 7.01 (#70), the Windows fixes found on the desktop (#563, #713, #726–#733, #754). Beta: 7.02 (#71).
8. **Mac** (iPhone and iPad after 1.0). Done: 8.01, 8.02a–b, 8.10–8.14 (#361, #362, #429, #431, #432), the device runs 8.02 (#73), 8.06 (#77) and 8.08 (#121), 8.09 (#124). Open: #477 (code merged, PR #757; its device check), #683. After 1.0: 8.03 (#74), 8.04 (#75), 8.05 (#76), 8.07 (#78), 8.03f (#231), #557.
9. **Android** (the Galaxy Tab S12 and the Pixel Fold, both at 30 FPS for 1.0; no Adreno device is a 1.0 requirement). Done: 9.01–9.11 (to #363–#369), the device classes (#670), Game Mode (#681), the fixes from the S12+ and Pixel Fold runs (#659, #662, #663, #671, #673, #676, #677, #739, #740, #751, #758), #672, #777, #783, #785. Open: #354, #784. Beta: 9.04 (#82). After 1.0: the S12 at 60 FPS (#674), #463, #470, #476.
10. **One island everywhere.** Done: 10.02 (#370), 10.04 (#440), 10.05 (#441), 10.06 (#547). Open: 10.03, the cut (#439). Beta: 10.01 (#83).
11. **Design pass** (R04), last before 1.0. 11.01 (#84), after the rest of #348; agents can do it (#439 ruling).

## Merged pieces

Up to 2026-11-26 the stages above list the issue and PR of each piece; this table is what closed from 2026-11-27 to 2026-12-06 (through `main` at `5a714873`), by stage. `gh issue view <N>` has the pull request.

| Stage | Closed 2026-11-27 to 2026-12-06 |
|---|---|
| Build verification and sync | the version scheme and release-tag check (#324, #458); licences and `NOTICE` (#329, SpeedFix ruling); docs outside the roadmap (#330); the local boot gate (#536); the upstream sync (#461) and its ports (#496, #500–#507); apt retries (#600); arm64 clippy (#684); the macOS CI fixes (#570, #571); the two C++ tests on macOS and a NookKit test (#770, #772), `NOTICE` and `PEERS.md` (#776), `cargo deny` ignores (#782), the APK in CI (#783), the 2026-12-02 sync logged (#787), the install guide (#789) |
| Engine and Prepare | split `prepare.rs` and its follow-ups (#336, #409, #410, #411); Python out of the build (#335, #456, #491–#495, #498); the cloud download's faults (#339, #466); Prepare preflight and tools (#529, #532, #537, #541, #591, #636); a stale player rebuilt (#575); the SpeedFix recompile (#680); Windows paths and links (#551, #559, #598); island backup staging (#465); the cloud-first first run (#346); `--out` in a git work tree refused (#774), the `recomp` feature (#778), core doc comments (#779), the SpeedFix docs (#780), empty-file hashes (#755) |
| Launcher | the cards in local time (#433); the splits (#608, #609, #610, #611); hub log rotation (#652); run logs (#599); Slint 1.19.1 (#464); desktop 60 FPS defaults (#669, #710); Restore on the Saves page (#348, part 5), Change account (#706, #790), the playing mark after a failed start (#773) |
| Recompiler and runtime | NEON 64-bit lanes (#349); the Rust hosts (#398, #517–#522, #629, #630, #633, #638, #639, #656, #657); one handle table and no guest-memory slices across C++ (#399); `NX_RUST_RUNTIME` blocks gone, one `host_log`, user-facing names, header drift and panics (#397, #400, #401, #402); kernel waits and watch writes (#473, #474); the Linux and Windows player fixes (#531, #533, #535, #563, #616, #621, #642, #651); crashes on a new island (#682, #695, #696); renderer adoptions (#594–#597, #741, #742); the Kapp'n tour and villager eyes (#468, #469); the #352 deletions (#719, #720, #721); iOS test build (#704); the synthetic jump-table test (#765), the amiibo tag id (#749), the oversize-reply code (#750), `NX_HEADLESS=0` (#752), the IPC refusal tests (#766), 12 unused headers (#771) |
| Hub library | hubs serve the prepared game to PCs (#358), over the tailnet too (#457), with request logs (#539), executable pulls (#542) and unchanged files reused (#685); prepared sets with `aoc` links (#666), `mods/` and artwork on a published build (#668), prepared serving tightened (#786) |
| Mac | the save-sync login in a file (#431), keyboard and menu (#432), the device runs (#73, #77, #121); the SDL3 controller audit and hot-plug logs (#124) |
| Windows | Xbox A and B on auto layout (#713); movie and pacing (#726, #727, #728, #729, #733); the beach frame rate (#754) |
| Android | `Home` as the start screen (#363), its intent and its sign-in link (#364, #758); Prepare's `android` target and the APK (#365, #516); one signing key and libvpx (#366); the download's checks and replacement (#367, #671, #673); the manifest writer (#368); libadrenotools on Android 17 (#462); Mali zero copy (#467); player link and boot (#659, #662); input and ANR (#663, #740); frame rate without touch (#676); Restart while pushing (#677); Game Mode (#681); device classes (#670); `setFrameRate` on Mali (#739); sound after a failed first open (#751); download progress and restart (#672), one libvpx script (#777), "ACNH Universal" in the app's text (#785) |
| One island and SPEC | the desktop cloud download in SPEC (#321); SPEC acceptance (#370); the M8 log (#440); the M12 play log (#441); M9's devices (#547); late pads (#734); iOS defaults (#693, after 1.0) |

## Open-source pieces and where they fit

| Project | Licence | Where | How |
|---|---|---|---|
| Nycolazs/ACNHRecomp | MIT | the whole repo | upstream: synced by hand (R21), credited in About |
| iannitram/totk-universal | MIT | `platform`, `vdf`, `steam`, `artwork`, `backup`, `bundle`, `fleet`, `launch`, `update`, `hub`, `savecard`, `profile`, `recipe`, the Continue screen brief | copy with credit in each file header |
| iannitram/save-relay | MIT | `relay`, the iOS player (its Rust API), Android (its C interface and JNI), its Dropbox app for the in-app download | git dependency, pinned by `rev = 1bb84b8` in the manifests and by `Cargo.lock` (#339, #466) |
| iannitram/Uncharted-Universal | GPL-2.0 | the strangler order and stage layout | learn only (this repo is MIT) |
| peiikai/LASRecomp | MIT | `recomp`, `runtime` | learn |
| BluetufieBugado/SuperMarioWonderRecomp | MIT | `runtime/src/nvn`, Android, Windows | learn |
| fedebuonco/nxrt, nxrt-frontend | Unlicense | `crates/runtime` (the yield back-off in `kernel.rs`, PR #239; its unused C++ copy was removed in #327), `app/` | adopt with credit; learn |
| cesar527/ACNHRecomp | MIT | `profile`, Android | adopt with credit: the thermal governor, power modes |
| ZUlxian/ACNHRecomp | MIT | `gamefolder`, Windows | adopt with credit |
| bingnnvjn/nvn-native-android, Timqt/d2r-android | MIT | Android, the pipeline cache (PR #243, idea only) | learn |
| iannitram/craft-libs | MIT OR Apache-2.0 | `platform::atomic_write` | adopt with credit (PR #245) |
| webmproject/libvpx | BSD-3-Clause | movies on the Android and iOS players | built from source by `tools/build_libvpx.sh` (v1.16.0, decoder only) |
| capstone-engine/capstone | BSD-3-Clause | `crates/recomp` (5.0.6, linked), `third_party/capstone` (5.0.7, upstream's C++ recompiler, desktop builds only since #721; ADR 0007) | dependency; in `NOTICE` since PR #416 |
| tmouh's SpeedFix | CC BY-NC 4.0 | `prepare/recomp/acnh/speedfix-*.pchtxt` | a fan mod; my ruling of 2026-12-02 "Stay in repo + NOTICE" (#329); our Prepare reads my own `speedfix_main.pchtxt` from each game folder (ruling on #669), on by default on computers (#669) |
| kwsch/NHSE | GPL-3.0 | `savecard` after 1.0 | ideas only |
| citron-neo/emulator, pound-emu/pound | GPL-3.0 | `runtime` services | ideas only |
| kaiyao7/SwitchRecomp, bgyss/SwitchRecomp | GPL-3.0, none | `recomp` | ideas only |
| skyline-emu/skyline | none | Android | ideas only |
| FluffyFishGames/ACNHDesignPatternEditor | GPL-3.0 | after 1.0 | ideas only |
| Norviah/animal-crossing | MIT | Continue screen metadata after 1.0 | data, with credit |
| K11MCH1/libadrenotools | BSD-2-Clause | Android (Turnip) | through upstream's `tools/build_turnip.sh` |
| slint-ui/slint | royalty-free (attribution) | `app/` | dependency; About carries the notice |
| gilrs, mdns-sd, spake2, chacha20poly1305, sha2, cbindgen, cmake | MIT or Apache-2.0 | `app/`, `hub`, `bundle`, `runtime` | dependencies |

## Save Relay integration

I'm adopting [Save Relay](https://github.com/iannitram/save-relay) for this port's saves. It shares game saves between machines through my own Nextcloud, Google Drive or Dropbox, pulling at launch and pushing at exit, as one small Rust core reused by every game port. It is in the code on every platform, but not with one provider everywhere: the desktop launcher and CLI offer all three; the Android app offers Dropbox only; the iPad's player (after 1.0) offers Nextcloud and Dropbox. Dropbox reaches every 1.0 device. The round trip across every 1.0 device is #83 (owner beta). The Android game download shares save-relay's Dropbox app ("Reuse Save Relay's app"), and the desktop cloud game download reads its bytes through save-relay's own ranged reads (#339, #466).

This repo links save-relay by git at `rev = 1bb84b8` in every manifest and in `Cargo.lock` (#466; the lock reports 1.0.0-rc.3). The copies in `third_party/save-relay/` and `android/java/org/saverelay/` carry that revision by hand. Pinning a release tag instead is #553, after 1.0.

## After 1.0

The Won'ts in `SPEC.md`: local wireless play over the LAN (`docs/LOCAL_PLAY.md`, kept as upstream has it; its upstream port is #508), save editing and design-pattern sync, the island's name on the save card (needs a save reader of our own), online play (its code was deleted, #720), Android devices other than the Galaxy Tab S12 and the Pixel Fold, versions other than the four, above 60 FPS, and rewriting the renderer, the game code or the overlay in Rust. The Android player already runs on the device's own Vulkan driver on other GPUs; making them a target is still after 1.0 (#463, #470, #476).

With an issue (`after-1.0`): the iPhone and iPad (#74, #75, #76, #78, #231, #557, and the iPad half of #264); the Galaxy Tab S12 at 60 FPS (#674); the C++ that stays for 1.0, ported saves first (#795); one recompiler instead of two (#351); one shared `universal-core` crate for the modules every Universal port copies (#147); save-relay by release tag (#553); the cloud game folder encrypted with keys on my devices (#485); host-contention and movie-decoder hardening (#759, #701); peer performance work (#471, #472). Without one yet: Android self-update from Dropbox, a new-build check at start, a SideStore source feed.

A Meta Quest app for playing on a large virtual theater screen in 3D is planned after 1.0. I expect it will probably follow 2.0.

## Game files

No game file is in this repo, and this file does not say where my copy is. Prepare reads my own game folder on each hub and writes the prepared game only into the app it builds, my own paired devices (M11) and my own Dropbox; for the in-app download, Prepare's `android` target (or `tools/stage_dropbox_game.sh`) puts the prepared game's files and their manifest into save-relay's app folder in my own Dropbox, and only my own apps signed in to it read them (M14, M18). A Linux PC's prepared game may sit unencrypted in my own private Dropbox, Google Drive or Nextcloud folder (`acnh-universal cloud-upload --os linux`; my rulings on #321).
