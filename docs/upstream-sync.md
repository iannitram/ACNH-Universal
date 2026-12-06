# Upstream sync log

This page records each time I merge upstream's `main` (Nycolazs/ACNHRecomp, the `upstream` remote, fetch only) into
our `main`, so I can see how far we are behind and what each sync brought in.

To add a line, merge `upstream/main`, then add a row below with the date of the merge, the newest upstream commit
that came with it, our merge commit, the PR, and a short note.

| Date of merge | Upstream's newest commit merged | Our merge commit | PR | Note |
| --- | --- | --- | --- | --- |
| 2026-11-23 | `cb83646` (2026-11-23) | `860ee4a` | #246 | 148 upstream commits (129 not merges), from 2026-11-05; closes #145 |
| 2026-12-02 | `d614b8d` (2026-12-01) | `1802ab78` | #509 | 212 upstream commits (194 not merges), from `cb83646`; closes #461; the 70 fixes ported by hand are #496 |

Nothing is waiting: on 2026-12-06 `upstream/main` was still at `d614b8d`, so `main` was 0 commits behind.

## Fixes offered upstream

The record is [`app/src/vm/offered_fixes.txt`](../app/src/vm/offered_fixes.txt); its header has the format, and About
shows it. None are offered yet. The candidates are #236, #251, #253 and #255, and each needs my word before it is
offered (R36).

## Keeping up

[`tools/upstream_behind.sh`](../tools/upstream_behind.sh) says how far behind we are: it counts the upstream commits
not yet in our `main` and prints the oldest one. It does not fetch, so I fetch `upstream` first.

The sync stays by hand, and this log is the evidence (my ruling, 2026-12-02, on #440: "By hand, log is evidence").
No workflow fails when `main` falls behind: `tools/upstream_behind.sh` only reports.
