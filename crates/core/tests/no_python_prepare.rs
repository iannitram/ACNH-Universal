//! Architectural guard test confirming `Prepare` invokes zero Python subprocesses and legacy `tools/maxwell/*.py` scripts remain retired (`SPEC.md` M13).
// Locked tests for issue 1.37b-5 (SPEC.md M13): no Prepare stage spawns Python, and the
// maxwell scripts that did are gone. These read the repository's own files (no game bytes,
// M14) and ask the toolchain check what a hub without Python is missing.
use acnh_core::platform::Os;
use acnh_core::prepare::toolchain_with;
use std::fs;
use std::path::{Path, PathBuf};

/// The scripts the owner ruling (2026-12-02) deletes, and the C helper only `yaz0.py` loaded.
const GONE: [&str; 7] = [
    "tools/maxwell/containers.py",
    "tools/maxwell/exefs_shaders.py",
    "tools/maxwell/model_shaders.py",
    "tools/maxwell/yaz0.py",
    "tools/maxwell/yaz0_fast.c",
    "tools/maxwell/apply_patch.py",
    "tools/maxwell/bntx.py",
];
/// Their file names, as a source file or the code map would name them.
const NAMES: [&str; 7] = [
    "containers.py",
    "exefs_shaders.py",
    "model_shaders.py",
    "yaz0.py",
    "yaz0_fast.c",
    "apply_patch.py",
    "bntx.py",
];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// `crates/core/src/shaders.rs` and every file under `crates/core/src/prepare/`.
fn prepare_sources() -> Vec<PathBuf> {
    let mut files = vec![repo().join("crates/core/src/shaders.rs")];
    rust_files(&repo().join("crates/core/src/prepare"), &mut files);
    files.sort();
    files
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("acnh-nopy-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn file(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "synthetic").unwrap();
}

#[test]
fn the_maxwell_python_scripts_are_deleted() {
    for path in GONE {
        assert!(
            !repo().join(path).exists(),
            "{path} is still in the repository"
        );
    }
}

#[test]
fn the_spirv_harness_stays() {
    let harness = repo().join("tools/maxwell/spirv_harness");
    for path in [
        "SpirvHarness.csproj",
        "Program.cs",
        "extract/Containers.cs",
        "extract/Extractor.cs",
        "translator/Ryujinx.Graphics.Shader.csproj",
    ] {
        assert!(harness.join(path).is_file(), "{path} is gone");
    }
}

#[test]
fn prepare_sources_never_name_python() {
    for path in prepare_sources() {
        let text = fs::read_to_string(&path).unwrap().to_lowercase();
        assert!(
            !text.contains("python"),
            "{} still mentions python",
            path.display()
        );
    }
}

#[test]
fn prepare_sources_never_name_a_deleted_script() {
    for path in prepare_sources() {
        let text = fs::read_to_string(&path).unwrap();
        for name in NAMES {
            assert!(
                !text.contains(name),
                "{} still names {name}",
                path.display()
            );
        }
    }
}

#[test]
fn no_crate_names_a_deleted_script_or_spawns_python() {
    let mut files = Vec::new();
    for krate in fs::read_dir(repo().join("crates")).unwrap() {
        let src = krate.unwrap().path().join("src");
        if src.is_dir() {
            rust_files(&src, &mut files);
        }
    }
    assert!(files.len() > 20, "found only {} source files", files.len());
    // `crates/core/src/maxwell/` may say which script a module replaces.
    files.retain(|path| !path.components().any(|part| part.as_os_str() == "maxwell"));
    for path in files {
        let text = fs::read_to_string(&path).unwrap();
        for name in NAMES {
            assert!(
                !text.contains(name),
                "{} still names {name}",
                path.display()
            );
        }
        for spawn in ["Command::new(\"python", "Command::new(&tools.python"] {
            assert!(
                !text.contains(spawn),
                "{} spawns Python: {spawn}",
                path.display()
            );
        }
    }
}

#[test]
fn the_docs_no_longer_list_the_deleted_scripts() {
    for doc in ["docs/code-map.md", "docs/ACNH.md"] {
        let text = fs::read_to_string(repo().join(doc)).unwrap();
        for name in NAMES {
            assert!(!text.contains(name), "{doc} still names {name}");
        }
    }
}

#[test]
fn the_translator_build_runs_no_python() {
    // On Windows the translator project patched its sources with `apply_patch.py` through
    // `python`: a Prepare stage, so it counts.
    let path = repo().join("tools/maxwell/spirv_harness/translator/Ryujinx.Graphics.Shader.csproj");
    let text = fs::read_to_string(path).unwrap().to_lowercase();
    assert!(
        !text.contains("python"),
        "the translator project still runs python"
    );
    assert!(
        !text.contains("apply_patch"),
        "the translator project still names apply_patch"
    );
    // The patches themselves stay: the build still applies them.
    assert!(
        text.contains("patch"),
        "the shader patches are no longer applied"
    );
}

#[test]
fn the_output_guard_no_longer_looks_for_a_deleted_script() {
    // `OutputAllowed` found the repository by `tools/maxwell/containers.py`; it must still
    // find it (so game data never lands in a checkout), by a file that stays.
    let path = repo().join("tools/maxwell/spirv_harness/extract/Extractor.cs");
    let text = fs::read_to_string(path).unwrap();
    assert!(text.contains("OutputAllowed"), "the output guard is gone");
    assert!(
        !text.contains("\"containers.py\""),
        "OutputAllowed still looks for containers.py"
    );
}

#[test]
fn the_script_that_only_ran_bntx_is_deleted() {
    assert!(
        !repo().join("tests/astc_check.py").exists(),
        "tests/astc_check.py runs the deleted bntx.py"
    );
}

#[test]
fn the_toolchain_check_never_asks_for_python() {
    let base = temp("empty");
    for os in [Os::Linux, Os::Mac, Os::Windows] {
        let missing = toolchain_with(os, base.join("none"), &[]);
        assert!(!missing.is_empty(), "{os:?}: an empty PATH lacks tools");
        for piece in &missing {
            let all = format!("{} {} {}", piece.what, piece.message, piece.install).to_lowercase();
            assert!(
                !all.contains("python"),
                "{os:?} still asks for python: {piece:?}"
            );
        }
    }
}

#[test]
fn a_linux_hub_without_python_has_nothing_missing() {
    let base = temp("linux-no-python");
    let bin = base.join("usr/bin");
    for tool in [
        "clang", "clang++", "curl", "cargo", "tar", "zstd", "patchelf", "patch",
    ] {
        file(&bin.join(tool));
    }
    let prefix = base.join("usr");
    file(&prefix.join("include/SDL3/SDL.h"));
    file(&prefix.join("lib/pkgconfig/vpx.pc"));
    file(&prefix.join("lib/pkgconfig/vorbis.pc"));
    assert_eq!(toolchain_with(Os::Linux, &bin, &[]), Vec::new());
}
