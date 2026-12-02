# Plan for #370: owning issue for every SPEC acceptance line

This plan maps every bullet in issue #370 to an owning issue and the exact "Done when" text needed for `SPEC.md` M1–M18.

Since #370 was opened, several issues were already amended on 2026-11-26 (`#67`, `#68`, `#71`, `#83`, `#84`) and three new issues were split out (`#439` for `10.03: cut 1.0`, `#440` for `10.04: M8` — now closed, and `#441` for `10.05: M12`). The table below records the live owner for each line and the exact "Done when" sentence.

## Acceptance owners

| Must | Missing evidence | Owning issue | Exact sentence to add to "Done when" |
|---|---|---|---|
| M1 (1/3) | Real build on the Windows desktop | `#71` (open; amended 2026-11-26) | On the Windows desktop, a real hub build of the version I have, made by Prepare and recorded here (M1). |
| M1 (2/3) | All four versions (3.0.2, 3.0.3, 2.0.7, 1.0.0) built at least once | `#67` (open; amended 2026-11-26) | All four versions (3.0.2, 3.0.3, 2.0.7, 1.0.0) built at least once on this hub (M1). |
| M1 (3/3) | Refusal message for another version on a device | `#67` (open; amended 2026-11-26) | A build of any other version is refused with the plain message naming the four (M1). |
| M7 | Island intact after an update, on one device | `#83` (open; amended 2026-11-26) | The island is still intact after an update (the backup listed), checked on one device (M7). |
| M8 | Sync log and a link for each fix offered upstream (manual vs workflow) | `#440` (closed; `docs/upstream-sync.md` merged; `#461` open for current sync) | The sync log exists and has the last sync; either a workflow keeps `main` within a day of upstream or I have ruled it by hand; each fix offered upstream has a link in the record and on About, or the record says none is offered yet (M8). |
| M9 | Named 1.0 Adreno Android device | `#82` (open) + Owner question | Record the named 1.0 Adreno device on this issue (or update M9 after the owner's ruling) and complete a controller session on the island with no crash (M9). |
| M10 | Forced conflict showing both cards on each handheld, and one press starting the game from Game Mode | `#68`, `#84` (open; amended 2026-11-26) | A forced sync conflict shows both islands as two cards and keeps the one I pick, and from Game Mode one press of A starts the game (M10). |
| M12 | `playlog.jsonl` template/writer and JKSV import doc | `#441` (open; blocks `#69`) | A fresh clone can write a `playlog.jsonl` line from the template, a test checks its shape, and the doc walks a JKSV backup into a saves folder; `#69` links both (M12). |
| M13 | Audit of which `tools/*.py` are on the build path | `#335`, `#456`, `#498` (open) | No stage of Prepare, Android build (`tools/build_android.sh`), or release licences (`tools/release_licences.sh`) runs Python, and `git ls-files launcher tools/*.py recomp` holds no shipped build source (M13). |
| M14 | Release file-list check run on a real release | `#439` (open) | The release run is green on all three OSes with the M14 file-list check passing on its output (M14). |
| M16 | Each fan-mod switch (pt-BR and SpeedFix) turned on and off at Prepare on a hub | `#67` (open; amended 2026-11-26; `#264` open for Pixel Fold and iPad SpeedFix) | Each fan-mod switch (pt-BR and SpeedFix) turned on at a Prepare and off again, with the result recorded (M16). |
| M17 | Captures at 6:5, 3:2, 16:9 and 16:10 on devices, and a live resize | `#84` (open; amended 2026-11-26) | Captures at 6:5, 3:2, 16:9 and 16:10 on devices and a live resize (a fold or a window drag) are attached or described in numbers only, with no game footage kept in the repo (M17). |
| M18 | Move the contained folder and launch again | `#67`, `#68`, `#71` (open; amended 2026-11-26) | Move the whole folder and launch again, and it still starts and keeps the island (M18). |
| 1.0 gate (1/2) | Make 1.0 wait for `#69` (M12) and `#84` (M10, M17) | `#439` (open) | Blocked by `#69` and `#84` in addition to the other 1.0 issues. |
| 1.0 gate (2/2) | Issue for cutting 1.0 (tag, release run, changelog entry, `PIPELINE.md` stage) | `#439` (open; see reference draft below) | The tag exists; the release run is green on all three OSes with the M14 file-list check passing on its output; the changelog entry and the `PIPELINE.md` stage are merged; a note on this issue says each SPEC Must (M1 to M18) has its evidence (M14). |

## Reference draft: `10.03: cut 1.0`

`#439` is already open on GitHub for `10.03: cut 1.0`. The full draft below matches the repo's issue style and lists the 1.0 blockers from `ROADMAP.md` (including `#69` and `#84`).

```markdown
10.03: cut 1.0: the tag, the release run, the changelog entry and the pipeline stage

## What
Cut 1.0 once every 1.0 issue is done:
1. Tag `v1.0.0` on the commit that sets the workspace version in `Cargo.toml` to `1.0.0` and passes every SPEC acceptance line.
2. Run `release.yml` (`workflow_dispatch` or on the tag) across Linux, Windows and macOS, and verify the release file list against M14 (no game file, key, firmware, save, `gen/` or shader).
3. Add the 1.0 entry to `CHANGELOG.fork.md`.
4. Update `PIPELINE.md` to the release stage, and mark 1.0 cut in `ROADMAP.md` and `SPEC.md`.

Where: `Cargo.toml`, `.github/workflows/release.yml`, `CHANGELOG.fork.md`, `PIPELINE.md`, `ROADMAP.md`, `SPEC.md`
Size: Medium
Blocked by: #67, #68, #69, #71, #73, #74, #75, #76, #77, #78, #82, #83, #84, #121, #124, #231, #264, #330, #335, #339, #347, #348, #352, #354, #358, #363, #366, #398, #399, #431, #432, #433, #441, #456, #457, #458, #461, #466, #468, #469, #471, #472, #476, #477, #483, #492, #493, #494, #495, #496, #498, #500, #501, #502, #503, #504, #505, #506, #507, #516, #517, #518, #519, #520, #521, #522, #529, #531, #532, #533, #535, #536, #537, #539, #541, #542
Done when: The `v1.0.0` tag exists; the `release.yml` run is green on all three OSes with the M14 file-list check passing on its output; the `CHANGELOG.fork.md` entry and `PIPELINE.md` stage update are merged; a comment on this issue confirms every SPEC Must (M1 to M18) has its evidence. (M14)

## Notes
Needs the owner's word before tagging. No game file, key, save, recompiled code or shader belongs in this issue or its PR (M14).
```

Note: On GitHub, `#439`'s current `Blocked by` list is `#67, #68, #69, #71, #73, #74, #75, #76, #77, #78, #82, #83, #84, #121, #124, #335, #329, #324, #440, #441` (where `#324`, `#329`, and `#440` are now closed).

## Owner questions

1. **M9 Adreno device:** Which Adreno Android device is the 1.0 device, or should M9 change (for example, to the Mali Pixel Fold, which already has device runs)?
2. **M1 all four versions:** Do you have dumps for all four versions (3.0.2, 3.0.3, 2.0.7, 1.0.0) to build on `#67` (Strix Halo tablet), or should some versions be checked on `#71` (Windows) or `#73` (Mac) or trimmed from 1.0?
3. **M10 forced conflict on each handheld:** `#68` (AMD handheld) and `#84` (design pass) own the forced-conflict and one-press Game Mode check. Should `#67` (Strix Halo tablet) also run the forced-conflict check so both handhelds are tested?
4. **M17 aspect captures:** Should `#84` require hardware captures on all four aspect ratios (6:5 Pixel Fold, 3:2 iPad mini, 16:9 1080p projector, 16:10 ROG Flow Z13), or do simulated window captures count where a physical screen is not on hand?
5. **M16 fan-mod switches:** Is testing pt-BR and SpeedFix on/off at Prepare on `#67` (Strix Halo tablet) enough, or should `#71` (Windows) or `#73` (Mac) also record a toggle?
