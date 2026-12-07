# Installing ACNH Universal on the 1.0 devices

This page is ours. It says how ACNH Universal, as this repository builds it today, gets onto each 1.0 device, what
the first start asks, how save sync is set up, and where the saves and logs are. `README.md` and most of
`docs/ANDROID.md` are upstream's: they describe upstream's launcher, its setup scripts and its GitHub releases, none of
which this repository has. Follow this page instead.

The 1.0 devices: the Strix Halo tablet and the AMD handheld (SteamOS), the RTX 3090 Ti desktop (Windows), the Mac
(Apple silicon), the Galaxy Tab S12 and the Pixel Fold (Android). The iPhone and iPad come after 1.0 and are left out
here.

## What is true for every device

- **No release yet.** This repository has published no release and no download (the 1.0 release is #439). Until then a
  satellite builds the launcher from this repository on each computer (`cargo build --release -p acnh-app -p
  acnh-cli`) and leaves the checkout in place: the launcher's Prepare runs the scripts in it. After the first Prepare
  on Linux or Windows the launcher copies itself into the contained folder (below), and that copy is the one to open
  from then on.
- **The game comes from your own game folder**, prepared on a computer (a hub). The folder holds `exefs/` (`main`,
  `sdk`, `subsdk0`, `main.npdm`), `romfs/` with the update applied, and `aoc/` when you have the add-on. Only versions
  3.0.2 (recommended), 3.0.3, 2.0.7 and 1.0.0 are accepted; any other is refused with a message naming the four.
- **Each hub prepares for its own devices.** The Strix Halo tablet prepares for SteamOS and Android, the RTX 3090 Ti
  desktop for Windows, the Mac for the Mac. Preparing takes a long time the first time and needs the network.
- **Save sync** keeps one island on every device through save-relay. The computers can use Nextcloud, Google Drive or
  Dropbox; Android can use **Dropbox only**. For one island on every device, choose Dropbox everywhere, with the same
  Dropbox account.
- **Nothing of the game is ever put in this repository**, in an issue or in a log you post.

## Where things are

| Device | The game | Saves (`user/device_save/`) and `config.ini` | Logs | Launcher settings (`launcher.ini`) |
|---|---|---|---|---|
| Linux, SteamOS | `~/Applications/ACNH-Universal/game/`; after a hub pull, `~/.local/share/acnh-universal/install/game/` | `~/.local/share/acnh-universal/install/root/` | the game's `nx.log` in `~/.local/share/acnh-universal/install/`; Prepare's logs in `~/.local/share/acnh-universal/prepare/logs/`; the hub's `hub.log` in `~/.local/share/acnh-universal/install/logs/` | `~/.config/acnh-universal/` |
| Windows | `%LOCALAPPDATA%\Programs\ACNH-Universal\game\` | `%LOCALAPPDATA%\acnh-universal\install\root\` | `nx.log` in `%LOCALAPPDATA%\acnh-universal\install\`; Prepare's in `%LOCALAPPDATA%\acnh-universal\prepare\logs\`; `hub.log` in `%LOCALAPPDATA%\acnh-universal\install\logs\` | `%APPDATA%\acnh-universal\` |
| Mac | inside `ACNH-Universal.app` | `~/Library/Application Support/ACNH-Universal/` | `logs/nx.log` in that same folder | that same folder |
| Android | the app's private storage (`<files>/game/`) | the app's private storage (`<files>/root/`) | `nx.log` in `<files>/root/` | none: the app has its own screens |

`~/.local/share` and `~/.config` move when `XDG_DATA_HOME` or `XDG_CONFIG_HOME` is set. `nx.log` is always the newest
run; the five newest runs are kept beside it as `nx-<date>-<time>-<number>.log`. Before an update the launcher copies
the island to `user/backups/<date>-<time>/` beside `device_save/` and keeps the 10 newest. On Android, private storage
is readable by the app alone: it is not in a file manager, a cloud backup or a device transfer.

## The Strix Halo tablet (SteamOS, a hub)

Where the build comes from: the tablet prepares it from your game folder.

1. A satellite builds the launcher here (see above).
2. In Desktop Mode, open `acnh-app`. First run asks, one step at a time, with the controller or the mouse:
   - *Welcome*: choose **Choose a local game folder**. (**Sign in with Dropbox** downloads a Linux game that a hub
     uploaded to your Dropbox with `acnh-universal cloud-upload`; **Pull from a hub on this network** is for a device
     that is not a hub.)
   - *Where is the game?*: walk to your game folder and choose **Use this folder** (or **Open system folder picker**).
     The launcher checks it and names the version.
   - *Preparing*: the stages run one after another. When it ends the game is in `~/Applications/ACNH-Universal/`,
     with `acnh-app` beside it.
   - *Save sync*: choose **Dropbox** (or another service, or **Skip**) and sign in in the browser; see
     [Save sync](#save-sync).
   - *Device*: the profile is picked from the processor (**Strix Halo tablet**: full screen, 2560x1600, 60 FPS);
     **Change profile** to pick another. **Add to Steam** is offered in Desktop Mode; quit Steam first (Steam
     menu, *Exit*), or it says so and offers **Try again**. It adds "Animal Crossing: New Horizons" with its artwork, pointing at the copy in
     `~/Applications/ACNH-Universal/`, opened full screen. In Game Mode the step says to switch to Desktop Mode
     first; the launcher never stops Steam for you.
3. From then on, open the game from Steam in Game Mode. The Continue screen shows the island's card; **Play** syncs
   and starts the game.

The Android build is made on this tablet too, from the command line (see [Android](#the-galaxy-tab-s12-and-the-pixel-fold)).

## The AMD handheld (SteamOS)

Where the build comes from: a pull from the Strix Halo tablet over the home network or the tailnet, or its own
Prepare from a copy of the game folder.

1. A satellite puts the launcher on the handheld (built there, or copied from the hub).
2. On the hub, start a hub that serves the prepared game. The launcher's own hub (Fleet page, **Turn hub on**) serves
   the player only, so a pull from it ends with "Player received. … Prepare the game on this device to finish setup."
   A satellite starts the command line's hub instead: `acnh-universal hub serve --address <ip:port> --name
   strix-halo --hub strix-halo --out ~/.local/share/acnh-universal/builds --pair --prepared <folder>`, where
   `<folder>/linux/` holds the prepared game (`analysis/`, `romfs.pak`, `spirv.pak`, `fonts/`, `aoc/`). Without
   `--prepared` it shares the game `acnh-universal build` made on the hub, in the launcher's prepared folder
   (`~/.local/share/acnh-universal/prepare`, the one the launcher's **Share this build** uses too, #834). Today the
   copy must have its links resolved: a prepared folder with links in it is refused (#666). When a device asks to
   pair, the hub prints `<device> wants to pair: <six digits>` and asks `y/n`: answer `y` only when the device shows
   the same digits. Pairing stays open 5 minutes and allows 3 refused tries; each try waits 2 minutes for both
   answers.
3. On the handheld, in Desktop Mode, open `acnh-app`. *Welcome*: **Pull from a hub on this network**. The hubs found
   on the home network are listed; pick the tablet, or **Enter address** for one on the tailnet (its address and
   port). The handheld shows "Check that the hub shows <six digits>": when the hub shows the same digits, choose
   **Codes match** on the handheld and answer `y` on the hub (or **Codes match** on a launcher hub's Fleet page);
   otherwise **Back**. Nothing is typed. "Getting the player and the game from the hub"
   follows; it resumes where it stopped if cut. The game lands in `~/.local/share/acnh-universal/install/game/`.
4. *Save sync* and *Device* as on the tablet (profile **AMD handheld**: full screen, 1280x800, 30 FPS); **Add to
   Steam** from Desktop Mode with Steam closed.
5. Play from Steam in Game Mode.

Or, with a copy of the game folder on the handheld, choose **Choose a local game folder** and prepare as on the
tablet.

## The RTX 3090 Ti desktop (Windows, a hub)

Where the build comes from: the desktop prepares it from your game folder.

1. A satellite builds the launcher here (see above).
2. Open `acnh-app.exe`. First run: **Choose a local game folder**, walk to it (**Parent folder** at the top of a drive
   lists the drives), **Use this folder**. When Prepare ends, the game is in
   `%LOCALAPPDATA%\Programs\ACNH-Universal\`, one folder with `acnh-app.exe`, the player and `game\` side by side, no
   installer. Move or delete it as one unit; the saves are not in it.
3. *Save sync*: Nextcloud, Google Drive or Dropbox; see [Save sync](#save-sync).
4. *Device*: the profile is **Desktop** (the game's own settings). Windows has no **Add to Steam** step.
5. From then on open `%LOCALAPPDATA%\Programs\ACNH-Universal\acnh-app.exe`. Continue's **Play** syncs and starts the
   game with a controller.

## The Mac

Where the build comes from: the Mac prepares `ACNH-Universal.app` with the game inside and puts it, zipped, in your
Dropbox at `Dropbox/_transfers/ACNH-Universal/mac/ACNH-Universal-<version>.zip`.

1. A satellite builds the launcher here and prepares the app: the launcher's first run (**Choose a local game
   folder**) makes the Mac app only, as does `acnh-universal build --game <folder> --target mac`. The **Prepare** and
   **Update** buttons on Continue make the iPhone build as well, which needs Xcode with its iPhone SDK. The Dropbox
   folder `_transfers/ACNH-Universal/` must exist first; another Dropbox location is set with the `dropbox` key in
   `launcher.ini`.
2. Unzip it, move the app out of Dropbox (to Applications) and open it as `docs/MAC.md` says: the first open is checked
   by Gatekeeper (*Open Anyway* in *Privacy & Security*) and can take several minutes with no window.
3. The app holds the game, so it skips first run and opens on Continue. Set up save sync in **Settings** with
   **Set up save sync**. If macOS asks whether the launcher may read the save sync sign-in, choose **Always Allow** (`docs/MAC.md`,
   *Signing and save sync*).
4. **Play** syncs and starts the game with a controller.

## The Galaxy Tab S12 and the Pixel Fold

Where the build comes from: the Strix Halo tablet prepares the Android game and builds the app, `acnh.apk`, and puts
both in your Dropbox. The tablet or phone downloads the game into the app.

1. On the Strix Halo tablet a satellite runs `acnh-universal build --game <folder> --target android`. It needs the
   Android SDK and NDK, a JDK and the Rust Android target on the hub. It puts `acnh.apk`, the game library and the
   prepared game, with `manifest.json` written last, into `Dropbox/Apps/save-relay/acnh-universal-game/android/`
   (another location: the `relay_app_folder` key in `launcher.ini`). The `Apps/save-relay` folder appears once
   save-relay's Dropbox app has been used with that account; the build stops with a message naming it if it is not
   there. The Dropbox client uploads the files.
2. On the device, open the Dropbox app, go to `Apps/save-relay/acnh-universal-game/android/` and open `acnh.apk`.
   Android asks once to allow installs from Dropbox; allow it, then **Install**. Every build is signed with the same
   key, so a new `acnh.apk` installs over the old one and keeps the island.
3. Open **ACNH Universal**. The first screen offers:
   - **Download the game from Dropbox**: sign in to Dropbox in the browser and allow access, then come back. The
     download (about 12 GB) runs in the background with a notification, waits for Wi-Fi, and picks up where it
     stopped. Signing in for the download also turns save sync on. **Play the downloaded game** appears when it is
     done.
   - **Pull the game from a paired hub**: finds a hub on the home network (or **Enter address manually...**), shows
     six digits to compare with the hub's (**Codes match** here and on the hub), and pulls the game into the app. The hub must serve the Android game (`acnh-universal hub
     serve ... --prepared <folder>`, with `libacnh_game.so`, `romfs.pak` and `spirv.pak` at the top of `<folder>`, as
     in the Dropbox folder); this has not been tried on these two devices.
   - **Choose the game folder**: a prepared game copied to the device by USB or a memory card. The app asks once for
     access to all files, copies the game into its private storage, then offers to delete the copy.
   The app never prepares the game itself: a folder with only `exefs/` and `romfs/` is refused.
4. Once the game is in, opening the app goes straight into the game. Long-press the icon and choose **Change game
   folder** to come back to the first screen: while the game runs, this closes it first (your island is saved, as
   when the app is closed) and then shows the first screen, where a new download waits.

## Save sync

One island, kept in your own cloud account and pulled before each game and pushed after it, so the same island loads
on every device. The whole `user/device_save/` folder is synced; backups and settings are not.

- **On a computer** (first run's save sync step, or **Settings** later): choose **Nextcloud** (server address, user
  name and an app password made in Nextcloud's security settings), **Google Drive** or **Dropbox** (the launcher
  opens the browser to sign in, or shows a web address and a code to enter on a phone; the page goes on by itself).
  **Skip** plays without sync. **Settings** shows the account, **Sign in again** and **Turn off save sync** (press
  twice).
- **On Android**: **Set up save sync (Dropbox)** on the first screen, or the Dropbox sign-in for the download, which
  turns it on too. The first game start offers it once.
- **When it cannot sync**, the launcher says so and does not start the game on a stale island: **Retry** when the
  cloud cannot be reached; when both islands changed it shows both cards and you keep one; when another device still
  has the island open, **Play anyway** is there.

The sign-in lives in the device's own credential store (on Android, in the app's private storage), never in the game
folder or this repository.

## Known gaps today

Found while writing this page; each is how the code behaves at the time of writing:

- The launcher's own hub (Fleet page) serves the player but not the prepared game, so a device that pulls from it must
  still prepare the game itself; the command line's `hub serve --prepared` serves the game (above).
- On the Strix Halo tablet, Continue's **Prepare** and **Update** prepare for Linux and then Android; the Android step
  stops with "the delivery folder is not set", because the launcher sets a delivery folder only on the Mac. The Linux
  build is made first and stays. Use the command line for Android.
- Android's screens and the Dropbox page still say "ACNH Recomp" in places (#785).
