//! Integration tests for `maxwell::containers` recursive parsing across synthetic `BNSH`, `FSHA`, `VFXB`, `SARC`, and `Yaz0` shader blobs.
// Tests for maxwell::containers (issue 1.37b-2, SPEC.md M13/M14): every synthetic container
// here is built up from made-up headers, offsets and tiny fake shader bytes. No game file is
// used. The `.list.txt` fixtures are recorded once from
// `python tools/maxwell/containers.py target/maxwell-fixtures/<name>.fixture --list`; the
// normal test compares the Rust output to those files byte for byte. The recorded extract
// blocks (`extract/*/*.hex`) are lowercase hex text, 64 characters per line, because the
// game-data guard (M14) refuses binary files whatever their name; the test decodes them.
use acnh_core::error::Error;
use acnh_core::maxwell::containers;
use std::fs;
use std::path::{Path, PathBuf};

const GRAPHICS_MAGIC: u32 = 0x1234_5678;
const CONTROL_MAGIC: u32 = 0x9876_1234;

const FIXTURES: &[&str] = &[
    "bnsh_two_stages",
    "fsha",
    "vfxb",
    "bahs",
    "sarc_bnsh",
    "sarc_bnsh_yaz0",
    "sarc_yaz0_bnsh",
];

/// The valid containers the normal test compares and `write_fixtures` writes.
fn fixtures() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("bnsh_two_stages", build_bnsh(&[(0, 1), (4, 5)]).0),
        ("fsha", build_fsha()),
        ("vfxb", build_vfxb()),
        ("bahs", build_bahs()),
        (
            "sarc_bnsh",
            build_sarc("shader.bnsh", &build_bnsh(&[(0, 1)]).0),
        ),
        ("sarc_bnsh_yaz0", {
            let sarc = build_sarc("shader.bnsh", &build_bnsh(&[(0, 1)]).0);
            yaz0_literals(&sarc)
        }),
        ("sarc_yaz0_bnsh", {
            let member = yaz0_literals(&build_bnsh(&[(0, 1)]).0);
            build_sarc("inner.szs", &member)
        }),
    ]
}

fn put_u16(v: &mut [u8], o: usize, value: u16) {
    v[o..o + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(v: &mut [u8], o: usize, value: u32) {
    v[o..o + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(v: &mut [u8], o: usize, value: u64) {
    v[o..o + 8].copy_from_slice(&value.to_le_bytes());
}

fn put_bytes(v: &mut [u8], o: usize, bytes: &[u8]) {
    v[o..o + bytes.len()].copy_from_slice(bytes);
}

fn put_binstr(v: &mut [u8], o: usize, text: &[u8]) {
    put_u16(v, o, text.len() as u16);
    put_bytes(v, o + 2, text);
}

/// One valid graphics code block: 0x30-byte NVN header, an SPH word for `sph_type`, a tiny
/// program, zero padding, a tiny constant block, and zero padding up to 0x200 bytes.
fn graphics_code(sph_type: u32, seed: u8) -> Vec<u8> {
    let mut v = vec![0u8; 0x200];
    put_u32(&mut v, 0, GRAPHICS_MAGIC);
    put_u32(&mut v, 0x30, sph_type << 10);
    for (i, byte) in v.iter_mut().enumerate().take(0x50).skip(0x34) {
        *byte = seed.wrapping_add(i as u8);
    }
    for (i, byte) in v.iter_mut().enumerate().take(0x110).skip(0x100) {
        *byte = seed.wrapping_mul(3).wrapping_add(i as u8);
    }
    v
}

/// A 0x710-byte NVN control section matching `graphics_code`: program starts at 0x30, is 0x20
/// bytes, constants start at 0x100 and are 0x10 bytes, the code block is `code_size` bytes.
fn control_block(code_size: u32) -> Vec<u8> {
    let mut v = vec![0u8; 0x710];
    put_u32(&mut v, 0, CONTROL_MAGIC);
    put_u32(&mut v, 0x6F8, 0x20);
    put_u32(&mut v, 0x6FC, 0x10);
    put_u32(&mut v, 0x700, 0x100);
    put_u32(&mut v, 0x704, code_size);
    put_u32(&mut v, 0x708, 0x30);
    v
}

/// A BNSH with one variation. `pairs` are `(stage index, SPH type)`; returns the bytes and the
/// BNSH-relative offset of the variation array.
fn build_bnsh(pairs: &[(usize, u32)]) -> (Vec<u8>, u64) {
    let n = pairs.len();
    let desc_start = 0x140usize;
    let code_start = desc_start + n * 0x40;
    let ctrl_start = code_start + n * 0x200;
    let total = ctrl_start + n * 0x710;
    let mut v = vec![0u8; total];

    put_bytes(&mut v, 0, b"BNSH\0\0\0\0");
    put_u32(&mut v, 8, 0x0003_0501);
    put_u16(&mut v, 0x16, 0x20);
    put_u32(&mut v, 0x18, 0x70);
    put_u32(&mut v, 0x1C, total as u32);

    put_bytes(&mut v, 0x20, b"grsc");
    put_u16(&mut v, 0x30, 4);
    put_u16(&mut v, 0x32, 1);
    v[0x34] = 1;
    put_u32(&mut v, 0x38, 0x001a_2b3c);
    put_u32(&mut v, 0x3C, 1);
    put_u64(&mut v, 0x40, 0x80);
    put_u64(&mut v, 0x48, 0x60);

    put_u32(&mut v, 0x60, 0);
    put_u32(&mut v, 0x64, (n * 0x200) as u32);
    put_u64(&mut v, 0x68, code_start as u64);

    put_bytes(&mut v, 0x70, b"_RLT");
    put_u32(&mut v, 0x74, 0x70);

    put_u64(&mut v, 0x90, 0xC0);

    for (i, &(stage, sph)) in pairs.iter().enumerate() {
        let desc = desc_start + i * 0x40;
        put_u64(&mut v, 0xC8 + stage * 8, desc as u64);
        put_u64(&mut v, desc + 8, (ctrl_start + i * 0x710) as u64);
        put_u64(&mut v, desc + 0x10, (code_start + i * 0x200) as u64);
        put_u32(&mut v, desc + 0x18, 0x200);
        put_u32(&mut v, desc + 0x1C, 0x710);

        let code = graphics_code(sph, (0x11 + i as u8).wrapping_mul(7));
        let code_at = code_start + i * 0x200;
        v[code_at..code_at + 0x200].copy_from_slice(&code);

        let ctrl = control_block(0x200);
        let ctrl_at = ctrl_start + i * 0x710;
        v[ctrl_at..ctrl_at + 0x710].copy_from_slice(&ctrl);
    }

    (v, 0x80)
}

/// An FSHA with one shading model whose one program points at the BNSH's first variation.
fn build_fsha() -> Vec<u8> {
    let (bnsh, var_array) = build_bnsh(&[(0, 1)]);
    let bnsh_off = 0x1F0usize;
    let total = bnsh_off + bnsh.len();
    let mut v = vec![0u8; total];

    put_bytes(&mut v, 0, b"FSHA    ");
    put_u32(&mut v, 8, 0x0003_0501);
    put_u32(&mut v, 0x1C, total as u32);
    put_u64(&mut v, 0x20, 0x40);

    put_u64(&mut v, 0x40, 0x90);
    put_u64(&mut v, 0x50, 0xA0);
    put_u16(&mut v, 0x80, 1);
    put_binstr(&mut v, 0x90, b"DemoArchive");

    put_u64(&mut v, 0xA0, 0x1A0);
    put_u64(&mut v, 0xA0 + 0x88, 0x1B0);
    put_u64(&mut v, 0xA0 + 0xA8, bnsh_off as u64);
    put_u16(&mut v, 0xA0 + 0xE8, 1);
    put_binstr(&mut v, 0x1A0, b"DemoModel");

    put_u32(&mut v, 0x1B0, 0x40);
    put_u64(&mut v, 0x1B0 + 0x20, bnsh_off as u64 + var_array);

    v[bnsh_off..].copy_from_slice(&bnsh);
    v
}

/// A VFXB with one GRSR section holding a BNSH.
fn build_vfxb() -> Vec<u8> {
    let (bnsh, _) = build_bnsh(&[(0, 1)]);
    let section = 0x20usize;
    let data_off = 0x20usize;
    let bnsh_off = section + data_off;
    let total = bnsh_off + bnsh.len();
    let mut v = vec![0u8; total];

    put_bytes(&mut v, 0, b"VFXB    ");
    put_u16(&mut v, 0x16, section as u16);
    put_u32(&mut v, 0x1C, total as u32);

    put_bytes(&mut v, section, b"GRSR");
    put_u32(&mut v, section + 4, 0x20);
    put_u32(&mut v, section + 8, 0xFFFF_FFFF);
    put_u32(&mut v, section + 0xC, 0xFFFF_FFFF);
    put_u32(&mut v, section + 0x10, 0xFFFF_FFFF);
    put_u32(&mut v, section + 0x14, data_off as u32);

    v[bnsh_off..].copy_from_slice(&bnsh);
    v
}

/// A BAHS version 9 with one program (vertex+pixel) and one variation.
fn build_bahs() -> Vec<u8> {
    let code_area = 0x100usize;
    let code_size = 0x400usize;
    let ctrl0 = code_area + code_size;
    let ctrl1 = ctrl0 + 0x710;
    let total = ctrl1 + 0x710;
    let mut v = vec![0u8; total];

    put_bytes(&mut v, 0, b"BAHS");
    put_u32(&mut v, 4, 9);
    put_u32(&mut v, 8, total as u32);
    put_u32(&mut v, 0x14, 0x20);
    put_u32(&mut v, 0x18, code_size as u32);
    put_u32(&mut v, 0x1C, code_area as u32);

    let area = 0x20usize;
    put_u32(&mut v, area, 0x88);
    put_u32(&mut v, area + 4, 2);

    let rec0 = area + 8;
    put_u32(&mut v, rec0, 0x40);
    put_u32(&mut v, rec0 + 4, 0);
    put_u32(&mut v, rec0 + 0x10, 0);
    put_u32(&mut v, rec0 + 0x18, 0x710);
    let rel0 = (ctrl0 as i64 - (rec0 as i64 + 0x10)) as i32;
    v[rec0 + 0x1C..rec0 + 0x20].copy_from_slice(&rel0.to_le_bytes());

    let rec1 = rec0 + 0x40;
    put_u32(&mut v, rec1, 0x40);
    put_u32(&mut v, rec1 + 4, 1);
    put_u32(&mut v, rec1 + 0x10, 0x200);
    put_u32(&mut v, rec1 + 0x18, 0x710);
    let rel1 = (ctrl1 as i64 - (rec1 as i64 + 0x10)) as i32;
    v[rec1 + 0x1C..rec1 + 0x20].copy_from_slice(&rel1.to_le_bytes());

    let end = rec1 + 0x40;
    put_u32(&mut v, end, 0x48);
    put_u32(&mut v, end + 4, 1);
    let p = end + 8;
    put_u32(&mut v, p, 0x40);
    put_u32(&mut v, p + 4, 0x10);
    put_u32(&mut v, p + 8, 3);
    put_u32(&mut v, p + 12, 0);
    put_bytes(&mut v, p + 16, b"DemoProg");
    put_u32(&mut v, p + 0x20, 8);
    put_u32(&mut v, p + 0x24, 0);

    let code0 = graphics_code(1, 0x11);
    let code1 = graphics_code(5, 0x77);
    v[code_area..code_area + 0x200].copy_from_slice(&code0);
    v[code_area + 0x200..code_area + 0x400].copy_from_slice(&code1);
    let c0 = control_block(0x200);
    let c1 = control_block(0x200);
    v[ctrl0..ctrl0 + 0x710].copy_from_slice(&c0);
    v[ctrl1..ctrl1 + 0x710].copy_from_slice(&c1);
    v
}

/// A SARC with one named member.
fn build_sarc(name: &str, member: &[u8]) -> Vec<u8> {
    let data_off = 0x48usize;
    let total = data_off + member.len();
    let mut v = vec![0u8; total];

    put_bytes(&mut v, 0, b"SARC");
    put_u16(&mut v, 4, 0x14);
    put_u16(&mut v, 6, 0xFEFF);
    put_u32(&mut v, 8, total as u32);
    put_u32(&mut v, 0xC, data_off as u32);
    put_u16(&mut v, 0x10, 0x0100);

    put_bytes(&mut v, 0x14, b"SFAT");
    put_u16(&mut v, 0x18, 0x0C);
    put_u16(&mut v, 0x1A, 1);

    let node = 0x20usize;
    put_u32(&mut v, node, 0);
    put_u32(&mut v, node + 4, 0x0100_0000);
    put_u32(&mut v, node + 8, 0);
    put_u32(&mut v, node + 12, member.len() as u32);

    put_bytes(&mut v, 0x30, b"SFNT");
    put_u16(&mut v, 0x34, 0x08);
    put_bytes(&mut v, 0x38, name.as_bytes());

    v[data_off..].copy_from_slice(member);
    v
}

/// A Yaz0 stream of literals only: valid, if not compressed.
fn yaz0_literals(raw: &[u8]) -> Vec<u8> {
    let mut out = b"Yaz0".to_vec();
    out.extend_from_slice(&(raw.len() as u32).to_be_bytes());
    out.extend_from_slice(&[0u8; 8]);
    for chunk in raw.chunks(8) {
        let mut flags = 0u8;
        for i in 0..chunk.len() {
            flags |= 0x80 >> i;
        }
        out.push(flags);
        out.extend_from_slice(chunk);
    }
    out
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/maxwell")
}

/// The Python oracle writes CRLF when its stdout is redirected on Windows, but the repository
/// stores these text fixtures with LF; compare the text, not the platform's line endings.
fn to_lf(bytes: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

#[test]
fn list_matches_the_recorded_python_output() {
    for (name, data) in fixtures() {
        let want_path = fixture_dir().join(format!("{name}.list.txt"));
        let want = match fs::read(&want_path) {
            Ok(bytes) => bytes,
            Err(error) => panic!(
                "missing expected file {}: {error}; run write_fixtures, then \
                 python tools/maxwell/containers.py target/maxwell-fixtures/{name}.fixture --list",
                want_path.display()
            ),
        };
        let got = containers::list(&data, &format!("{name}.fixture"))
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(
            to_lf(got.into_bytes()),
            to_lf(want),
            "fixture {name} does not match {}",
            want_path.display()
        );
    }
}

fn extract_oracle_dir(name: &str, unique: bool) -> PathBuf {
    fixture_dir().join("extract").join(format!(
        "{name}.{}",
        if unique { "unique" } else { "plain" }
    ))
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", dir.display()))
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The file names the Rust extract must write for a recorded directory. The repository's
/// game-data guard (SPEC.md M14) refuses binary files, so each recorded block is kept as
/// `<output name>.hex` (lowercase hex, 64 characters per line, LF); `manifest.tsv` is text and
/// is kept as it is. Anything else in a recorded directory is a mistake.
fn expected_output_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = files_in(dir)
        .into_iter()
        .map(|file| match file.strip_suffix(".hex") {
            Some(output) => output.to_string(),
            None if file == "manifest.tsv" => file,
            None => panic!(
                "{} holds a recorded file not named *.hex: {file}",
                dir.display()
            ),
        })
        .collect();
    names.sort();
    names
}

/// Decodes a recorded `.hex` file back to the exact bytes it stands for.
fn decode_hex(path: &Path) -> Vec<u8> {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    let digits: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    assert!(
        digits.len().is_multiple_of(2),
        "{}: odd number of hex digits",
        path.display()
    );
    let nibble = |b: u8| match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        _ => panic!("{}: not lowercase hex: {:?}", path.display(), b as char),
    };
    digits
        .chunks(2)
        .map(|pair| (nibble(pair[0]) << 4) | nibble(pair[1]))
        .collect()
}

fn check_extract_against_the_oracle(unique: bool) {
    let mode = if unique { "unique" } else { "plain" };
    for (name, data) in fixtures() {
        let want_dir = extract_oracle_dir(name, unique);
        let scratch = tempfile::tempdir().unwrap();
        // A throwaway repository root, so the output lands outside it.
        let repo = scratch.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let out = scratch.path().join(format!("{name}.{mode}"));
        let written =
            containers::extract_in(&repo, &data, &format!("{name}.fixture"), &out, unique)
                .unwrap_or_else(|error| panic!("{name} ({mode}): {error}"));

        let want_files = expected_output_names(&want_dir);
        let got_files = files_in(&out);
        assert_eq!(
            got_files,
            want_files,
            "fixture {name} ({mode}) wrote a different file set than {}",
            want_dir.display()
        );
        let mut blocks = 0;
        for file in &want_files {
            let got = fs::read(out.join(file)).unwrap();
            if file == "manifest.tsv" {
                let want = fs::read(want_dir.join(file)).unwrap();
                assert_eq!(
                    to_lf(got),
                    to_lf(want),
                    "fixture {name} ({mode}): manifest.tsv differs from {}",
                    want_dir.display()
                );
            } else {
                let hex_path = want_dir.join(format!("{file}.hex"));
                let want = decode_hex(&hex_path);
                assert_eq!(
                    got,
                    want,
                    "fixture {name} ({mode}): {file} differs from {}",
                    hex_path.display()
                );
                blocks += 1;
            }
        }
        assert_eq!(
            written, blocks,
            "fixture {name} ({mode}) reported a different file count"
        );
    }
}

#[test]
fn extract_unique_matches_the_recorded_python_output() {
    check_extract_against_the_oracle(true);
}

#[test]
fn extract_plain_matches_the_recorded_python_output() {
    check_extract_against_the_oracle(false);
}

#[test]
fn extract_into_the_repository_outside_private_is_refused() {
    let scratch = tempfile::tempdir().unwrap();
    let repo = scratch.path().join("repo");
    fs::create_dir_all(repo.join("crates")).unwrap();
    let out = repo.join("crates/out");
    let (name, data) = fixtures().remove(0);

    let error =
        containers::extract_in(&repo, &data, &format!("{name}.fixture"), &out, true).unwrap_err();
    assert!(
        error.to_string().contains("private/"),
        "the refusal does not say why: {error}"
    );
    assert!(!out.exists(), "the refused output folder was created");
}

#[test]
fn extract_into_private_is_allowed() {
    let scratch = tempfile::tempdir().unwrap();
    let repo = scratch.path().join("repo");
    let out = repo.join("private/maxwell-extract-test");
    let (name, data) = fixtures().remove(0);

    let written =
        containers::extract_in(&repo, &data, &format!("{name}.fixture"), &out, true).unwrap();
    assert!(out.join("manifest.tsv").is_file());
    assert!(written > 0, "nothing was written under private/");
}

#[test]
fn bad_magic_is_a_containers_error() {
    let data = b"NOPE\0\0\0\0 a file with no shader container".to_vec();
    match containers::list(&data, "bad_magic.fixture").unwrap_err() {
        Error::Build(message) => assert!(
            message.starts_with("containers:"),
            "message does not start with containers: {message}"
        ),
        other => panic!("expected Error::Build, got {other:?}"),
    }
}

#[test]
fn an_offset_past_the_end_is_a_containers_error() {
    let (mut data, _) = build_bnsh(&[(0, 1)]);
    put_u32(&mut data, 0x18, 0xFFFF_FF00);
    match containers::list(&data, "offset_past_end.fixture").unwrap_err() {
        Error::Build(message) => assert!(
            message.starts_with("containers:"),
            "message does not start with containers: {message}"
        ),
        other => panic!("expected Error::Build, got {other:?}"),
    }
}

/// Writes every valid fixture to `target/maxwell-fixtures/<name>.fixture` so the Python oracle
/// can record the expected `--list` output once. Ignored: run it by hand with
/// `cargo test --test maxwell_containers -- --ignored write_fixtures`.
#[test]
#[ignore]
fn write_fixtures() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/maxwell-fixtures");
    fs::create_dir_all(&dir).unwrap();
    for (name, data) in fixtures() {
        assert!(FIXTURES.contains(&name));
        let path = dir.join(format!("{name}.fixture"));
        fs::write(&path, &data).unwrap();
        eprintln!("wrote {}", path.display());
    }
}
