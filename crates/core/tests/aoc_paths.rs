//! Integration tests for add-on content (`aoc/`, Happy Home Paradise DLC `1000`) discovery and preservation (`#500`).
// Add-on paths (issue #500): Happy Home Paradise is add-on 1000, and a preparation keeps
// everything already in `aoc/`. The folders are made up here: empty files and a made-up NSO
// header; no game data (M14).
use acnh_core::gamefolder::{check, EXEFS_FILES};
use acnh_core::prepare::{prepare_addons, HAPPY_HOME_INDEX};
use std::fs;
use std::path::{Path, PathBuf};

const ID_302: [u8; 16] = [
    0xFC, 0xD2, 0xBB, 0x23, 0x8A, 0xBE, 0x99, 0xE9, 0x25, 0xB4, 0xE4, 0x52, 0xDF, 0x1F, 0x41, 0xF1,
];

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "acnh-aoc-{name}-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn main_header(id: [u8; 16]) -> Vec<u8> {
    let mut h = vec![0u8; 0x60];
    h[..4].copy_from_slice(b"NSO0");
    h[0x40..0x50].copy_from_slice(&id);
    h
}

fn good(root: &Path) {
    fs::create_dir_all(root.join("exefs")).unwrap();
    for name in EXEFS_FILES {
        fs::write(root.join("exefs").join(name), b"").unwrap();
    }
    fs::write(root.join("exefs/main"), main_header(ID_302)).unwrap();
    fs::create_dir_all(root.join("romfs")).unwrap();
}

fn model(dir: &Path, name: &str, body: &[u8]) {
    fs::create_dir_all(dir.join("Model")).unwrap();
    fs::write(dir.join("Model").join(name), body).unwrap();
}

#[test]
fn kept_old_folders_are_not_addons() {
    let d = tmp("gamefolder-old");
    good(&d);
    fs::create_dir_all(d.join("aoc/1")).unwrap();
    fs::create_dir_all(d.join("aoc/1000")).unwrap();
    fs::create_dir_all(d.join("aoc/1.old")).unwrap();
    fs::create_dir_all(d.join("aoc/1000.old-2")).unwrap();
    let g = check(&d);
    fs::remove_dir_all(&d).unwrap();
    assert_eq!(g.unwrap().aoc, [d.join("aoc/1"), d.join("aoc/1000")]);
}

#[test]
fn an_unknown_index_lands_in_happy_home() {
    let d = tmp("unknown");
    let game = d.join("game/aoc");
    let out = d.join("out/aoc");
    model(&game.join("not_a_number"), "a.txt", b"a");
    let warnings = prepare_addons(&game, &out).unwrap();
    assert!(warnings.is_empty());
    assert_eq!(fs::read(out.join("1000/Model/a.txt")).unwrap(), b"a");
    assert!(game.join("not_a_number/Model/a.txt").is_file());
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn aoc_one_is_happy_home_and_stays_where_it_is() {
    let d = tmp("one");
    let game = d.join("game/aoc");
    let out = d.join("out/aoc");
    model(&game.join("1"), "a.txt", b"a");
    let warnings = prepare_addons(&game, &out).unwrap();
    assert!(warnings.is_empty());
    assert_eq!(fs::read(out.join("1000/Model/a.txt")).unwrap(), b"a");
    assert!(!out.join("1").exists());
    assert!(game.join("1/Model/a.txt").is_file());
    // Prepared again: already in place, nothing is renamed.
    prepare_addons(&game, &out).unwrap();
    assert!(!out.join("1000.old").exists());
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn aoc_1000_wins_when_both_exist() {
    let d = tmp("both");
    let game = d.join("game/aoc");
    let out = d.join("out/aoc");
    model(&game.join("1"), "one.txt", b"one");
    model(&game.join("1000"), "two.txt", b"two");
    prepare_addons(&game, &out).unwrap();
    assert_eq!(fs::read(out.join("1000/Model/two.txt")).unwrap(), b"two");
    assert!(!out.join("1000/Model/one.txt").exists());
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_bad_1000_does_not_hide_a_good_one() {
    let d = tmp("bad1000");
    let game = d.join("game/aoc");
    let out = d.join("out/aoc");
    fs::create_dir_all(game.join("1000")).unwrap();
    fs::write(game.join("1000/other.txt"), b"not an add-on").unwrap();
    model(&game.join("1"), "good.txt", b"good");
    let warnings = prepare_addons(&game, &out).unwrap();
    assert!(!warnings.is_empty());
    assert_eq!(fs::read(out.join("1000/Model/good.txt")).unwrap(), b"good");
    assert!(game.join("1000/other.txt").is_file());
    assert!(game.join("1/Model/good.txt").is_file());
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn nothing_already_in_the_output_is_deleted() {
    let d = tmp("keep");
    let game = d.join("game/aoc");
    let out = d.join("out/aoc");
    model(&game.join("1"), "good.txt", b"good");
    fs::create_dir_all(out.join("1000")).unwrap();
    fs::write(out.join("1000/keep.txt"), b"mine").unwrap();
    fs::write(out.join("notes.txt"), b"mine too").unwrap();
    prepare_addons(&game, &out).unwrap();
    assert_eq!(fs::read(out.join("1000.old/keep.txt")).unwrap(), b"mine");
    assert_eq!(fs::read(out.join("notes.txt")).unwrap(), b"mine too");
    assert_eq!(fs::read(out.join("1000/Model/good.txt")).unwrap(), b"good");
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_kept_old_source_is_not_an_addon() {
    let d = tmp("old-source");
    let game = d.join("game/aoc");
    let out = d.join("out/aoc");
    model(&game.join("1.old"), "a.txt", b"a");
    prepare_addons(&game, &out).unwrap();
    assert!(!out.join(HAPPY_HOME_INDEX.to_string()).exists());
    fs::remove_dir_all(&d).unwrap();
}
