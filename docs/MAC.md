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
real controller (#124).

## Testing sleep and wake without sleeping the Mac

A real system sleep needs a scheduled wake (root) on a shared test Mac, so for tests only the macOS player can post the
two notifications itself. Set `NX_TEST_SLEEP_AT_MS` (milliseconds after the player starts watching sleep and wake) and,
optionally, `NX_TEST_WAKE_AFTER_MS` (milliseconds from the sleep to the wake, default 10000):

```
NX_TEST_SLEEP_AT_MS=60000 NX_TEST_WAKE_AFTER_MS=10000 <start the player as usual>
```

The player then posts the real `NSWorkspaceWillSleepNotification` and, after the wake delay,
`NSWorkspaceDidWakeNotification` to `NSWorkspace`'s notification center, the one the real observer listens on, from a
background thread. The log shows `platform: test sleep hook: posting will-sleep`, then `platform: the Mac is going to
sleep: audio paused`, then `platform: test sleep hook: posting did-wake` and `platform: the Mac woke: audio resumed`;
a real sleep shows only the second and fourth lines. With the variable unset the player does nothing differently, not
even a log line; a value that is not a whole number of milliseconds is ignored with one log line.

This exercises the same observer, audio pause and resume end to end inside the real game process. It does not exercise
the OS or GPU side of a real sleep (display, drivers, the picture after the wake); that is the owner-beta check.
