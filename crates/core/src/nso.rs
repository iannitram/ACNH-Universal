//! Minimal Switch `NSO0` header reader for `exefs/main` build-ID fingerprinting (`SPEC.md` M1).
//!
//! Reads at most [`HEADER_LEN`] (`0x60`) bytes from disk so game code is never loaded, copied, or
//! logged during folder verification:
//!
//! ```text
//! Offset  Size  Field
//! 0x00    0x04  Magic "NSO0" (0x4E 0x53 0x4F 0x30)
//! 0x04    0x3C  Version, flags, and .text / .rodata / .data segment descriptors
//! 0x40    0x20  32-byte GNU build-id / ModuleId (first 16 bytes -> 32 uppercase hex digits)
//! ```

use crate::error::{Error, Result};
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// The header bytes `build_id` needs: 0x60.
pub const HEADER_LEN: usize = 0x60;

/// The build id from an NSO header: the 16 bytes at 0x40..0x50 as 32 uppercase hex digits.
/// Fewer than `HEADER_LEN` bytes is `Error::NotAcnh("exefs/main is too short to be a Switch
/// executable")`; a first four bytes other than `NSO0` is `Error::NotAcnh("exefs/main is not
/// a Switch executable (NSO)")`.
pub fn build_id(header: &[u8]) -> Result<String> {
    if header.len() < HEADER_LEN {
        return Err(Error::NotAcnh(
            "exefs/main is too short to be a Switch executable".into(),
        ));
    }
    if &header[..4] != b"NSO0" {
        return Err(Error::NotAcnh(
            "exefs/main is not a Switch executable (NSO)".into(),
        ));
    }

    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut build_id = String::with_capacity(32);
    for &byte in &header[0x40..0x50] {
        build_id.push(HEX[(byte >> 4) as usize] as char);
        build_id.push(HEX[(byte & 0x0F) as usize] as char);
    }
    Ok(build_id)
}

/// `build_id` of the file at `path`, reading at most `HEADER_LEN` bytes. A file that cannot be
/// opened is `Error::Io`.
pub fn read_build_id(path: &Path) -> Result<String> {
    let mut header = Vec::with_capacity(HEADER_LEN);
    File::open(path)?
        .take(HEADER_LEN as u64)
        .read_to_end(&mut header)?;
    build_id(&header)
}
