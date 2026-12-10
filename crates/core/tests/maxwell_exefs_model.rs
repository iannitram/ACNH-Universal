//! Integration tests for `maxwell::exefs` partition tables and `maxwell::model` (`BFRES`) binary readers using synthetic buffers.
// Tests for maxwell::exefs and maxwell::model (issue 1.37b-4, SPEC.md M13/M14): every synthetic
// image and archive here is built up from made-up headers, offsets and tiny fake shader bytes. No
// game file is used. The expected outputs are recorded once from
// `python tools/maxwell/exefs_shaders.py` and `python tools/maxwell/model_shaders.py`; the normal
// tests compare the Rust output to those files byte for byte. The recorded blocks are kept as
// `<output name>.hex` (lowercase hex, 64 characters per line, LF) because the game-data guard
// (M14) refuses binary files whatever their name; the test decodes them. `manifest.tsv` is text
// and is kept as it is.
use acnh_core::maxwell::{exefs, model};
use sha1::{Digest, Sha1};
use std::fs;
use std::path::{Path, PathBuf};

const GRAPHICS_MAGIC: u32 = 0x1234_5678;
const COMPUTE_MAGIC: u32 = 0x1234_5679;
const CONTROL_MAGIC: u32 = 0x9876_1234;
const EXIT: [u8; 8] = [0x0f, 0x00, 0x07, 0x00, 0x00, 0x00, 0x00, 0xe3];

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

fn up(x: u32) -> u32 {
    (x + 0xff) & !0xff
}

fn sha1_16(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    let hex = format!("{:x}", hasher.finalize());
    hex[..16].to_string()
}

// ---------------------------------------------------------------------------------------------------
// exefs: code blocks embedded in a flat main.bin

/// One embedded block: the magic, an EXIT in the program, and a last-8-zero program tail. The
/// program start is 0x30 for graphics and 0x100 for compute, as the finder expects.
fn exefs_code(compute: bool, sph_type: u32, seed: u8, plen: usize, const_size: usize) -> Vec<u8> {
    let start = if compute { 0x100 } else { 0x30 };
    let const_off = up((start + plen) as u32) as usize;
    let size = up((const_off + const_size) as u32) as usize;
    let mut v = vec![0u8; size];
    put_u32(
        &mut v,
        0,
        if compute {
            COMPUTE_MAGIC
        } else {
            GRAPHICS_MAGIC
        },
    );
    if !compute {
        put_u32(&mut v, start, sph_type << 10);
    }
    for (i, byte) in v
        .iter_mut()
        .enumerate()
        .take(start + plen - 8)
        .skip(start + 4)
    {
        *byte = seed.wrapping_add(i as u8).max(1);
    }
    // The program ends with the EXIT instruction: the finder rejects a zero tail here.
    put_bytes(&mut v, start + plen - 8, &EXIT);
    for (i, byte) in v
        .iter_mut()
        .enumerate()
        .take(const_off + const_size)
        .skip(const_off)
    {
        *byte = seed.wrapping_mul(3).wrapping_add(i as u8).max(1);
    }
    v
}

/// A control section describing `code_size` bytes laid out like [`exefs_code`].
fn control_section(compute: bool, plen: u32, const_size: u32, code_size: u32) -> Vec<u8> {
    let start = if compute { 0x100 } else { 0x30 };
    let mut v = vec![0u8; 0x710];
    put_u32(&mut v, 0, CONTROL_MAGIC);
    put_u32(&mut v, 0x6F8, plen);
    put_u32(&mut v, 0x6FC, const_size);
    put_u32(&mut v, 0x700, up(start + plen));
    put_u32(&mut v, 0x704, code_size);
    put_u32(&mut v, 0x708, start);
    v
}

/// A main.bin with three embedded blocks: a vertex one, a pixel one whose control section is
/// wider, and a compute one. A non-zero filler after each block keeps a wider control section
/// from fitting a narrower block. Returns the image and the three code hashes.
fn exefs_main() -> (Vec<u8>, Vec<String>) {
    let specs = [
        (false, 1u32, 0x11u8, 0x20usize, 0x10usize),
        (false, 5, 0x37, 0x40, 0x150),
        (true, 0, 0x5d, 0x20, 0x10),
    ];
    let mut image = Vec::new();
    let mut hashes = Vec::new();
    for (compute, sph_type, seed, plen, const_size) in specs {
        let code = exefs_code(compute, sph_type, seed, plen, const_size);
        hashes.push(sha1_16(&code));
        let ctrl = control_section(compute, plen as u32, const_size as u32, code.len() as u32);
        let mut region = vec![0u8; 0x880];
        region[..ctrl.len()].copy_from_slice(&ctrl);
        image.extend_from_slice(&region);
        image.extend_from_slice(&code);
        image.extend_from_slice(&[0xffu8; 0x500]);
    }
    (image, hashes)
}

// ---------------------------------------------------------------------------------------------------
// model: zstd archives holding a BNSH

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

/// A 0x710-byte NVN control section matching [`graphics_code`].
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

/// A BNSH with one variation. `pairs` are `(stage index, SPH type, code seed)`; returns the bytes
/// and the BNSH-relative offset of the variation array.
fn build_bnsh(pairs: &[(usize, u32, u8)]) -> (Vec<u8>, u64) {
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

    for (i, &(stage, sph, seed)) in pairs.iter().enumerate() {
        let desc = desc_start + i * 0x40;
        put_u64(&mut v, 0xC8 + stage * 8, desc as u64);
        put_u64(&mut v, desc + 8, (ctrl_start + i * 0x710) as u64);
        put_u64(&mut v, desc + 0x10, (code_start + i * 0x200) as u64);
        put_u32(&mut v, desc + 0x18, 0x200);
        put_u32(&mut v, desc + 0x1C, 0x710);

        let code = graphics_code(sph, seed);
        let code_at = code_start + i * 0x200;
        v[code_at..code_at + 0x200].copy_from_slice(&code);

        let ctrl = control_block(0x200);
        let ctrl_at = ctrl_start + i * 0x710;
        v[ctrl_at..ctrl_at + 0x710].copy_from_slice(&ctrl);
    }

    (v, 0x80)
}

fn zstd(data: &[u8]) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest)
}

/// Two `.Nin_NX_NVN.zs` archives: `alpha` has blocks X and Y, `beta` has X and Z. Returns the two
/// archives and the hashes `[X, Y, Z]`; Z is the one known from another group.
fn model_archives() -> (Vec<(String, Vec<u8>)>, Vec<String>) {
    let alpha = build_bnsh(&[(0, 1, 0x11), (4, 5, 0x22)]).0;
    let beta = build_bnsh(&[(0, 1, 0x11), (4, 5, 0x33)]).0;
    let hashes = vec![
        sha1_16(&graphics_code(1, 0x11)),
        sha1_16(&graphics_code(5, 0x22)),
        sha1_16(&graphics_code(5, 0x33)),
    ];
    (
        vec![
            ("alpha.Nin_NX_NVN.zs".to_owned(), zstd(&alpha)),
            ("beta.Nin_NX_NVN.zs".to_owned(), zstd(&beta)),
        ],
        hashes,
    )
}

/// A sibling group's `manifest.tsv` naming the given code hashes (column 11).
fn known_manifest(hashes: &[&str]) -> String {
    let mut text = String::from(
        "id\tstage\tcode_off\tcode_size\tctrl_off\tctrl_size\tprogram_start\tprogram_bytes\t\
         const_off\tconst_size\tcode_sha1_16\tcode_file\tctrl_file\n",
    );
    for (i, hash) in hashes.iter().enumerate() {
        text.push_str(&format!(
            "known/v{i}\tvertex\t0x0\t0x0\t0x0\t0x0\t0x0\t0x0\t0x0\t0x0\t{hash}\tcode_{hash}.bin\tctrl_{hash}.bin\n"
        ));
    }
    text
}

// ---------------------------------------------------------------------------------------------------
// comparisons against the recorded Python output

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/maxwell")
}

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
/// `<output name>.hex`; `manifest.tsv` is text and is kept as it is. Anything else in a recorded
/// directory is a mistake.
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

fn compare_dirs(got: &Path, want: &Path) {
    let want_files = expected_output_names(want);
    let got_files = files_in(got);
    assert_eq!(
        got_files,
        want_files,
        "{} wrote a different file set than {}",
        got.display(),
        want.display()
    );
    for file in want_files {
        let got_bytes = fs::read(got.join(&file)).unwrap();
        if file == "manifest.tsv" {
            let want_bytes = fs::read(want.join(&file)).unwrap();
            assert_eq!(
                to_lf(got_bytes),
                to_lf(want_bytes),
                "{}: manifest.tsv differs",
                got.display()
            );
        } else {
            let hex_path = want.join(format!("{file}.hex"));
            let want_bytes = decode_hex(&hex_path);
            assert_eq!(
                got_bytes,
                want_bytes,
                "{}: {file} differs from {}",
                got.display(),
                hex_path.display()
            );
        }
    }
}

#[test]
fn exefs_matches_the_recorded_python_output_and_skips_the_known_block() {
    let (image, hashes) = exefs_main();
    let scratch = tempfile::tempdir().unwrap();
    let repo = scratch.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let main = scratch.path().join("main.bin");
    fs::write(&main, &image).unwrap();

    let out = repo.join("private/oracle/exefs");
    let known = repo.join("private/oracle/known");
    fs::create_dir_all(&known).unwrap();
    fs::write(known.join("manifest.tsv"), known_manifest(&[&hashes[1]])).unwrap();

    let outcome =
        exefs::extract_in(&repo, &main, &out).unwrap_or_else(|error| panic!("exefs: {error}"));
    compare_dirs(&out, &fixture_dir().join("exefs_blocks"));
    assert_eq!(outcome.written, 2, "the known block was not skipped");
    assert!(
        !out.join(format!("code_{}.bin", hashes[1])).exists(),
        "the block known from the sibling group was written anyway"
    );
}

#[test]
fn model_matches_the_recorded_python_output_and_skips_the_known_block() {
    let (archives, hashes) = model_archives();
    let scratch = tempfile::tempdir().unwrap();
    let repo = scratch.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let models = scratch.path().join("Model");
    fs::create_dir_all(&models).unwrap();
    for (name, data) in &archives {
        fs::write(models.join(name), data).unwrap();
    }
    let root = repo.join("private/oracle");
    let known = root.join("known");
    fs::create_dir_all(&known).unwrap();
    fs::write(known.join("manifest.tsv"), known_manifest(&[&hashes[2]])).unwrap();

    let outcome = model::extract_in(&repo, &models, &root, 2)
        .unwrap_or_else(|error| panic!("model: {error}"));
    compare_dirs(&root.join("model"), &fixture_dir().join("model"));
    assert_eq!(
        outcome.rows, 2,
        "the shared block was not written exactly once"
    );
    assert!(
        !root
            .join("model")
            .join(format!("code_{}.bin", hashes[2]))
            .exists(),
        "the block known from another group was written anyway"
    );
}

#[test]
fn model_output_does_not_depend_on_the_number_of_threads() {
    let (archives, _) = model_archives();
    let scratch = tempfile::tempdir().unwrap();
    let repo = scratch.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let models = scratch.path().join("Model");
    fs::create_dir_all(&models).unwrap();
    // More archives than one batch, the same two files under different names.
    for n in 0..70 {
        let (_, data) = &archives[n % 2];
        fs::write(models.join(format!("m{n:02}.Nin_NX_NVN.zs")), data).unwrap();
    }
    let run = |name: &str, jobs: usize| {
        let root = repo.join("private").join(name);
        let outcome = model::extract_in(&repo, &models, &root, jobs).unwrap();
        (fs::read(root.join("model/manifest.tsv")).unwrap(), outcome)
    };
    let (one, first) = run("one", 1);
    let (many, second) = run("many", 4);
    assert_eq!(one, many, "manifest.tsv depends on the thread count");
    assert_eq!(first.rows, second.rows);
    assert_eq!(first.notes.len(), second.notes.len());
}

#[test]
fn ambiguous_control_sections_are_skipped_with_a_note() {
    let code = exefs_code(false, 1, 0x11, 0x20, 0x10);
    let first = control_section(false, 0x20, 0x10, 0x200);
    // The finder compares +0x6f8..+0x70c and +0x748..+0x758 of the 0x880-byte region: differ in
    // the second range only.
    let mut first_region = vec![0u8; 0x880];
    first_region[..0x710].copy_from_slice(&first);
    let mut second_region = first_region.clone();
    second_region[0x748..0x758].fill(0xaa);

    let mut image = Vec::new();
    image.extend_from_slice(&first_region);
    image.extend_from_slice(&second_region);
    image.extend_from_slice(&code);
    image.extend_from_slice(&[0xffu8; 0x500]);

    let (found, notes) = exefs::find(&image);
    assert!(found.is_empty(), "an ambiguous block was extracted");
    assert_eq!(notes.len(), 1, "expected one disagreement note: {notes:?}");
    assert!(
        notes[0].contains("control sections that disagree, skipped"),
        "unexpected note: {}",
        notes[0]
    );
}

/// Writes the synthetic inputs to `target/maxwell-fixtures/` so the Python oracle can record the
/// expected output once. Ignored: run it by hand with
/// `cargo test --test maxwell_exefs_model -- --ignored write_fixtures`.
#[test]
#[ignore]
fn write_fixtures() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/maxwell-fixtures");
    let (image, hashes) = exefs_main();
    fs::create_dir_all(dir.join("exefs/known")).unwrap();
    fs::write(dir.join("exefs/main.bin"), &image).unwrap();
    fs::write(
        dir.join("exefs/known/manifest.tsv"),
        known_manifest(&[&hashes[1]]),
    )
    .unwrap();

    let (archives, hashes) = model_archives();
    fs::create_dir_all(dir.join("model/Model")).unwrap();
    fs::create_dir_all(dir.join("model/known")).unwrap();
    for (name, data) in &archives {
        fs::write(dir.join("model/Model").join(name), data).unwrap();
    }
    fs::write(
        dir.join("model/known/manifest.tsv"),
        known_manifest(&[&hashes[2]]),
    )
    .unwrap();
    eprintln!("wrote synthetic inputs to {}", dir.display());
}
