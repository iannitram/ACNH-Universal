Stage: Prototype / Beta
Since: 2026-12-07
Kind: standalone project (originally derived from Nycolazs/ACNHRecomp under MIT; ACNH Universal now owns README.md, docs, and the full codebase directly without upstream-sync freezes)
Spec: SPEC.md (ours, approved 2026-11-02; M5 widened and approved again 2026-11-17; M4 and the Dropbox exception changed and approved again 2026-11-18; M18 added and approved 2026-11-18; the in-app download (M18, M4, Dropbox exception) approved again 2026-11-23; the hub serving its prepared game to paired PCs (M11, M18, Won'ts) approved 2026-12-01)   Roadmap: ROADMAP.md (ours)   Architecture tour: docs/ARCHITECTURE_TOUR.md   Code map: docs/code-map.md
Platforms: linux (SteamOS: AMD handheld, Strix Halo tablet), windows (RTX 3090 Ti desktop), mac, android; ios (iPhone, iPad — after 1.0)
Peers reviewed: 2026-12-02 (the list is `PEERS.md`; the scan ran 2026-12-02 with 3 peers active: LASRecomp, nvn-native-android and the Rafacasari fork; findings filed as #594-#600)
Notes: 1.0 cut by owner ruling 2026-12-07 ("Once the current build is on Windows, update the repo as 1.0. We're in beta test phase."; #439): the workspace version is 1.0.0, and every 1.0 device runs a build from `main` at `8dd6b95d`. Owner beta testing is in progress: #67, #68, #69, #71, #82, #83, #347, #477 and #483 (`owner-beta`). The `v1.0.0` tag and the first `release.yml` run follow the cut PR. Bugs and post-1.0 cleanup/documentation passes run through GitHub Issues and PRs against `main`. Agent rules: AGENTS.fork.md; our history: CHANGELOG.fork.md.

Stages: Proposal -> Spec -> Roadmap -> Dev Loop -> Prototype / Beta.
What each stage means and who moves a project: `PIPELINE.md` in the pipeline repo (private).
The Project Manager updates this file when the stage changes and adds a CHANGELOG line.
