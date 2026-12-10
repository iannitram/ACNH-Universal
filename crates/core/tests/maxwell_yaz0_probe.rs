//! Edge-case probe tests for `maxwell::yaz0` truncated headers, out-of-window back-references, and exact output sizing (`#491`).
// Probe tests for maxwell::yaz0 (R28): behaviour stated in issue #491's Expectation that the
// locked tests in maxwell_yaz0.rs do not reach. Every stream is made up here (M14).
use acnh_core::error::Error;
use acnh_core::maxwell::yaz0::{decompress, is_yaz0};

/// "Yaz0", u32 big-endian `size`, 8 reserved zero bytes, then `body`.
fn header(size: u32, body: &[u8]) -> Vec<u8> {
    let mut v = b"Yaz0".to_vec();
    v.extend_from_slice(&size.to_be_bytes());
    v.extend_from_slice(&[0u8; 8]);
    v.extend_from_slice(body);
    v
}

/// The message of an error that must be `Error::Build`.
fn build_message(data: &[u8]) -> String {
    match decompress(data) {
        Err(Error::Build(msg)) => msg,
        Err(other) => panic!("expected Error::Build, got {other:?}"),
        Ok(out) => panic!("expected an error, got {} bytes", out.len()),
    }
}

#[test]
fn is_yaz0_is_false_for_a_short_prefix_and_a_non_matching_case() {
    assert!(!is_yaz0(b"Ya"));
    assert!(!is_yaz0(b"YAZ0"));
    assert!(is_yaz0(b"Yaz0 and more"));
}

#[test]
fn every_error_is_build_and_starts_with_yaz0_colon() {
    let mut wrong_magic = header(1, &[0x80, b'a']);
    wrong_magic[3] = b'1';
    let cases: Vec<Vec<u8>> = vec![
        vec![],
        b"Yaz0".to_vec(),
        header(0, &[])[..15].to_vec(),
        wrong_magic,
        header(1, &[0x80]),                   // literal cut off
        header(2, &[0xc0, b'a']),             // second literal cut off
        header(2, &[0x80, b'a', 0x20]),       // back-reference cut before its second byte
        header(1, &[0x00]),                   // back-reference cut before its second byte
        header(1, &[0x00, 0x00]),             // long back-reference cut before its third byte
        header(2, &[0x00, 0x00, 0x00, 0x00]), // copy from before the start (long form)
        header(u32::MAX, &[0xff]),            // size beyond the stream's cap
    ];
    for data in &cases {
        let msg = build_message(data);
        assert!(msg.starts_with("Yaz0:"), "message was {msg:?}");
    }
}

#[test]
fn size_cap_is_exactly_273_per_stream_byte_after_the_header() {
    // One stream byte: the cap is 273. 273 passes the guard (and then fails on the stream,
    // which is cut); 274 is refused by the guard before any copy.
    let at = build_message(&header(273, &[0x00]));
    let over = build_message(&header(274, &[0x00]));
    assert!(over.contains("larger"), "274 message was {over:?}");
    assert!(!at.contains("larger"), "273 message was {at:?}");

    // Two stream bytes: the cap is 546.
    let at = build_message(&header(546, &[0x00, 0x00]));
    let over = build_message(&header(547, &[0x00, 0x00]));
    assert!(over.contains("larger"), "547 message was {over:?}");
    assert!(!at.contains("larger"), "546 message was {at:?}");
}

#[test]
fn zero_size_needs_no_stream_bytes_and_one_byte_needs_some() {
    assert_eq!(decompress(&header(0, &[])).unwrap(), Vec::<u8>::new());
    assert!(build_message(&header(1, &[])).contains("larger"));
}

#[test]
fn a_literal_cut_off_is_an_error() {
    // Size 2: one literal, then a flag bit set for a second literal that is not there.
    let msg = build_message(&header(2, &[0xc0, b'a']));
    assert!(msg.starts_with("Yaz0:"));
}

#[test]
fn a_back_reference_cut_before_its_second_byte_is_an_error() {
    let msg = build_message(&header(4, &[0x80, b'a', 0x20]));
    assert!(msg.starts_with("Yaz0:"));
}

#[test]
fn a_back_reference_of_distance_equal_to_the_output_so_far_is_allowed() {
    // "ab", then `10 01`: distance 2, length 3 (short form): "ababa".
    let data = header(5, &[0xc0, b'a', b'b', 0x10, 0x01]);
    assert_eq!(decompress(&data).unwrap(), b"ababa".to_vec());
}

#[test]
fn short_form_length_17_is_the_top_of_the_short_range() {
    // "a", then `f0 00`: distance 1, length 0xf + 2 = 17.
    let data = header(18, &[0x80, b'a', 0xf0, 0x00]);
    assert_eq!(decompress(&data).unwrap(), vec![b'a'; 18]);
}

#[test]
fn long_form_length_18_is_the_bottom_of_the_long_range() {
    // "a", then `00 00 00`: distance 1, length 0x00 + 0x12 = 18.
    let data = header(19, &[0x80, b'a', 0x00, 0x00, 0x00]);
    assert_eq!(decompress(&data).unwrap(), vec![b'a'; 19]);
}

#[test]
fn a_long_copy_is_cut_at_the_header_size() {
    // "a", then a 273-byte copy (`00 00 ff`), but the header says 5: the output is cut at 5.
    let data = header(5, &[0x80, b'a', 0x00, 0x00, 0xff]);
    assert_eq!(decompress(&data).unwrap(), b"aaaaa".to_vec());
}

#[test]
fn stream_bytes_after_the_size_are_not_read_even_if_malformed() {
    // Size 1 is met by the first literal; the trailing back-reference is cut short but unread.
    let data = header(1, &[0x80, b'a', 0x00]);
    assert_eq!(decompress(&data).unwrap(), b"a".to_vec());
}
