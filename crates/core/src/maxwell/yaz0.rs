//! Yaz0: the console's LZ77 variant (".szs"), the compression Animal Crossing: New Horizons
//! uses next to zstd. A header ("Yaz0", the u32 big-endian decompressed size and eight reserved
//! bytes) is followed by groups of a flag byte and up to eight items, each either a literal byte
//! or a back-reference. This is the Rust port of `tools/maxwell/yaz0.py` and the C decoder
//! (`yaz0_fast.c`) it loads.

use crate::error::{Error, Result};

/// True exactly when the first four bytes are `Yaz0` (case matters).
pub fn is_yaz0(data: &[u8]) -> bool {
    data.starts_with(b"Yaz0")
}

/// Decode a Yaz0 stream to its decompressed bytes.
pub fn decompress(data: &[u8]) -> Result<Vec<u8>> {
    if data.len() < 16 || !is_yaz0(data) {
        return Err(Error::Build("Yaz0: not a Yaz0 stream".to_string()));
    }
    let size = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
    // A back-reference of three stream bytes writes at most 273 bytes, so a header that claims
    // more than this can never be met: reject it before any large allocation.
    if size > (data.len() - 16) * 273 {
        return Err(Error::Build(
            "Yaz0: header size larger than the stream can produce".to_string(),
        ));
    }

    let n = data.len();
    let mut out: Vec<u8> = Vec::with_capacity(size);
    let mut src = 16;
    while out.len() < size && src < n {
        let flags = data[src];
        src += 1;
        for bit in (0..8).rev() {
            if out.len() >= size {
                break;
            }
            if flags >> bit & 1 != 0 {
                if src >= n {
                    return Err(Error::Build("Yaz0: stream ends in a literal".to_string()));
                }
                out.push(data[src]);
                src += 1;
            } else {
                if src + 1 >= n {
                    return Err(Error::Build(
                        "Yaz0: stream ends in a back-reference".to_string(),
                    ));
                }
                let b0 = data[src];
                let b1 = data[src + 1];
                src += 2;
                let dist = (((b0 & 0x0F) as usize) << 8 | b1 as usize) + 1;
                let mut len = (b0 >> 4) as usize;
                if len == 0 {
                    if src >= n {
                        return Err(Error::Build(
                            "Yaz0: stream ends in a long back-reference".to_string(),
                        ));
                    }
                    len = data[src] as usize + 0x12;
                    src += 1;
                } else {
                    len += 2;
                }
                if dist > out.len() {
                    return Err(Error::Build(
                        "Yaz0: back-reference before the start of the output".to_string(),
                    ));
                }
                while len > 0 && out.len() < size {
                    let byte = out[out.len() - dist];
                    out.push(byte);
                    len -= 1;
                }
            }
        }
    }

    if out.len() != size {
        return Err(Error::Build(
            "Yaz0: stream ends before the decompressed size".to_string(),
        ));
    }
    Ok(out)
}
