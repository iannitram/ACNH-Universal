# Rules for agents and contributors in this repo

**ACNH Universal** originally started from a copy of `Nycolazs/ACNHRecomp` (MIT) and is now maintained as a standalone multi-platform Rust + C++ project (`v1.0.0+`). **We own the entire repository** — including `README.md`, `docs/`, the Rust workspace (`crates/`, `app/`), and the retained C++/Java runtime and renderer (`runtime/`, `games/acnh/`, `android/`, `ios/`). The old daily upstream-sync freeze rule is retired; attribution to upstream and peer projects stays intact in `LICENSE`, `NOTICE`, `PEERS.md`, and `README.md`.

1. **Find the stage** in `PIPELINE.md`. The spec is `SPEC.md`, the plan `ROADMAP.md`, the architectural overview `docs/ARCHITECTURE_TOUR.md`, the file inventory `docs/code-map.md`, the decisions `docs/adr/`, and terminology `GLOSSARY.md`.
2. **Build on `main`.** Open pull requests against `main` from focused topic branches and keep every PR green across `.github/workflows/check.yml`.
3. **Work from an issue.** Take one that is not `in-progress` and not blocked; add `in-progress` before you start. Its body is your brief; if an Easy issue has locked tests, commit the test file first and never edit it.
4. **Your own platform's issues first.** Linux/SteamOS, Windows, macOS, and Android (with iOS post-1.0) all matter: state which machine class you built and verified on.
5. **Document code as a learning tool.** Every Rust module needs a `//!` header explaining its role in the architecture and key invariants; every C++ header/implementation and non-trivial Rust or C++ function should carry clear `///` or Doxygen `/** ... */` comments explaining **what** it does, **why** it exists (including any AArch64, Horizon OS, or NVN quirk it handles), and `# Safety` contracts on `unsafe` / FFI boundaries.
6. **Prove it** (R40): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and the CMake build (`cmake -B build -G Ninja -DNX_GAME=acnh -DNX_TESTS=ON && ninja -C build`, then `ctest`, as `.github/workflows/check.yml` runs) whenever you touch C++, `CMakeLists.txt`, or `runtime/`; include verification output in the PR body.
7. **Label the PR** `by:<machine>` and `model:<model>` when running from a pipeline satellite, and write `Closes #N`.
8. **A failed job** gets a comment on the issue and the issue moves up one size (Easy -> Medium -> Hard).
9. **No game files, ever** (`SPEC.md` M14): nothing from a dump, firmware, keys, recompiled game output (`gen/`), shaders, or proprietary binary analysis in code, comments, tests, logs, issues, or releases. Keep the pre-commit hook `tools/check_no_game_data.sh` installed. No private personal details (home paths, e-mail addresses, or private machine hostnames) in commits or PR text.

**Attribution and peers:** see `PEERS.md` and `NOTICE` at the repo root; reuse peer code only as license and `PEERS.md` rules allow.
