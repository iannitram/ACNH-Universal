//! Function boundary recovery from DWARF `.eh_frame_hdr` and `.eh_frame` unwind tables.
//!
//! # Purpose & Why It Exists
//! Stripped commercial binaries like Switch NSOs lack a complete symbol table for internal (`static`)
//! functions. Guessing function boundaries purely from `BL` call instructions misses functions only
//! reached indirectly via vtables or function pointers, and cannot easily tell where a function ends
//! when multiple return blocks or cold out-of-line tails are present.
//!
//! Fortunately, Nintendo's SDK compiles C++ with exception/unwind tables enabled (`.eh_frame` and
//! its binary-search index `.eh_frame_hdr`, pointed to by `MOD0`). Every compiler-emitted function
//! that can participate in stack unwinding gets a **Frame Description Entry (`FDE`)** recording its
//! exact `[start, start + size)` code span! Parsing these tables gives [`crate::analyse`] ground-truth
//! function ranges before control-flow discovery fills in assembly helpers and PLT stubs.
//!
//! # DWARF Pointer Encoding Summary
//! `.eh_frame` compresses pointers using a 1-byte `DW_EH_PE_*` descriptor:
//! - **Low nibble (`enc & 0x0F`)** selects width/signedness (`UDATA4`, `SDATA4`, `ULEB128`, etc.).
//! - **Upper nibble (`enc & 0x70`)** selects base relocation (`0` = absolute, `PCREL` = relative to
//!   the field's own address in the image, `DATAREL` = relative to `.eh_frame_hdr`'s start).

use crate::load::{Error, Module};

/// `DW_EH_PE_omit`: no value is encoded in the stream.
const OMIT: u8 = 0xFF;
/// `DW_EH_PE_absptr`: native 64-bit unsigned pointer.
const ABSPTR: u8 = 0x00;
/// `DW_EH_PE_uleb128`: variable-length unsigned LEB128 integer.
const ULEB128: u8 = 0x01;
/// `DW_EH_PE_udata2`: 16-bit unsigned little-endian integer.
const UDATA2: u8 = 0x02;
/// `DW_EH_PE_udata4`: 32-bit unsigned little-endian integer.
const UDATA4: u8 = 0x03;
/// `DW_EH_PE_udata8`: 64-bit unsigned little-endian integer.
const UDATA8: u8 = 0x04;
/// `DW_EH_PE_sleb128`: variable-length signed LEB128 integer.
const SLEB128: u8 = 0x09;
/// `DW_EH_PE_sdata2`: 16-bit signed little-endian integer.
const SDATA2: u8 = 0x0A;
/// `DW_EH_PE_sdata4`: 32-bit signed little-endian integer.
const SDATA4: u8 = 0x0B;
/// `DW_EH_PE_sdata8`: 64-bit signed little-endian integer.
const SDATA8: u8 = 0x0C;
/// `DW_EH_PE_pcrel`: add the address where the encoded value itself resides.
const PCREL: u8 = 0x10;
/// `DW_EH_PE_datarel`: add the base address of `.eh_frame_hdr`.
const DATAREL: u8 = 0x30;

/// Code address range `[start, start + size)` of a single DWARF Frame Description Entry (`FDE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fde {
    /// Module-relative start address of the function's machine code.
    pub start: u64,
    /// Length of the function in bytes as recorded by the compiler's unwind emitter.
    pub size: u64,
}

/// Formats a `Malformed` loader error annotated with the offending image offset.
fn bad(what: &str, at: usize) -> Error {
    Error::Malformed(format!("eh_frame: {what} at {at:#x}"))
}

/// Reads a single checked byte at `p` from the module image `b`.
fn byte(b: &[u8], p: usize) -> Result<u8, Error> {
    b.get(p).copied().ok_or_else(|| bad("read past image", p))
}

/// Reads a fixed-size `N`-byte array at `p` with overflow and bounds checking.
fn bytes<const N: usize>(b: &[u8], p: usize) -> Result<[u8; N], Error> {
    let end = p.checked_add(N).ok_or_else(|| bad("overflow", p))?;
    let s = b.get(p..end).ok_or_else(|| bad("read past image", p))?;
    let mut out = [0u8; N];
    out.copy_from_slice(s);
    Ok(out)
}

/// Decodes an unsigned LEB128 integer starting at `p`, returning `(value, next_offset)`.
fn uleb(b: &[u8], mut p: usize) -> Result<(u64, usize), Error> {
    let (mut r, mut s) = (0u64, 0u32);
    loop {
        let x = byte(b, p)?;
        p += 1;
        if s < 64 {
            r |= u64::from(x & 0x7F) << s;
        }
        s += 7;
        if x & 0x80 == 0 {
            return Ok((r, p));
        }
    }
}

/// Decodes a signed LEB128 integer starting at `p`, sign-extending from bit 6 of the final byte.
fn sleb(b: &[u8], mut p: usize) -> Result<(i64, usize), Error> {
    let (mut r, mut s) = (0i64, 0u32);
    loop {
        let x = byte(b, p)?;
        p += 1;
        if s < 64 {
            r |= i64::from(x & 0x7F) << s;
        }
        s += 7;
        if x & 0x80 == 0 {
            if x & 0x40 != 0 && s < 64 {
                r -= 1i64 << s;
            }
            return Ok((r, p));
        }
    }
}

/// Decodes a `DW_EH_PE_*`-encoded pointer or length at `p` and applies `PCREL` or `DATAREL` base
/// relocation when specified by `enc & 0x70`.
fn read(b: &[u8], p: usize, enc: u8, datarel: u64) -> Result<(u64, usize), Error> {
    if enc == OMIT {
        return Ok((0, p));
    }
    let at = p as u64;
    let (v, p): (u64, usize) = match enc & 0x0F {
        ABSPTR | UDATA8 => (u64::from_le_bytes(bytes(b, p)?), p + 8),
        SDATA8 => (i64::from_le_bytes(bytes(b, p)?) as u64, p + 8),
        UDATA4 => (u64::from(u32::from_le_bytes(bytes(b, p)?)), p + 4),
        SDATA4 => (i64::from(i32::from_le_bytes(bytes(b, p)?)) as u64, p + 4),
        UDATA2 => (u64::from(u16::from_le_bytes(bytes(b, p)?)), p + 2),
        SDATA2 => (i64::from(i16::from_le_bytes(bytes(b, p)?)) as u64, p + 2),
        ULEB128 => uleb(b, p)?,
        SLEB128 => {
            let (v, q) = sleb(b, p)?;
            (v as u64, q)
        }
        _ => return Err(bad(&format!("pointer encoding {enc:#x}"), p)),
    };
    let v = match enc & 0x70 {
        0 => v,
        PCREL => v.wrapping_add(at),
        DATAREL => v.wrapping_add(datarel),
        _ => return Err(bad(&format!("pointer application {enc:#x}"), p)),
    };
    Ok((v, p))
}

/// Parses a Common Information Entry (`CIE`) at `p` solely to extract the `DW_EH_PE_*` pointer
/// encoding (`'R'` augmentation character) used by every FDE referencing this CIE.
fn cie(b: &[u8], p: usize) -> Result<u8, Error> {
    if p >= b.len() {
        return Err(bad("CIE outside the image", p));
    }
    let mut q = p + 8; // Skip 32-bit length + 32-bit CIE ID (0).
    let version = byte(b, q)?;
    q += 1;

    // NUL-terminated augmentation string (e.g. "zR" or "zPLR").
    let end = b[q.min(b.len())..]
        .iter()
        .position(|&c| c == 0)
        .map(|i| q + i)
        .ok_or_else(|| bad("unterminated augmentation", q))?;
    let aug = b[q..end].to_vec();
    q = end + 1;

    q = uleb(b, q)?.1; // Code alignment factor.
    q = sleb(b, q)?.1; // Data alignment factor.
    if version == 1 {
        q += 1; // Return-address register is a single byte in CIE v1.
    } else {
        q = uleb(b, q)?.1;
    }

    let mut fde_enc = ABSPTR;
    if aug.first() == Some(&b'z') {
        q = uleb(b, q)?.1; // Augmentation data block length.
        for &c in &aug[1..] {
            match c {
                b'R' => {
                    fde_enc = byte(b, q)?;
                    q += 1;
                }
                b'L' => {
                    byte(b, q)?; // LSDA pointer encoding; FDE LSDAs are not needed for bounds.
                    q += 1;
                }
                b'P' => {
                    // Personality routine encoding byte followed by the encoded function pointer.
                    let penc = byte(b, q)?;
                    q = read(b, q + 1, penc, 0)?.1;
                }
                b'S' | b'B' => {}
                _ => break,
            }
        }
    }
    Ok(fde_enc)
}

/// Parses every FDE indexed by `m.eh_frame_hdr` and returns them sorted by start address.
///
/// Modules without an `.eh_frame_hdr` (`hdr == 0`) return an empty vector cleanly so synthetic
/// unit-test binaries can still run through [`crate::analyse`]. CIE encodings are memoized by CIE
/// offset because thousands of FDEs typically share only 1–3 CIE records.
pub fn parse(m: &Module) -> Result<Vec<Fde>, Error> {
    let b = &m.image[..];
    let hdr = m.eh_frame_hdr.0;
    if hdr == 0 {
        return Ok(Vec::new());
    }
    let h = usize::try_from(hdr)
        .ok()
        .filter(|&h| h < b.len())
        .ok_or_else(|| bad("eh_frame_hdr outside the image", 0))?;
    let [version, frame_enc, count_enc, table_enc] = bytes::<4>(b, h)?;
    if version != 1 {
        return Err(bad(&format!("eh_frame_hdr version {version}"), h));
    }

    let p = h + 4;
    let (_, p) = read(b, p, frame_enc, 0)?;
    let (count, mut p) = read(b, p, count_enc, 0)?;
    let mut cies: std::collections::HashMap<u64, u8> = Default::default();
    let mut fdes = Vec::new();

    for _ in 0..count {
        // Each binary-search table row holds `(initial_location, fde_address)`. We read the
        // authoritative `(start, size)` pair from the FDE body itself.
        let (_, np) = read(b, p, table_enc, hdr)?;
        let (fde, np) = read(b, np, table_enc, hdr)?;
        p = np;

        let f = usize::try_from(fde)
            .ok()
            .filter(|&f| f < b.len())
            .ok_or_else(|| bad("FDE outside the image", 0))?;

        // In `.eh_frame` (unlike DWARF `.debug_frame`), an FDE's CIE pointer at `fde + 4` is a
        // backward byte delta subtracted from `fde + 4`.
        let back = u32::from_le_bytes(bytes(b, f + 4)?);
        let cie_ptr = fde.wrapping_add(4).wrapping_sub(u64::from(back));
        let fde_enc = match cies.get(&cie_ptr) {
            Some(c) => *c,
            None => {
                let at = usize::try_from(cie_ptr).unwrap_or(usize::MAX);
                let c = cie(b, at)?;
                cies.insert(cie_ptr, c);
                c
            }
        };

        let q = f + 8;
        let (start, q) = read(b, q, fde_enc, 0)?;
        // Note: `size` uses the same width/signedness (`fde_enc & 0x0F`) without PC/data relocation.
        let (size, _) = read(b, q, fde_enc & 0x0F, 0)?;
        fdes.push(Fde { start, size });
    }
    fdes.sort_by_key(|f| f.start);
    Ok(fdes)
}
