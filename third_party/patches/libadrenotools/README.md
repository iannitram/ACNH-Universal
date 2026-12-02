# libadrenotools patches

`CMakeLists.txt` fetches [bylaws/libadrenotools](https://github.com/bylaws/libadrenotools) (BSD-2-Clause, Copyright (c)
2021 Billy Laws) at one commit and applies these two patches to it (`tools/apply_adrenotools_patches.cmake`). They are
other people's open pull requests to that project, copied unchanged with their credit (issue #462); the licence text is
`LICENSE.BSD-2-Clause`.

| Patch | Applies in | Source | What it fixes |
|---|---|---|---|
| `0001-hook_impl-check-linkernsbypass_load_status.patch` | libadrenotools | bylaws/libadrenotools#27, Henrik Rydgard | `libhook_impl.so` checks that linkernsbypass loaded before it uses it |
| `0002-linkernsbypass-resolve-on-first-use.patch` | `lib/linkernsbypass` | bylaws/liblinkernsbypass#6, Henrik Rydgard | the linker-internals hack ran from an ELF constructor, so every launch of every app linking it, with or without a custom driver; on Android 17 internal builds it died with SIGILL in libdl (bylaws/libadrenotools#26). It now runs on first use, strips BTI from the right page and stops its scan. |

Why they are here: the upstream has had no commit since 2024-09-10 and its maintainer has not answered
(bylaws/libadrenotools#24).

When bylaws merges both pull requests: bump the `GIT_TAG` in `CMakeLists.txt` to the merged commit, delete this folder
and `tools/apply_adrenotools_patches.cmake`, and update the `PEERS.md` row. If the pin moves and a patch no longer
applies, the configure step stops and says which one (tests/adrenotools_patches_test.sh fails the same way in CI).
