# The Mac app: delivery note

Prepare's `mac` target (`acnh-universal build --target mac`) delivers one file to your Dropbox:
`_transfers/ACNH-Universal/mac/ACNH-Universal-<version>.zip`. It holds `ACNH-Universal.app` with your prepared game
inside, for Apple silicon only.

## Opening it

The app is signed with the project's self-signed certificate `ACNH Universal Signing` when the Mac (or the release
build) that made it has it, and ad hoc (`codesign -s -`) otherwise. There is still no Developer ID and no notarization.
Nothing in the package or in Prepare removes the quarantine flag macOS puts on a file that came from a download or a
sync client, so the first open is checked by Gatekeeper.

1. Unzip the file with Finder (double-click) or `ditto -x -k ACNH-Universal-<version>.zip <folder>`.
2. Move `ACNH-Universal.app` out of the Dropbox folder, for example to Applications.
3. Double-click it. On macOS 15 (Sequoia) and later the "Open" item of the right-click menu no longer bypasses the check;
   macOS says it cannot verify the app. Click *Done*, open *System Settings* > *Privacy & Security*, scroll to the
   message about `ACNH-Universal`, click *Open Anyway* and confirm with your password or Touch ID. This is asked once;
   later starts open normally.
4. Or remove the flag yourself before the first open: `xattr -dr com.apple.quarantine /Applications/ACNH-Universal.app`.

The first open of a new build can take several minutes with no window while macOS checks the whole app (about 10 GB
with the game). Wait for it. Later opens are quick.

Do not edit anything inside the app: its signature seals the game files too, and a changed app fails the check again.
Saves, settings and logs live in `~/Library/Application Support`, not in the app.

## Signing and save sync

An ad-hoc signature is a new code identity for every build. macOS ties a keychain item to the identity of the program
that reads it, so after each update it asked for a password before the launcher could read the save-sync token.

With the certificate, every build has the same identity. The first time each program (`acnh-app`, then
`acnh-universal`) reads the save-sync token after the change, macOS asks once. Choose **Always Allow**, and later
updates keep the access.

A Mac gets the certificate by importing the owner's `acnh-signing.p12` into the login keychain:

    security import acnh-signing.p12 -k ~/Library/Keychains/login.keychain-db -T /usr/bin/codesign
    security set-key-partition-list -S apple-tool:,apple:,codesign: -s ~/Library/Keychains/login.keychain-db

The second command asks for the login password. Check the result with `security find-identity -p codesigning`.

The release build reads the repository secrets `MAC_SIGNING_P12` (the `.p12`, base64) and `MAC_SIGNING_P12_PASSWORD`.
Without them it signs ad hoc. The environment variable `ACNH_SIGN_IDENTITY` overrides the choice, and `-` forces ad hoc.

## How the package is staged

`tools/package_mac.sh` (and `tools/package_ios.sh` for the .ipa) build the package in a folder of their own under
`$ACNH_STAGE_ROOT`, `$TMPDIR` or `~/Library/Caches`, on the same volume as the delivery folder, so the full game copy
is never written into the synced folder. Only the finished zip (or .ipa and game folder) is moved in, with one rename.
A stage left by a killed run is cleared by the next run. When no such folder is on the delivery folder's volume, the
scripts stage inside it, as before.

## Testing input without a controller

For tests only, the macOS player can attach a scripted virtual gamepad. Set `NX_TEST_VIRTUAL_PAD` to the path of a
script file; with it unset the player does nothing differently, not even a log line. The file holds one step per line,
`<ms> <step>` (milliseconds since the player started the script, non-decreasing), with `#` starting a comment:

```
0 attach
100 down a
200 axis leftx 20000
300 up a
400 detach
500 attach
```

Steps are `attach`, `detach`, `down <button>`, `up <button>` and `axis <axis> <value>`; buttons are SDL3 gamepad names
(`a b x y back guide start leftstick rightstick leftshoulder rightshoulder dpup dpdown dpleft dpright`), axes are
`leftx lefty rightx righty lefttrigger righttrigger`, and axis values are -32768..32767. This drives SDL's gamepad
path (SDL gamepad events into the player); it does not reach Apple's GameController framework, which still needs a
real controller (#124; see [Controllers](#controllers)).

### Follow mode: an agent appends steps while the player runs

For agent-driven play, set `NX_TEST_VIRTUAL_PAD_FOLLOW=1` as well. The player then keeps watching the same file and
plays steps appended after it started. The file may be empty or not exist yet at start (the player creates nothing and
waits for it). With either variable unset nothing changes, not even a log line.

Appended lines can use a relative time, `+<ms> <step>`: that many milliseconds after the moment the player reads the
line, so the agent does not need to know the player's clock. Absolute `<ms>` lines still work; one that is earlier than
a step already scheduled runs right after it (logged once). Only complete lines (ending in a newline) are read, so a
half-written last line waits for the rest. About every 100 ms the player checks the file's size and reads only the new
bytes; each batch logs `test pad: follow: N new steps`. A bad line skips that batch and logs the error. If the file
shrinks, the player reads it again from the top.

```
NX_TEST_VIRTUAL_PAD=/tmp/pad.txt NX_TEST_VIRTUAL_PAD_FOLLOW=1 <start the player>

# later, from the agent's shell:
echo "+0 attach" >> /tmp/pad.txt
printf '+0 down a\n+150 up a\n' >> /tmp/pad.txt     # a 150 ms press of A
printf '+0 axis leftx 20000\n+1000 axis leftx 0\n' >> /tmp/pad.txt
```

Like the script mode, follow mode drives SDL's gamepad path, not Apple's GameController framework (#124).

### The hot-plug run

`tests/mac/hotplug.pad` attaches the pad at start, joins it with B, walks and presses B once the island is up (150 s),
detaches it at 160 s, attaches it again at 170 s, joins it again and walks back. Only B and the left stick reach the
game, so nothing on the island changes. If the island takes longer than 150 s to show, add the same amount to every
time from the "mid-game" block on (`ctest -R test_virtual_pad` checks that the file still parses).

    NX_TEST_VIRTUAL_PAD="$PWD/tests/mac/hotplug.pad" <the usual way of starting the Mac player>

The player's log shows, in this order (the times are the script's):

```
test pad: 15 steps from .../tests/mac/hotplug.pad
test pad: 0 attach
input: controller NX test pad, joins on its first button
input: backend SDL3 driver=virtual type=... vendor:product=0000:0000 guid=...
input: button prompts follow NX test pad (...)
test pad: 2000 down b
input: player 1: NX test pad
...
test pad: 160000 detach
input: player 1's controller disconnected (NX test pad); the next controller to press a button takes player 1
input: button prompts follow the keyboard (no controller)
test pad: 170000 attach
input: controller NX test pad, joins on its first button
input: backend SDL3 driver=virtual ...
input: button prompts follow NX test pad (...)
test pad: 172000 down b
input: player 1: NX test pad
```

Pickup is proved by the second `input: player 1: NX test pad` after the detach, and by the character walking left after
175 s. No `glyphs: the controller wants ...` line should appear: an unplugged pad is no change of icons to announce, and
the same pad back matches the icons the game has.

## Controllers

The game reads controllers through SDL3's gamepad API (the Rust host, `crates/runtime/src/platform/sdl/pads.rs`); the
Mac host has no `GCController` code of its own. Inside SDL3, each controller is read by one of three macOS joystick
drivers, and SDL picks which one:

- **HIDAPI** (`src/joystick/hidapi/`): SDL reads the controller's own HID reports. Its drivers have the highest
  priority. On by default (`SDL_HINT_JOYSTICK_HIDAPI` and the per-family hints `..._XBOX`, `..._XBOX_ONE`,
  `..._XBOX_360`, `..._PS4`, `..._PS5`, `..._SWITCH`, `..._STEAM`, `..._GIP`).
- **GameController / MFi** (`src/joystick/apple/SDL_mfijoystick.m`): Apple's GameController framework through
  `GCController`, with hot-plug from `GCControllerDidConnectNotification` and `...DidDisconnectNotification`. On by
  default (`SDL_HINT_JOYSTICK_MFI`).
- **IOKit** (`src/joystick/darwin/`): plain HID joysticks that neither of the others takes. It skips every device
  `GCController` supports (`IOS_SupportedHIDDevice`, which asks `[GCController supportsHIDDevice:]`). On by default
  (`SDL_HINT_JOYSTICK_IOKIT`).

What reaches the game through which driver, from SDL's source at `release-3.4.16` (the pin in `tools/versions.env`):

| Controller | Driver | Why |
| --- | --- | --- |
| Xbox Wireless / Series / One, **USB** | GameController | the HIDAPI Xbox One driver refuses a wired pad on macOS while MFi is on: macOS gives it only a shortened report and no output reports, so SDL uses `GCController` |
| Xbox Wireless / Series / One, **Bluetooth** | HIDAPI | `SDL_IsJoystickBluetoothXboxOne`; the MFi driver then skips it (`HIDAPI_IsDeviceTypePresent(XBOXONE)`) |
| DualShock 4, DualSense (USB and Bluetooth) | HIDAPI | the MFi driver skips a "DualShock 4" or "DualSense" `productCategory` when HIDAPI has that type |
| Switch Pro Controller, Joy-Con | HIDAPI | the same, for "Switch Pro Controller" and the Joy-Con |
| MFi controllers and any other pad `GCController` supports and HIDAPI does not | GameController | |
| Other HID joysticks | IOKit | |
| The scripted test pad (`NX_TEST_VIRTUAL_PAD`) | SDL's virtual joystick | not a device; it never reaches GameController |

Our host sets one joystick hint, `SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS` (from `input.background`, default `0`;
`event_loop.rs` and the settings screen). It leaves `SDL_JOYSTICK_MFI`, `SDL_JOYSTICK_IOKIT` and every
`SDL_JOYSTICK_HIDAPI*` hint at SDL's default (on), and the Mac app sets none in its Info.plist. SDL also reads hints
from the environment, so `SDL_JOYSTICK_HIDAPI=0` sends the PlayStation, Switch and Bluetooth Xbox pads through
GameController instead, for a comparison on a device.

The Mac app carries Homebrew's SDL3 (`assemble` copies it into `Contents/Frameworks`), so its version is the one
installed on the Mac that prepared it, not the pin (the pin builds SDL for Linux, Windows and CI). Checked on the Mac
that prepares: Homebrew `sdl3` 3.4.18; `otool -L` shows `libSDL3.0.dylib` linking `GameController.framework`
and `IOKit.framework`; `nm -u` lists `_OBJC_CLASS_$_GCController`, `_GCControllerDidConnectNotification` and
`_GCControllerDidDisconnectNotification`; its strings hold the hint names `SDL_JOYSTICK_MFI`, `SDL_JOYSTICK_IOKIT`,
`SDL_JOYSTICK_HIDAPI` and the `_XBOX`, `_XBOX_ONE`, `_XBOX_360`, `_PS4`, `_PS5`, `_SWITCH`, `_STEAM` and `_GIP` ones,
so all three drivers are built in. (CI asserts the GameController link only for the iOS app, whose SDL3 is static.)

**No direct `GCController` path is needed.** SDL3 already reads every kind M5 names: the wired Xbox pads and MFi pads
through GameController, and the PlayStation, Switch Pro and Bluetooth Xbox pads through HIDAPI, which reads the full
report (every button, the PlayStation touchpad click, rumble) on the same gamepad API. A second input path of our own
would duplicate SDL's mapping, its hot-plug and its pick between drivers, for no kind that SDL misses. Whether every
button of each kind arrives is checked on the owner's device (owner-beta), with the log line below saying which driver
took each pad.

**Which driver took a pad.** When a controller connects the player logs
`input: backend SDL3 driver=<HIDAPI|GameController|IOKit|virtual> type=<SDL type> vendor:product=<vid>:<pid> guid=<guid>`;
`driver` is read from the GUID's byte 14, where SDL writes its driver's signature (`input::sdl_driver_of_guid`).

**Hot-plug.** The host scans `SDL_GetGamepads` four times a second and closes a pad once `SDL_GamepadConnected` turns
false; it does not wait on `SDL_EVENT_GAMEPAD_ADDED` / `REMOVED` (SDL updates its list on the same pump that queues those
events). Controllers join as on the console: a new pad waits (`input: controller <name>, joins on its first button`),
its first press takes the first free player (`input: player <n>: <name>`, the joining press kept from the game), and a
pad that disconnects frees its player
(`input: player <n>'s controller disconnected (<name>); the next controller to press a button takes player <n>`), so
a pad connected or re-connected mid-game takes player 1 back with no restart. A pad that leaves before it joined is
logged as `input: controller <name> disconnected before it joined`.

**Button prompts.** They follow the lowest joined player's pad, else the first waiting one
(`input: button prompts follow <name> (<kind>)`, or `... the keyboard (no controller)`). The game opens its
button-icon archive once, at boot, so a pad of another kind connected later shows a notice that its icons come after a
restart (#734). An unplugged pad is no such change, and a pad that matches the icons the game has again re-arms the
notice, so a later change of kind is announced again (`glyph_notice_due`, `runtime/src/glyph_layout.h`).
