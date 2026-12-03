//! Fingerprint of this crate's own source: the build version in the `romfs.pak`, `spirv.pak`
//! and shaders keys, which the workspace version (set by hand, once per release) cannot be.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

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

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    let mut files = Vec::new();
    walk(&root.join("src"), &mut files);
    files.sort();
    let mut hasher = Sha256::new();
    for path in files {
        let rel = path.strip_prefix(&root).unwrap_or(&path);
        // Line ends dropped so a checkout with CRLF fingerprints the same.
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
    println!("cargo:rustc-env=ACNH_CORE_FINGERPRINT={hex}");

    // NX_GAME_ABI as CMakeLists.txt and `prepare::deliver::nx_game_abi` compute it: the first 12
    // hex digits of SHA-1 over the three runtime headers, so the app can check a downloaded
    // game against it (#339).
    let headers = root.join("../../runtime/include/nx");
    let mut text = Vec::new();
    let mut abi = String::from("unknown");
    for name in ["cpu.h", "module.h", "runtime.h"] {
        let path = headers.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        match std::fs::read(&path) {
            Ok(bytes) => text.extend_from_slice(&bytes),
            Err(_) => {
                text.clear();
                break;
            }
        }
    }
    if !text.is_empty() {
        abi = sha1::Sha1::digest(&text)
            .iter()
            .take(6)
            .map(|b| format!("{b:02x}"))
            .collect();
    }
    println!("cargo:rustc-env=ACNH_NX_GAME_ABI={abi}");
}
