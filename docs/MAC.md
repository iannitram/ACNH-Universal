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
