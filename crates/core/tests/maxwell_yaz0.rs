//! Integration tests for big-endian `Yaz0` LZ77 decompression against synthetic literal and back-reference streams (`SPEC.md` M13).
// Locked tests for maxwell::yaz0 (issue 1.37b-1, SPEC.md M13): the Rust decoder of
// tools/maxwell/yaz0.py. Every stream is made up here (no game bytes, M14). The expected
// output of each was recorded by running `yaz0.decompress` on the stream, once, by hand; the
// stream bytes are written out so a change to the decoder cannot also change the stream.
use acnh_core::maxwell::yaz0::{decompress, is_yaz0};

// "Yaz0", u32 big-endian size, 8 reserved bytes, then flag bytes (MSB first) and items.

/// 8 literals under one flag byte (0xFF).
const LITERALS: [u8; 25] = [
    0x59, 0x61, 0x7a, 0x30, 0x00, 0x00, 0x00, 0x08, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0x41, 0x42, 0x43,
    0x44, 0x45, 0x46, 0x47, 0x48,
];
/// "abc", then a short back-reference `40 02` (distance 3, length 4 + 2): "abcabcabc".
const SHORT_REF: [u8; 22] = [
    0x59, 0x61, 0x7a, 0x30, 0x00, 0x00, 0x00, 0x09, 0, 0, 0, 0, 0, 0, 0, 0, 0xe0, 0x61, 0x62, 0x63,
    0x40, 0x02,
];
/// "xy", then a long back-reference `00 01 0a` (distance 2, length 0x0a + 0x12 = 28), which
/// copies from bytes it is still writing.
const LONG_REF: [u8; 22] = [
    0x59, 0x61, 0x7a, 0x30, 0x00, 0x00, 0x00, 0x1e, 0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0x78, 0x79, 0x00,
    0x01, 0x0a,
];
/// "Z", then a short back-reference `30 00` (distance 1, length 3 + 2): an overlapping copy.
const OVERLAP_RUN: [u8; 20] = [
    0x59, 0x61, 0x7a, 0x30, 0x00, 0x00, 0x00, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0x80, 0x5a, 0x30, 0x00,
];
/// 10 literals (two flag bytes), then a back-reference `30 09` (distance 10, length 4).
const TWO_GROUPS: [u8; 30] = [
    0x59, 0x61, 0x7a, 0x30, 0x00, 0x00, 0x00, 0x0e, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0x30, 0x31, 0x32,
    0x33, 0x34, 0x35, 0x36, 0x37, 0xc0, 0x38, 0x39, 0x20, 0x09,
];
/// Reserved bytes (8..16) that are not zero.
const RESERVED: [u8; 21] = [
    0x59, 0x61, 0x7a, 0x30, 0x00, 0x00, 0x00, 0x04, 0xde, 0xad, 0xbe, 0xef, 0x01, 0x02, 0x03, 0x04,
    0xf0, 0x77, 0x78, 0x79, 0x7a,
];
/// Header only, size 0.
const EMPTY: [u8; 16] = [
    0x59, 0x61, 0x7a, 0x30, 0x00, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0,
];
/// Size 4 met with a spare literal `Q` left in the stream.
const TRAILING: [u8; 22] = [
    0x59, 0x61, 0x7a, 0x30, 0x00, 0x00, 0x00, 0x04, 0, 0, 0, 0, 0, 0, 0, 0, 0xf8, 0x77, 0x78, 0x79,
    0x7a, 0x51,
];

/// A stream made from items: a literal byte or a back-reference (distance, length).
enum Item {
    Lit(u8),
    Ref(usize, usize),
}

fn stream(size: u32, items: &[Item]) -> Vec<u8> {
    let mut out = b"Yaz0".to_vec();
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(&[0u8; 8]);
    for group in items.chunks(8) {
        let mut flags = 0u8;
        let mut body = Vec::new();
        for (i, item) in group.iter().enumerate() {
            match *item {
                Item::Lit(b) => {
                    flags |= 0x80 >> i;
                    body.push(b);
                }
                Item::Ref(dist, len) => {
                    let d = dist - 1;
                    if len <= 0x11 {
                        body.push((((len - 2) << 4) | (d >> 8)) as u8);
                        body.push(d as u8);
                    } else {
                        body.push((d >> 8) as u8);
                        body.push(d as u8);
                        body.push((len - 0x12) as u8);
                    }
                }
            }
        }
        out.push(flags);
        out.extend(body);
    }
    out
}

#[test]
fn is_yaz0_checks_the_four_magic_bytes() {
    assert!(is_yaz0(&LITERALS));
    assert!(is_yaz0(b"Yaz0"));
    assert!(!is_yaz0(b"Yaz1"));
    assert!(!is_yaz0(b"yaz0"));
    assert!(!is_yaz0(b"Yaz"));
    assert!(!is_yaz0(b""));
    assert!(!is_yaz0(b"\x00Yaz0"));
}

#[test]
fn literal_run_is_copied() {
    assert_eq!(decompress(&LITERALS).unwrap(), b"ABCDEFGH".to_vec());
}

#[test]
fn short_back_reference() {
    assert_eq!(decompress(&SHORT_REF).unwrap(), b"abcabcabc".to_vec());
}

#[test]
fn long_back_reference_uses_the_third_byte() {
    let want = b"xy".repeat(15);
    assert_eq!(want.len(), 30);
    assert_eq!(decompress(&LONG_REF).unwrap(), want);
}

#[test]
fn overlapping_copy_repeats_the_byte_it_is_writing() {
    assert_eq!(decompress(&OVERLAP_RUN).unwrap(), b"ZZZZZZ".to_vec());
}

#[test]
fn a_second_flag_byte_starts_a_new_group() {
    assert_eq!(decompress(&TWO_GROUPS).unwrap(), b"01234567890123".to_vec());
}

#[test]
fn reserved_header_bytes_are_ignored() {
    assert_eq!(decompress(&RESERVED).unwrap(), b"wxyz".to_vec());
}

#[test]
fn size_zero_gives_an_empty_output() {
    assert_eq!(decompress(&EMPTY).unwrap(), Vec::<u8>::new());
}

#[test]
fn the_header_size_ends_the_output_and_later_stream_bytes_are_ignored() {
    assert_eq!(decompress(&TRAILING).unwrap(), b"wxyz".to_vec());
}

#[test]
fn a_distance_that_needs_the_high_nibble() {
    // 0x101 literals, then a copy 0x101 back of 0x12 bytes (long form) and one of 3 (short
    // form): the distance's high bits are in the first byte's low nibble.
    let base: Vec<u8> = (0..0x101usize).map(|i| (i * 7 + 3) as u8).collect();
    let mut items: Vec<Item> = base.iter().map(|&b| Item::Lit(b)).collect();
    items.push(Item::Ref(0x101, 0x12));
    items.push(Item::Ref(0x101, 3));
    let data = stream((0x101 + 0x12 + 3) as u32, &items);
    let mut want = base.clone();
    want.extend_from_slice(&base[..0x15]);
    assert_eq!(decompress(&data).unwrap(), want);
}

#[test]
fn the_longest_copy_is_273_bytes() {
    // Third byte 0xff: length 0xff + 0x12 = 273.
    let data = stream(1 + 273, &[Item::Lit(0x5a), Item::Ref(1, 273)]);
    assert_eq!(decompress(&data).unwrap(), vec![0x5a; 274]);
}

#[test]
fn a_copy_that_runs_past_the_size_is_cut_at_the_size() {
    // As the C decoder the script uses: the output is `size` bytes, the copy stops there.
    let data = stream(4, &[Item::Lit(b'a'), Item::Lit(b'b'), Item::Ref(2, 6)]);
    assert_eq!(decompress(&data).unwrap(), b"abab".to_vec());
}

#[test]
fn a_wrong_magic_is_an_error() {
    let mut data = LITERALS.to_vec();
    data[3] = b'1';
    assert!(decompress(&data).is_err());
    assert!(decompress(b"").is_err());
}

#[test]
fn a_header_cut_short_is_an_error() {
    assert!(decompress(&LITERALS[..15]).is_err());
    assert!(decompress(&LITERALS[..7]).is_err());
}

#[test]
fn a_stream_that_ends_before_the_size_is_an_error() {
    // Size 8, only 4 literals in the stream.
    let mut data = LITERALS[..21].to_vec();
    data[16] = 0xf0;
    assert!(decompress(&data).is_err());
    // A copy cut off in its second byte.
    assert!(decompress(&SHORT_REF[..21]).is_err());
    // A long copy cut off before its third byte.
    assert!(decompress(&LONG_REF[..21]).is_err());
    // Size 4 and nothing after the header.
    let mut none = EMPTY.to_vec();
    none[7] = 4;
    assert!(decompress(&none).is_err());
}

#[test]
fn a_copy_from_before_the_start_is_an_error() {
    let data = stream(3, &[Item::Ref(1, 3)]);
    assert!(decompress(&data).is_err());
    let data = stream(4, &[Item::Lit(b'a'), Item::Ref(2, 3)]);
    assert!(decompress(&data).is_err());
}

#[test]
fn a_huge_size_in_a_tiny_stream_is_an_error_not_an_allocation() {
    let mut data = EMPTY.to_vec();
    data[4..8].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(decompress(&data).is_err());
    data.extend_from_slice(&[0xff, b'a']);
    assert!(decompress(&data).is_err());
}
