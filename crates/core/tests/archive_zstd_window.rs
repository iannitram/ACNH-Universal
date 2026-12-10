//! Integration tests for pure-Rust `zstd` archive extraction across large window sizes (`acnh_core::archive`).
use std::fs;

use acnh_core::archive::{extract, Kind};

const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

fn raw_block(out: &mut Vec<u8>, data: &[u8], last: bool) {
    let header = u32::from(last) | ((data.len() as u32) << 3);
    out.extend_from_slice(&header.to_le_bytes()[..3]);
    out.extend_from_slice(data);
}

/// A minimal zstd frame with raw blocks and an explicit window descriptor, so a test can declare
/// a window far larger than the payload without a compressor or an external `zstd` binary.
fn zstd_frame(window_descriptor: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&ZSTD_MAGIC);
    // Frame_Header_Descriptor: no checksum, no dictionary, not single-segment, no content size.
    out.push(0x00);
    out.push(window_descriptor);
    const CHUNK: usize = 128 * 1024;
    let mut chunks = payload.chunks(CHUNK).peekable();
    if payload.is_empty() {
        raw_block(&mut out, &[], true);
    } else {
        while let Some(chunk) = chunks.next() {
            raw_block(&mut out, chunk, chunks.peek().is_none());
        }
    }
    out
}

fn tar_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut b = tar::Builder::new(Vec::new());
    for (name, data) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, name, *data).unwrap();
    }
    b.into_inner().unwrap()
}

#[test]
fn tar_zst_with_a_2gib_window_unpacks() {
    let raw = tar_bytes(&[
        ("top/a.txt", b"alpha"),
        ("top/d/b.txt", b"beta"),
        ("top/empty", b""),
    ]);
    // Window_Descriptor 0xA8: exponent 21, mantissa 0, so window = 2^31, the `--long=31` window.
    let zst = zstd_frame(0xA8, &raw);
    let dir = tempfile::tempdir().unwrap();
    let ar = dir.path().join("llvm.tar.zst");
    fs::write(&ar, zst).unwrap();
    let out = dir.path().join("out");
    extract(Kind::of("llvm.tar.zst"), &ar, &out, true).unwrap();
    assert_eq!(fs::read(out.join("a.txt")).unwrap(), b"alpha");
    assert_eq!(fs::read(out.join("d/b.txt")).unwrap(), b"beta");
    assert_eq!(fs::read(out.join("empty")).unwrap(), b"");
}

#[test]
fn tar_zst_with_a_2_to_the_32_window_is_refused() {
    let raw = tar_bytes(&[("top/a.txt", b"alpha")]);
    // Window_Descriptor 0xB0: exponent 22, mantissa 0, so window = 2^32, past the 2 GiB limit.
    let zst = zstd_frame(0xB0, &raw);
    let dir = tempfile::tempdir().unwrap();
    let ar = dir.path().join("big.tar.zst");
    fs::write(&ar, zst).unwrap();
    let out = dir.path().join("out");
    assert!(extract(Kind::of("big.tar.zst"), &ar, &out, true).is_err());
    assert!(!out.join("a.txt").exists());
}

#[test]
fn tar_zst_with_a_normal_window_still_unpacks() {
    let raw = tar_bytes(&[("top/f.txt", b"ok")]);
    // Window_Descriptor 0x50: exponent 10, mantissa 0, so window = 2^20.
    let zst = zstd_frame(0x50, &raw);
    let dir = tempfile::tempdir().unwrap();
    let ar = dir.path().join("small.tar.zst");
    fs::write(&ar, zst).unwrap();
    let out = dir.path().join("out");
    extract(Kind::of("small.tar.zst"), &ar, &out, true).unwrap();
    assert_eq!(fs::read(out.join("f.txt")).unwrap(), b"ok");
}
