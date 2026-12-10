//! Integration checks for `tools/build_libvpx.sh android` and `tools/build_android.sh` (`#777`).
// Issue #777: one script builds libvpx for Android, `tools/build_libvpx.sh android`, into
// `$NX_VPX_DIR/libvpx-android`, and `tools/build_android.sh`'s black-movie warnings name it and the
// folder in use. These read the repository's own scripts and docs (no game bytes, M14).
use std::fs;
use std::path::{Path, PathBuf};

/// The deleted duplicate's name, split so this file does not carry it whole.
const OLD: &str = concat!("build_libvpx", "_android");

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    fs::read_to_string(repo().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// Text files under `dir`, skipping build output and anything outside git's view of the source.
fn text_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if !matches!(
                name.as_str(),
                ".git" | "target" | "private" | "build" | "node_modules"
            ) {
                text_files(&path, out);
            }
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some(
                "sh" | "rs"
                    | "md"
                    | "yml"
                    | "yaml"
                    | "txt"
                    | "cmake"
                    | "env"
                    | "toml"
                    | "py"
                    | "ps1"
            )
        ) {
            out.push(path);
        }
    }
}

#[test]
fn the_duplicate_android_libvpx_script_is_gone() {
    assert!(!repo().join(format!("tools/{OLD}.sh")).exists());
    let mut files = Vec::new();
    for dir in [
        "tools", "docs", "crates", ".github", "android", "runtime", "cmake",
    ] {
        text_files(&repo().join(dir), &mut files);
    }
    for top in [
        "CMakeLists.txt",
        "README.md",
        "ROADMAP.md",
        "SPEC.md",
        "AGENTS.fork.md",
    ] {
        files.push(repo().join(top));
    }
    let named: Vec<_> = files
        .iter()
        .filter(|f| fs::read_to_string(f).is_ok_and(|t| t.contains(OLD)))
        .collect();
    assert!(named.is_empty(), "still named in {named:?}");
}

#[test]
fn build_android_warnings_name_the_one_script_and_the_folder_in_use() {
    let script = read("tools/build_android.sh");
    let warnings: Vec<&str> = script
        .lines()
        .filter(|l| l.contains("WARNING") && l.contains("libvpx"))
        .collect();
    assert_eq!(warnings.len(), 2, "{warnings:#?}");
    for w in warnings {
        assert!(w.contains("tools/build_libvpx.sh android"), "{w}");
        assert!(w.contains("NX_VPX_DIR=$NX_VPX_DIR"), "{w}");
        assert!(w.contains("$VPX"), "{w}");
    }
    // The folder the warnings and CMake use is the one `build_libvpx.sh android` writes to.
    assert!(script.contains("VPX=$NX_VPX_DIR/libvpx-android"));
    assert!(script.contains("tools/build_libvpx.sh android >"));
    let vpx = read("tools/build_libvpx.sh");
    assert!(vpx.contains("work=${NX_VPX_DIR:-$root/private/third_party}"));
    assert!(vpx.contains("out=$work/libvpx-android"));
}

#[test]
fn the_docs_name_the_one_script() {
    let android = read("docs/ANDROID.md");
    assert!(android.contains("`tools/build_libvpx.sh android`"));
    assert!(android.contains("NX_VPX_DIR"));
    let map = read("docs/code-map.md");
    assert!(map.contains("| `tools/build_libvpx.sh` | live |"));
}
