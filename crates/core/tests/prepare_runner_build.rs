// Prepare runner tests: the desktop build and missing tools. Split from prepare_runner.rs.
mod common;

use common::*;

/// Decoy `cargo`, `cmake` and `ninja` in the folder of the CMake Prepare fetched, where the
/// build tools are found first (Ninja's own folder is searched too). They log their arguments; the cargo decoy lays out what a runtime build leaves.
#[cfg(unix)]
#[test]
fn the_desktop_build_builds_the_runtime_and_gives_cmake_its_archive_and_header() {
    use acnh_core::prepare::rust_build;
    use std::os::unix::fs::PermissionsExt;
    let req = request("rust-build-runtime", Os::current());
    let root = req.out.join("src");
    let bin = if cfg!(target_os = "macos") {
        root.join("private/third_party/cmake/CMake.app/Contents/bin")
    } else {
        root.join("private/third_party/cmake/bin")
    };
    std::fs::create_dir_all(&bin).unwrap();
    let log = req.out.join("calls.log");
    let decoy = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\necho \"{name} $*\" >> '{}'\n{body}\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    decoy(
        "cargo",
        r#"while [ $# -gt 0 ]; do [ "$1" = --target-dir ] && t=$2; shift; done
mkdir -p "$t/release/build/acnh-runtime/abc/out/include"
: > "$t/release/libacnh_runtime.a"
: > "$t/release/build/acnh-runtime/abc/out/include/acnh_runtime.h""#,
    );
    decoy("cmake", "exit 0");
    decoy("ninja", "exit 0");

    rust_build(&req, &root, 1).unwrap();

    let calls = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(lines.len(), 3, "{calls}");
    assert!(
        lines[0].starts_with("cargo build -p acnh-runtime --release"),
        "{calls}"
    );
    let target = req.out.join("runtime-target/release");
    assert!(lines[1].starts_with("cmake "), "{calls}");
    assert!(
        lines[1].contains(&format!(
            "-DNX_RUNTIME_ARCHIVE={}",
            target.join("libacnh_runtime.a").display()
        )),
        "{calls}"
    );
    assert!(
        lines[1].contains(&format!(
            "-DNX_RUNTIME_INCLUDE={}",
            target.join("build/acnh-runtime/abc/out/include").display()
        )),
        "{calls}"
    );
    assert!(lines[2].starts_with("ninja "), "{calls}");
}

#[test]
fn a_missing_zstd_or_tar_is_named_with_a_steamos_hint() {
    let base = toolchain_dir("linux-no-zstd");
    let bin = base.join("usr/bin");
    for tool in ["clang", "clang++", "curl", "python3", "cargo"] {
        file(&bin.join(tool));
    }
    let missing = toolchain_with(Os::Linux, &bin, &[]);
    let zstd = find(&missing, "zstd").expect("zstd is named");
    assert!(zstd.warning, "{zstd:?}");
    assert!(zstd.install.contains("pacman -S zstd"), "{zstd:?}");
    let tar = find(&missing, "tar").expect("tar is named");
    assert!(!tar.warning, "{tar:?}");
    assert!(find(&missing, "patchelf").is_some(), "{missing:?}");
}

#[test]
fn windows_names_a_missing_python() {
    let base = toolchain_dir("windows-no-python");
    let missing = toolchain_with(Os::Windows, base.join("empty"), &[]);
    let python = find(&missing, "python").expect("python is named");
    assert!(!python.warning, "{python:?}");
}
