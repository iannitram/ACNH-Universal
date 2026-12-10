//! Build-time source fingerprinter for `acnh-recomp`.
//!
//! # Purpose & Why It Exists
//! Because static recompilation translates Switch AArch64 binaries ahead of time into C++ files
//! cached inside the user's prepared game folder (`gen/`), any bugfix or semantic change inside
//! `crates/recomp/src/` invalidates previously generated C++ sources.
//!
//! At compile time, this script walks `src/` deterministically (sorted relative POSIX paths, `\r`
//! stripped so Windows CRLF and Unix LF checkouts produce identical digests) and exports the
//! resulting SHA-256 hex digest as `ACNH_RECOMP_FINGERPRINT` (`acnh_recomp::EMITTER_FINGERPRINT`).
//! `acnh_core::prepare` compares that constant against the manifest recorded alongside `gen/` to
//! decide whether a user's game folder needs to be re-emitted.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Recursively collects all regular file paths under `dir` into `out`.
///
/// Sorting is performed by the caller after traversal so filesystem directory-entry ordering
/// differences across ext4, APFS, and NTFS never affect the computed digest.
fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// Computes `ACNH_RECOMP_FINGERPRINT` over every file in `crates/recomp/src/` and registers Cargo
/// rebuild triggers on `src` and `Cargo.toml`.
fn main() {
    let root = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("Cargo always sets CARGO_MANIFEST_DIR"),
    );
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");

    let mut files = Vec::new();
    walk(&root.join("src"), &mut files);
    files.sort();

    let mut hasher = Sha256::new();
    for path in files {
        let rel = path.strip_prefix(&root).unwrap_or(&path);
        // Normalize CRLF -> LF so checkouts on Windows and Unix compute the exact same hash.
        let bytes = std::fs::read(&path).unwrap_or_default();
        let text: Vec<u8> = bytes.into_iter().filter(|b| *b != b'\r').collect();
        hasher.update(rel.to_string_lossy().replace('\\', "/").as_bytes());
        hasher.update(b"\0");
        hasher.update(&text);
        hasher.update(b"\0");
    }

    let hex: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    println!("cargo:rustc-env=ACNH_RECOMP_FINGERPRINT={hex}");
}
