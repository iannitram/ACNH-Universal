//! The recompiler's jump tables on the synthetic modules of `tests/jump_tables.txt`, the cases of upstream 9dd6343
//! rewritten with invented addresses, registers and constants (#765); `prepare/recomp/recomp_test.cpp` reads the same
//! file. No game data (M14).

use acnh_recomp::analyse::analyse;
use acnh_recomp::clobbers;
use acnh_recomp::load::{Module, Symbol};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

struct Case {
    name: String,
    m: Module,
    functions: Vec<u64>,
    clobbers: BTreeMap<u64, u64>,
    expect: Vec<(u64, String, Vec<u64>)>,
}

fn hex(s: &str) -> u64 {
    u64::from_str_radix(s, 16).unwrap()
}

fn parse(text: &str) -> Vec<Case> {
    let mut cases: Vec<Case> = Vec::new();
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        if w.is_empty() || w[0] == "#" {
            continue;
        }
        match w[0] {
            "module" => cases.push(Case {
                name: w[1].to_owned(),
                m: Module {
                    name: w[1].to_owned(),
                    image: vec![0u8; 0x4000],
                    text: (0x1000, 0),
                    ro: (0x2000, 0x2000),
                    data: (0x4000, 0),
                    bss: (0x4000, 0),
                    ..Module::default()
                },
                functions: Vec::new(),
                clobbers: BTreeMap::new(),
                expect: Vec::new(),
            }),
            "symbol" => {
                let c = cases.last_mut().unwrap();
                c.m.symbols.push(Symbol {
                    name: w[1].to_owned(),
                    value: hex(w[2]),
                    size: 0,
                    r#type: 2,
                    bind: 1,
                    shndx: 1,
                });
            }
            "end" => {
                let c = cases.last_mut().unwrap();
                c.m.text = (0x1000, hex(w[1]) - 0x1000);
            }
            "bytes" | "half" => {
                let c = cases.last_mut().unwrap();
                let at = hex(w[1]) as usize;
                let size = if w[0] == "bytes" { 1 } else { 2 };
                for (k, tok) in w[2..].iter().enumerate() {
                    let v = hex(tok).to_le_bytes();
                    let p = at + size * k;
                    c.m.image[p..p + size].copy_from_slice(&v[..size]);
                }
            }
            "functions" => {
                let c = cases.last_mut().unwrap();
                c.functions.extend(w[1..].iter().map(|s| hex(s)));
            }
            "clobbers" => {
                let c = cases.last_mut().unwrap();
                let mask = w[2..]
                    .iter()
                    .map(|r| {
                        1u64 << if *r == "sp" {
                            31
                        } else {
                            r[1..].parse::<u32>().unwrap()
                        }
                    })
                    .fold(0, |a, b| a | b);
                c.clobbers.insert(hex(w[1]), mask);
            }
            "expect" => {
                let c = cases.last_mut().unwrap();
                c.expect.push((
                    hex(w[1]),
                    w[2].to_owned(),
                    w[3..].iter().map(|s| hex(s)).collect(),
                ));
            }
            _ => {
                let c = cases.last_mut().unwrap();
                let at = hex(w[0].trim_end_matches(':')) as usize;
                let insn = u32::from_str_radix(w[1], 16).unwrap();
                let n = w
                    .get(2)
                    .and_then(|s| s.strip_prefix('x'))
                    .filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|d| d.parse::<usize>().ok())
                    .unwrap_or(1);
                for k in 0..n {
                    let p = at + 4 * k;
                    c.m.image[p..p + 4].copy_from_slice(&insn.to_le_bytes());
                }
            }
        }
    }
    cases
}

#[test]
fn jump_tables_on_upstreams_made_up_modules() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/jump_tables.txt");
    let text = std::fs::read_to_string(&path).unwrap();
    let cases = parse(&text);
    assert!(!cases.is_empty(), "no cases in {}", path.display());

    let mut failures = Vec::new();
    for case in cases {
        let an = analyse(&case.m, &mut |_| {}, &[]).expect("analyse");
        let got_functions: Vec<u64> = an.functions.iter().map(|f| f.start).collect();
        let mut ok = got_functions == case.functions;
        let masks = clobbers::analyze(&case.m, &an, None);
        for (&f, &mask) in &case.clobbers {
            ok &= masks.get(&f).copied().unwrap_or(0) == mask;
        }
        let mut details = vec![
            format!("functions {:x?}", got_functions),
            format!("clobbers {:x?}", masks),
        ];
        let text_end = case.m.text.0 + case.m.text.1;
        for (br, kind, want) in &case.expect {
            let table = an.jump_tables.get(br).cloned().unwrap_or_default();
            let window = an.jump_windows.get(br).cloned().unwrap_or_default();
            let note = an.jump_notes.get(br).cloned().unwrap_or_default();
            let this = match kind.as_str() {
                "table" => table == *want && window.is_empty() && note.is_empty(),
                "window" => {
                    let expected: Vec<u64> =
                        (*want.first().unwrap()..text_end).step_by(4).collect();
                    let want: BTreeSet<u64> = want.iter().copied().collect();
                    let got: BTreeSet<u64> = table.iter().chain(window.iter()).copied().collect();
                    window == expected && want.is_subset(&got) && note.contains("all")
                }
                "noted" => table == *want && window.is_empty() && note.contains("missing"),
                _ => {
                    let looks = note.contains("looks");
                    table.is_empty()
                        && an.unresolved_br.contains(br)
                        && looks == (kind == "unresolved")
                }
            };
            ok &= this;
            details.push(format!(
                "{br:x}: table {:x?}, window of {}, '{note}'",
                table,
                window.len()
            ));
        }
        if !ok {
            failures.push(format!(
                "FAIL {}\n       {}",
                case.name,
                details.join("\n       ")
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
