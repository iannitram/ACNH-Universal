//! Compile-time source fingerprint and `NX_GAME_ABI` hash emitter for `acnh-core`.
//!
//! Computes two build-time environment constants consumed via `env!(...)`:
//! - `ACNH_CORE_FINGERPRINT`: SHA-256 over every file under `crates/core/src/` (with `\r` stripped
//!   for Windows/Unix CRLF parity), used to invalidate cached `romfs.pak`, `spirv.pak`, and shader
//!   outputs whenever engine source code changes between tagged releases.
//! - `ACNH_NX_GAME_ABI`: First 12 lowercase hex digits of SHA-1 over `runtime/include/nx/{cpu,module,runtime}.h`,
//!   matching `CMakeLists.txt` and `prepare::deliver::nx_game_abi` so mobile/desktop players reject
//!   incompatible pre-prepared game archives (#339).

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Recursively collects all file paths under `dir` into `out`.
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
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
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
