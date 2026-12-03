# The M12 play log

M12 is the long play run on the AMD handheld (SPEC.md). The evidence is `playlog.jsonl`: one
JSON line per part, with the part (a, b, c or d), the in-game day, the place and the result.
Every line of a good run says `"ok"`. The template in `docs/playlog.template.jsonl` shows the
shape.

## Writing a line

The CLI appends a line. It never rewrites the ones before it.

```sh
acnh-universal playlog --part b --day 2 --place "Nook's Cranny (buy)" --result ok --fps 30
```

`--out` picks another file. Without it the line goes to `playlog.jsonl` in the current folder.
The file is made when it is missing. `--note` is free text; it is empty when left out. `--fps`
is a number, or `null` when left out.

Each line is one JSON object with these keys, in this order: `time`, `part`, `day`, `place`,
`result`, `fps`, `note`. `time` is the computer's UTC clock as RFC 3339, to the second.

The command refuses a part outside a-d, a day that is not a whole number from 0 to 99, an empty
place, and a result other than `ok` or `fail`. It exits 2 with a message on stderr and writes
nothing.

Put the numbers in issue #69, as numbers and words only. Never attach a save, a game file or a
log that holds game data (M14).

## Importing a JKSV backup

JKSV keeps its backups on the Switch's SD card as `JKSV/<game title>/<backup folder or .zip>`.
Copy the whole `JKSV` folder to a USB drive or SD card, then plug that into the handheld.

On the Saves page, the runtime looks at the mounted volumes. It reads
`JKSV/<folder>`, where the folder name contains "animal crossing" or the game's title ID
`01006f8002326000`. Inside each such folder it offers the newest backup: a save folder or a
`.zip` holding one, chosen by the time `main.dat` or the zip was last written. It does the same
for Checkpoint saves, in the folders under `switch/Checkpoint/saves` whose names start with
`0x01006f8002326000`.

The volumes are found like this:

- **Windows:** the drive letters `D:` through `Z:`.
- **macOS:** every folder under `/Volumes`.
- **Linux:** the folders under `/media/$USER` and `/run/media/$USER`, plus the folders under
  `/media` and `/mnt` that are not already named after the user.

Found backups appear on the Saves page under "Saves found on this computer" (on a phone or
tablet, "Saves found on this device"). Each has an "Import save…" button. The same button
above the list opens a folder picker, so a save folder can also be chosen by hand; a `.zip` is
only offered from the found list.

The settings screen opens with F1, or by pressing Minus and Plus together. On Android and
iOS a gear button opens it too.

Choosing Import asks first: "Importing replaces your current island. A backup is made first."
After you say yes, the runtime checks the folder or zip, then copies it to a staging folder. It
checks that the copy is a readable ACNH save. If there is a current island, it backs that up
first under the runtime's backups; a backup that fails stops the import. Then it swaps the
imported save in. The running game must not save over the new island, so the screen only offers
to quit after an import. The message says "Save imported. Restart the game to load it." An
import of the current save itself is refused as "this is the current save."

## Stepping a day

`NX_TIME_OFFSET=<seconds>` moves the game's clock that many seconds from the computer's clock.
A day is 86400 seconds, so `n` days ahead (0 is today) is:

```sh
NX_TIME_OFFSET=$((86400 * n)) acnh-universal play
```

The runtime reads this variable in `game_clock_apply_config`, through `env_override`. The value
is not also a config-file switch: `config_is_env_from_config` only names variables the runtime
set from `config.ini`, and `NX_TIME_OFFSET` is not one of them. So the environment always wins
for this variable.

The config file has its own time-travel settings. With `game.time_travel_enabled=0` and
`game.time_travel_offset=<seconds>`, the runtime uses that offset when `NX_TIME_OFFSET` is not
set. `game.clock_speed` can also make the clock run faster or stand still.

The settings screen has the same thing as a custom date and time. On the Game page, turn off
"Real-time sync", then set "Game date (day / month / year)" and "Game time (hour / minute)". It
keeps them as an offset from the computer's clock, so the island goes on ticking from the time
you set.

Issue #69 should link this page and the template.
