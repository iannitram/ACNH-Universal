//! Prepare's font generation stage: `BFTTF` container codec, controller button glyph synthesis,
//! and atomic font staging inside the private prepared folder.
//!
//! # Nintendo `BFTTF` Binary Container Format
//!
//! Nintendo Switch games wrap standard TrueType (`.ttf`) fonts inside an 8-byte header + 32-bit
//! XOR-obfuscated body (`.bfttf`):
//! - `0x00..0x04`: `MAGIC ^ key` (little-endian `u32`), where `MAGIC` is `0x1802_9A7F` for
//!   standard Switch scalable fonts. XORing word 0 with `MAGIC` recovers the per-file 32-bit `key`.
//! - `0x04..0x08`: `byte_swap32(ttf_len) ^ key`, storing the exact unpadded TrueType byte length
//!   in big-endian byte order prior to XOR obfuscation.
//! - `0x08..`: 4-byte little-endian words of the `.ttf` payload (zero-padded to a 4-byte multiple),
//!   each XORed with `key`.
//!
//! During `Prepare`, [`stage`] produces both:
//! 1. Shared system fallback fonts (`shared.ttf` and `shared_5.ttf` with Private Use Area button
//!    icons injected by [`button_font`]) when a host TrueType font is available.
//! 2. Five controller-specific `ScalableFont.sarc.zs` overrides (`glyphs_xbox`, `glyphs_playstation`,
//!    `glyphs_switch` across `console` and `xbox` A/B layouts) built from the user's own RomFS
//!    `ParkExt.bfttf` and `P_Seurat-B.bfttf` without shipping any Nintendo font data.

pub mod button_font;
mod geometry;
pub mod truetype;

use crate::error::{Error, Result};
use crate::sarc;
use std::fs;
use std::io::Write;
use std::path::Path;

mod controller;
mod variants;

/// Unobfuscated BFTTF signature word (`0x1802_9A7F`) used to recover the per-file 32-bit XOR key.
const MAGIC: u32 = 0x1802_9a7f;
/// Member filename inside `Font/ScalableFont.sarc.zs` holding ACNH's controller/UI icon glyphs.
const EXT_FONT: &str = "ParkExt.bfttf";

fn malformed() -> Error {
    Error::Io("invalid encrypted font container".to_owned())
}

fn read_le_u32(data: &[u8], offset: usize) -> Result<u32> {
    let &[b0, b1, b2, b3] = data.get(offset..offset + 4).ok_or_else(malformed)? else {
        return Err(malformed());
    };
    Ok(u32::from_le_bytes([b0, b1, b2, b3]))
}

/// Decodes a `BFTTF` container and returns the raw TrueType font bytes alongside its 32-bit XOR key.
pub fn decode_bfttf(data: &[u8]) -> Result<(Vec<u8>, u32)> {
    if data.len() < 8 || !(data.len() - 8).is_multiple_of(4) {
        return Err(malformed());
    }
    let key = read_le_u32(data, 0)? ^ MAGIC;
    let size = u32::from_be_bytes((read_le_u32(data, 4)? ^ key).to_le_bytes()) as usize;
    if size > data.len() - 8 {
        return Err(malformed());
    }
    let mut font = Vec::with_capacity(data.len() - 8);
    for chunk in data[8..].as_chunks::<4>().0 {
        let value = u32::from_le_bytes(*chunk) ^ key;
        font.extend_from_slice(&value.to_le_bytes());
    }
    font.truncate(size);
    Ok((font, key))
}

/// Wraps raw TrueType `font` bytes back into a `BFTTF` container using the original 32-bit XOR `key`.
pub fn encode_bfttf(font: &[u8], key: u32) -> Result<Vec<u8>> {
    let size = u32::try_from(font.len()).map_err(|_| malformed())?;
    let padded = font.len().checked_add(3).ok_or_else(malformed)? & !3;
    let mut out = Vec::with_capacity(padded.checked_add(8).ok_or_else(malformed)?);
    out.extend_from_slice(&(MAGIC ^ key).to_le_bytes());
    out.extend_from_slice(&(u32::from_le_bytes(size.to_be_bytes()) ^ key).to_le_bytes());
    for chunk in font.chunks(4) {
        let mut bytes = [0; 4];
        bytes[..chunk.len()].copy_from_slice(chunk);
        out.extend_from_slice(&(u32::from_le_bytes(bytes) ^ key).to_le_bytes());
    }
    Ok(out)
}

/// Replaces `ParkExt.bfttf` inside a decompressed `SARC` archive while preserving its original
/// BFTTF XOR key and retaining all sibling font members untouched.
pub fn replace_extension(archive: &[u8], font: &[u8]) -> Result<Vec<u8>> {
    let sarc = sarc::parse(archive)?;
    let members = sarc.members()?;
    let matches: Vec<_> = members
        .iter()
        .enumerate()
        .filter(|(_, m)| m.name == EXT_FONT)
        .collect();
    let [(index, member)] = matches.as_slice() else {
        return Err(Error::Io(
            "archive must contain exactly one extension font".to_owned(),
        ));
    };
    let (_, key) = decode_bfttf(member.data)?;
    let mut replacements = vec![None; members.len()];
    replacements[*index] = Some(encode_bfttf(font, key)?);
    sarc.replace_members(&replacements)
}

/// Writes the shared TrueType fonts and the five controller-specific `ParkExt` SARC archives.
///
/// Accepts an optional host system font selected by the caller (`None` on headless or minimal
/// Linux hosts without a compatible sans-serif TTF, which still generate the RomFS glyph archives).
///
/// The output contains derived game font data; call this only targeting a private Prepare folder.
pub fn stage(romfs: &Path, out: &Path, host_font: Option<&Path>) -> Result<()> {
    fs::create_dir_all(out)?;
    if let Some(host) = host_font {
        let shared = out.join("shared.ttf");
        let buttons = out.join("shared_5.ttf");
        if !shared.is_file() || !buttons.is_file() {
            let data = fs::read(host)?;
            if !shared.is_file() {
                write_font(&shared, &data)?;
            }
            if !buttons.is_file() {
                write_font(&buttons, &button_font::build(&data)?)?;
            }
        }
    }
    variants::build(romfs, out)
}

/// Atomically writes `data` to `path` via a same-directory temporary file so interrupted Prepare
/// runs never leave a truncated `.ttf` behind.
fn write_font(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::Io("font output has no parent directory".into()))?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(data)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}
