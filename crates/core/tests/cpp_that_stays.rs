//! Architectural guard test verifying that remaining C++ sources under `runtime/src/` match the documented `SPEC.md` M13 boundary (`#775`).
// SPEC.md M13 and issue #775: the C++ in `runtime/src` that stays for 1.0 is the owner's ruling
// of 2026-12-04 on #352, listed file by file in `docs/code-map.md` ("C++ that stays (SPEC M13)").
// These tests keep that list and the tree in step: a new top-level C++ file in `runtime/src`
// needs a row and a category, and a row for a deleted file goes with it. They read only the
// repository's own files (no game bytes, M14).
use std::fs;
use std::path::{Path, PathBuf};

const HEADING: &str = "### C++ that stays (SPEC M13)";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    fs::read_to_string(repo().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The section of the code map under [`HEADING`], up to the next `##` heading.
fn stays_section(map: &str) -> &str {
    let start = map
        .find(HEADING)
        .expect("docs/code-map.md has no \"C++ that stays (SPEC M13)\" section");
    let body = &map[start + HEADING.len()..];
    let end = body.find("\n## ").unwrap_or(body.len());
    &body[..end]
}

/// A top-level C++ or Objective-C++ source of the runtime outside the renderer (`vk_*`).
fn counts(name: &str) -> bool {
    (name.ends_with(".cpp") || name.ends_with(".mm")) && !name.starts_with("vk_")
}

/// The top-level `.cpp`/`.mm` files in `runtime/src`, renderer files (`vk_*`) left out.
fn runtime_cpp() -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(repo().join("runtime/src"))
        .expect("runtime/src")
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| counts(name))
        .collect();
    names.sort();
    names
}

/// Every backticked bare file name (`name.cpp` or `name.mm`, no folder) in `text`.
fn named_files(text: &str) -> Vec<String> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .filter(|token| {
            let stem = token.trim_end_matches(".cpp").trim_end_matches(".mm");
            !token.contains('/') && !stem.is_empty() && stem.len() < token.len()
        })
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_runtime_cpp_file_has_a_row() {
    let map = read("docs/code-map.md");
    let named = named_files(stays_section(&map));
    let files = runtime_cpp();
    assert!(!files.is_empty(), "no C++ found in runtime/src");
    let missing: Vec<&String> = files.iter().filter(|f| !named.contains(f)).collect();
    assert!(
        missing.is_empty(),
        "runtime/src files with no row in docs/code-map.md's \"C++ that stays\" (give each a #352 \
         category, or port it): {missing:?}"
    );
}

#[test]
fn every_row_names_a_file_that_exists() {
    let map = read("docs/code-map.md");
    let gone: Vec<String> = named_files(stays_section(&map))
        .into_iter()
        .filter(|name| !repo().join("runtime/src").join(name).is_file())
        .collect();
    assert!(
        gone.is_empty(),
        "docs/code-map.md's \"C++ that stays\" names files runtime/src no longer has: {gone:?}"
    );
}

#[test]
fn spec_m13_carries_the_ruling_and_points_at_the_list() {
    let spec = read("SPEC.md");
    let m13 = spec
        .lines()
        .find(|line| line.starts_with("| M13 |"))
        .expect("SPEC.md has no M13 row");
    for needed in [
        "#352",
        "2026-12-04",
        "M13 is settled by this list.",
        "C++ that stays (SPEC M13)",
    ] {
        assert!(m13.contains(needed), "SPEC.md M13 does not say {needed:?}");
    }
}

#[test]
fn the_list_helpers_read_names_as_the_code_map_writes_them() {
    let row = "| Saves | `save_lock.cpp` 89, `appgame_ios.mm` 773, `nvn/nvn_aspect.cpp`, \
               `vk_gen.cpp`, 45 `.cpp`/`.mm` files, `game_root.h` |";
    assert_eq!(
        named_files(row),
        ["save_lock.cpp", "appgame_ios.mm", "vk_gen.cpp"]
    );
    assert!(counts("nookkit.cpp") && counts("appgame_ios.mm"));
    assert!(!counts("vk_gen.cpp") && !counts("game_root.h"));
    let map = "# t\n### C++ that stays (SPEC M13)\n\n| a | `x.cpp` |\n\n## Faces\n| `y.cpp` |\n";
    assert_eq!(named_files(stays_section(map)), ["x.cpp"]);
}
