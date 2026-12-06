//! Tests for the Rust recompiler driver (`driver.rs`) and module stats (`stats.rs`), on a synthetic NSO of
//! hand-written instructions (no game code: M14).

use acnh_recomp::driver::{parse_pchtxt, recompile, RecompileOptions};
use acnh_recomp::stats::stats;
use std::collections::BTreeSet;
use std::path::PathBuf;

const WORDS: &[u32] = &[
    0x1400_0002, // b 0x8
    0x0000_1000, // MOD0 pointer
    0x9100_0400, // add x0, x0, #1
    0x9400_0002, // bl 0x14
    0xD65F_03C0, // ret
    0x9100_0800, // add x0, x0, #2 (0x14)
    0xD65F_03C0, // ret
];

fn synthetic_nso() -> Vec<u8> {
    let mut text = Vec::new();
    for &w in WORDS {
        text.extend_from_slice(&w.to_le_bytes());
    }
    let mut ro = vec![0u8; 0x180];
    ro[0..4].copy_from_slice(b"MOD0");
    for (i, v) in [0x40i32, 0x1004, 0x1004, -0x1000, -0x1000]
        .iter()
        .enumerate()
    {
        ro[4 + i * 4..8 + i * 4].copy_from_slice(&v.to_le_bytes());
    }

    let strings = b"\0entry\0callee\0";
    let sym_start = 0x100usize;
    let mut symbols = vec![0u8; 24];
    // entry: offset 8, size 12
    symbols.extend_from_slice(&1u32.to_le_bytes());
    symbols.push(0x12);
    symbols.push(0);
    symbols.extend_from_slice(&1u16.to_le_bytes());
    symbols.extend_from_slice(&8u64.to_le_bytes());
    symbols.extend_from_slice(&12u64.to_le_bytes());
    // callee: offset 0x14, size 8
    symbols.extend_from_slice(&7u32.to_le_bytes());
    symbols.push(0x12);
    symbols.push(0);
    symbols.extend_from_slice(&1u16.to_le_bytes());
    symbols.extend_from_slice(&0x14u64.to_le_bytes());
    symbols.extend_from_slice(&8u64.to_le_bytes());

    let str_start = sym_start + symbols.len();
    ro[sym_start..str_start].copy_from_slice(&symbols);
    ro[str_start..str_start + strings.len()].copy_from_slice(strings);

    for (k, (tag, val)) in [
        (6i64, 0x1000u64 + sym_start as u64),
        (5i64, 0x1000u64 + str_start as u64),
        (0i64, 0u64),
    ]
    .iter()
    .enumerate()
    {
        let at = 0x40 + k * 16;
        ro[at..at + 8].copy_from_slice(&tag.to_le_bytes());
        ro[at + 8..at + 16].copy_from_slice(&val.to_le_bytes());
    }

    let data = vec![0u8; 4];
    let mut header = vec![0u8; 0x100];
    header[0..4].copy_from_slice(b"NSO0");
    let mut offset = header.len() as u32;
    for (k, (addr, seg)) in [(0u32, &text), (0x1000u32, &ro), (0x2000u32, &data)]
        .iter()
        .enumerate()
    {
        let seg_len = seg.len() as u32;
        let base = 0x10 + k * 0x10;
        header[base..base + 4].copy_from_slice(&offset.to_le_bytes());
        header[base + 4..base + 8].copy_from_slice(&addr.to_le_bytes());
        header[base + 8..base + 12].copy_from_slice(&seg_len.to_le_bytes());
        header[0x60 + k * 4..0x64 + k * 4].copy_from_slice(&seg_len.to_le_bytes());
        offset += seg_len;
    }

    let mut out = header;
    out.extend_from_slice(&text);
    out.extend_from_slice(&ro);
    out.extend_from_slice(&data);
    out
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("acnh-recomp-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn parses_pchtxt_enabled_sections_and_stops() {
    let text = "\
@nsobid-1234
// comment
@flag offset_shift 0x100
@disabled
00000008 00000000
@enabled
00000008 01040091 // add x1, x0, #1
00000010 2000805200000014
@stop
00000020 FFFFFFFF
";
    let words = parse_pchtxt(text, std::path::Path::new("test.pchtxt")).unwrap();
    assert_eq!(
        words,
        vec![(0x8, 0x9100_0401), (0x10, 0x5280_0020), (0x14, 0x1400_0000),]
    );
}

#[test]
fn pchtxt_offsets_count_the_nso_header_unless_shifted() {
    let path = std::path::Path::new("test.pchtxt");
    // IPS offsets include the 0x100 byte header: 0x108 is module offset 8.
    let plain = parse_pchtxt("@enabled\n00000108 01040091\n", path).unwrap();
    assert_eq!(plain, vec![(0x8, 0x9100_0401)]);
    // `offset_shift 0x100` says the offsets are module offsets.
    let shifted = parse_pchtxt(
        "@flag offset_shift 0x100\n@enabled\n00000008 01040091\n",
        path,
    )
    .unwrap();
    assert_eq!(shifted, plain);
    // An offset inside the header cannot be a module word.
    assert!(parse_pchtxt("@enabled\n00000008 01040091\n", path).is_err());
}

#[test]
fn shipped_speedfix_headers_do_not_change_the_patch() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../prepare/recomp/acnh");
    let header_prefixes = [
        "// ACNH 60 FPS + SpeedFix, tmouh's",
        "// Source: https://github.com/tmouh/acnh-60fps",
        "// Licensed CC BY-NC 4.0",
        "// Not for commercial use",
    ];
    for name in ["speedfix-3.0.2.pchtxt", "speedfix-3.0.3.pchtxt"] {
        let path = dir.join(name);
        let text = std::fs::read_to_string(&path).unwrap();
        let mut removed = 0;
        let header_free: String = text
            .lines()
            .filter(|line| {
                let header = header_prefixes.iter().any(|p| line.starts_with(p));
                if header {
                    removed += 1;
                }
                !header
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            removed, 4,
            "{name}: the licence header lines are not as expected"
        );
        let with_header = parse_pchtxt(&text, &path).unwrap();
        let without_header = parse_pchtxt(&header_free, &path).unwrap();
        assert!(!with_header.is_empty(), "{name}: parsed no words");
        assert_eq!(
            with_header, without_header,
            "{name}: the header changed the patch"
        );
    }
}

#[test]
fn recompile_writes_headers_code_table_and_report() {
    let dir = temp_dir("basic");
    let nso = dir.join("main.nso");
    std::fs::write(&nso, synthetic_nso()).unwrap();
    let hooks = dir.join("hooks.txt");
    std::fs::write(&hooks, "0x8 # hook entry\n").unwrap();
    let out = dir.join("out");

    let opts = RecompileOptions {
        nso,
        out: out.clone(),
        name: "fixture".to_owned(),
        base: 0x40_1000_0000,
        jobs: 1,
        only: None,
        hooks: Some(hooks),
        variant: None,
    };
    let mut logs = Vec::new();
    let report = recompile(&opts, &mut |s| logs.push(s.to_owned())).unwrap();
    assert_eq!(report.functions, 3);
    assert_eq!(report.files, 1);
    assert_eq!(report.unhandled_total, 0);

    let funcs_h = std::fs::read_to_string(out.join("funcs.h")).unwrap();
    assert!(funcs_h.contains("#define NXB (NX_BASE + 0x10000000ull)"));
    assert!(funcs_h.contains("void fixture_00000008(nx::CPU& c);"));
    assert!(funcs_h.contains("void fixture_00000014(nx::CPU& c);"));

    let code = std::fs::read_to_string(out.join("code_000.cpp")).unwrap();
    assert!(code.contains("#include \"funcs.h\""));
    assert!(code.contains("nx_hook"));

    let table = std::fs::read_to_string(out.join("table.cpp")).unwrap();
    assert!(table.contains("extern const nx::ModuleInfo nx_module_fixture = {"));
    assert!(table.contains("{0x8, fixture_00000008}"));
    assert!(table.contains("{0x14, fixture_00000014}"));

    let rpt = std::fs::read_to_string(out.join("report.txt")).unwrap();
    assert!(rpt.contains("functions 3, handled"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recompile_with_variant_and_only_filter() {
    let dir = temp_dir("variant");
    let nso = dir.join("main.nso");
    std::fs::write(&nso, synthetic_nso()).unwrap();
    let pchtxt = dir.join("patch.pchtxt");
    // Patch instruction at 0x8 to `add x0, x0, #3` (0x91000c00 -> le 000c0091)
    std::fs::write(
        &pchtxt,
        "@flag offset_shift 0x100\n@enabled\n00000008 000c0091\n",
    )
    .unwrap();
    let out = dir.join("out");

    let mut only = BTreeSet::new();
    only.insert(0x8);
    let opts = RecompileOptions {
        nso,
        out: out.clone(),
        name: "fixture".to_owned(),
        base: acnh_recomp::REF_BASE,
        jobs: 2,
        only: Some(only),
        hooks: None,
        variant: Some(pchtxt),
    };
    let report = recompile(&opts, &mut |_| {}).unwrap();
    assert_eq!(report.functions, 1);

    let funcs_h = std::fs::read_to_string(out.join("funcs.h")).unwrap();
    assert!(funcs_h.contains("extern \"C\" bool nx_variant_on;"));
    assert!(funcs_h.contains("void fixture_00000014(nx::CPU& c);"));

    let code = std::fs::read_to_string(out.join("code_000.cpp")).unwrap();
    assert!(code.contains("fixture_00000008__v0"));
    assert!(code.contains("fixture_00000008__v1"));
    assert!(code.contains("if (nx_variant_on && nx_variant_ok(0x8))"));

    let table = std::fs::read_to_string(out.join("table.cpp")).unwrap();
    assert!(
        table.contains("nx::VariantRegistrar variant_registrar(\"fixture\", variant_words, 1);")
    );
    assert!(out.join("code_variant.cpp").is_file());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stats_prints_overview_and_histogram() {
    let dir = temp_dir("stats");
    let nso = dir.join("main.nso");
    std::fs::write(&nso, synthetic_nso()).unwrap();
    let mut buf = Vec::new();
    stats(&nso, &mut buf).unwrap();
    let text = String::from_utf8(buf).unwrap();
    assert!(text.contains("text 0x0+0x1c"));
    assert!(text.contains("symbols 3: imported 0, defined 2"));
    assert!(text.contains("instructions "));
    assert!(text.contains("ret"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn jobs_follow_cores_and_memory() {
    use acnh_recomp::driver::jobs_for;
    assert_eq!(jobs_for(8, 100_000), 8);
    // 4 GB free leaves room for (4096 - 1000) / 300 = 10 workers; 2 GB for 3.
    assert_eq!(jobs_for(16, 4096), 10);
    assert_eq!(jobs_for(16, 2048), 3);
    assert_eq!(jobs_for(16, 100), 1);
}

#[test]
fn stale_chunks_past_the_current_count_are_removed() {
    let dir = std::env::temp_dir().join(format!("acnh-stale-chunks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for name in [
        "code_000.cpp",
        "code_001.cpp",
        "code_002.cpp",
        "code_1000.cpp",
        "code_variant.cpp",
        "table.cpp",
        "funcs.h",
        "code_.cpp",
    ] {
        std::fs::write(dir.join(name), "x").unwrap();
    }
    acnh_recomp::driver::remove_stale_chunks(&dir, 2).unwrap();
    let mut left: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(
        left,
        [
            "code_.cpp",
            "code_000.cpp",
            "code_001.cpp",
            "code_variant.cpp",
            "funcs.h",
            "table.cpp"
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_recompile_over_an_older_one_leaves_no_higher_numbered_chunk() {
    let dir = temp_dir("stale-e2e");
    let nso = dir.join("main.nso");
    std::fs::write(&nso, synthetic_nso()).unwrap();
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    // What a run that yielded more chunks left behind.
    std::fs::write(out.join("code_001.cpp"), "old body\n").unwrap();
    std::fs::write(out.join("code_007.cpp"), "old body\n").unwrap();
    let opts = RecompileOptions {
        nso,
        out: out.clone(),
        name: "fixture".to_owned(),
        base: 0x40_1000_0000,
        jobs: 1,
        only: None,
        hooks: None,
        variant: None,
    };
    let report = recompile(&opts, &mut |_| {}).unwrap();
    assert_eq!(report.files, 1);
    assert!(out.join("code_000.cpp").is_file());
    assert!(!out.join("code_001.cpp").exists());
    assert!(!out.join("code_007.cpp").exists());
}
