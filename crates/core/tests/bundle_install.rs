//! Integration tests for `bundle::install`: SHA-256 pre-verification, preserving device-owned `root/` saves/logs, and atomic directory swaps.
// Locked tests for bundle::install (issue 1.19; M7, M11): verify first, keep the device's
// entries (the island in root/ among them), swap the folders.
use acnh_core::bundle::{install, Bundle, BundleFile};
use acnh_core::platform::Os;
use std::fs;
use std::path::{Path, PathBuf};

const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

#[rustfmt::skip]
fn bundle() -> Bundle {
    let f = BundleFile { path: "acnh".into(), size: 3, sha256: ABC.into() };
    Bundle { target: Os::Linux, version: "3.0.2".into(), commit: "c".into(), build_id: "x".into(), files: vec![f] }
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("acnh-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn put(dir: &Path, parts: &[&str], data: &str) {
    let mut p = dir.to_path_buf();
    for x in parts {
        p.push(x);
    }
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, data).unwrap();
}

fn get(dir: &Path, parts: &[&str]) -> Option<String> {
    let mut p = dir.to_path_buf();
    for x in parts {
        p.push(x);
    }
    fs::read_to_string(p).ok()
}

#[test]
fn with_no_old_install_staged_is_just_renamed() {
    let base = tmp("inst-fresh");
    let (staged, dir) = (base.join("staged"), base.join("install"));
    put(&staged, &["acnh"], "abc");
    let r = install(&bundle(), &staged, &dir);
    let got = get(&dir, &["acnh"]);
    let (staged_left, old_left) = (staged.exists(), base.join("install.old").exists());
    fs::remove_dir_all(&base).unwrap();
    assert!(r.is_ok());
    assert_eq!(got.as_deref(), Some("abc"));
    assert!(!staged_left && !old_left);
}

#[test]
fn replaces_the_old_build_and_keeps_device_owned_entries() {
    let base = tmp("inst-swap");
    let (staged, dir) = (base.join("staged"), base.join("install"));
    put(&staged, &["acnh"], "abc");
    put(&dir, &["acnh"], "old build");
    put(&dir, &["stale.bin"], "gone");
    put(
        &dir,
        &["root", "user", "device_save", "main.dat"],
        "my island",
    );
    put(&dir, &["root", "config.ini"], "video.frame_cap = 30");
    put(&dir, &["root", "mods", "ptbr", "a.msbt"], "mod");
    put(&dir, &["logs", "last.log"], "log");
    let r = install(&bundle(), &staged, &dir);
    let seen = [
        get(&dir, &["acnh"]),
        get(&dir, &["stale.bin"]),
        get(&dir, &["root", "user", "device_save", "main.dat"]),
        get(&dir, &["root", "config.ini"]),
        get(&dir, &["root", "mods", "ptbr", "a.msbt"]),
        get(&dir, &["logs", "last.log"]),
    ];
    let (staged_left, old_left) = (staged.exists(), base.join("install.old").exists());
    fs::remove_dir_all(&base).unwrap();
    assert!(r.is_ok());
    let want = [
        Some("abc"),
        None,
        Some("my island"),
        Some("video.frame_cap = 30"),
        Some("mod"),
        Some("log"),
    ];
    assert_eq!(seen.each_ref().map(|s| s.as_deref()), want);
    assert!(!staged_left && !old_left);
}

#[test]
fn an_old_install_missing_some_device_owned_entries_is_fine() {
    let base = tmp("inst-part");
    let (staged, dir) = (base.join("staged"), base.join("install"));
    put(&staged, &["acnh"], "abc");
    put(&dir, &["root", "user", "device_save", "main.dat"], "s");
    let r = install(&bundle(), &staged, &dir);
    let seen = [
        get(&dir, &["root", "user", "device_save", "main.dat"]),
        get(&dir, &["logs", "last.log"]),
    ];
    fs::remove_dir_all(&base).unwrap();
    assert!(r.is_ok());
    assert_eq!(seen.each_ref().map(|s| s.as_deref()), [Some("s"), None]);
}

#[test]
fn a_leftover_old_folder_is_removed_first() {
    let base = tmp("inst-left");
    let (staged, dir) = (base.join("staged"), base.join("install"));
    put(&staged, &["acnh"], "abc");
    put(&dir, &["acnh"], "old build");
    put(&base.join("install.old"), &["junk"], "from an earlier run");
    let r = install(&bundle(), &staged, &dir);
    let (got, old_left) = (get(&dir, &["acnh"]), base.join("install.old").exists());
    fs::remove_dir_all(&base).unwrap();
    assert!(r.is_ok());
    assert_eq!(got.as_deref(), Some("abc"));
    assert!(!old_left);
}

#[cfg(unix)]
#[test]
fn install_sets_modes_by_file_content() {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;

    fn stage(dir: &Path, name: &str, data: &[u8]) -> BundleFile {
        let path = dir.join(name);
        fs::write(&path, data).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        BundleFile {
            path: name.into(),
            size: data.len() as u64,
            sha256: format!("{:x}", Sha256::digest(data)),
        }
    }

    let base = tmp("inst-modes");
    let (staged, dir) = (base.join("staged"), base.join("install"));
    fs::create_dir_all(&staged).unwrap();
    let files = vec![
        stage(&staged, "acnh", b"\x7fELF\x02\x01\x01\x00"),
        stage(&staged, "libfoo.so.1", b"\x7fELF\x02\x01\x01\x00"),
        stage(&staged, "run.sh", b"#!/bin/sh\necho hi\n"),
        stage(&staged, "data.txt", b"plain text\n"),
    ];
    let b = Bundle {
        target: Os::Linux,
        version: "3.0.2".into(),
        commit: "c".into(),
        build_id: "x".into(),
        files,
    };
    install(&b, &staged, &dir).unwrap();
    let mode = |name: &str| fs::metadata(dir.join(name)).unwrap().permissions().mode() & 0o777;
    let modes = [
        mode("acnh"),
        mode("libfoo.so.1"),
        mode("run.sh"),
        mode("data.txt"),
    ];
    fs::remove_dir_all(&base).unwrap();
    assert_eq!(modes, [0o700, 0o700, 0o700, 0o600]);
}

#[test]
fn a_failed_verify_changes_nothing() {
    let base = tmp("inst-bad");
    let (staged, dir) = (base.join("staged"), base.join("install"));
    put(&staged, &["acnh"], "abd");
    put(&dir, &["acnh"], "old build");
    put(&dir, &["root", "user", "device_save", "main.dat"], "s");
    let err = install(&bundle(), &staged, &dir).unwrap_err();
    let seen = [
        get(&staged, &["acnh"]),
        get(&dir, &["acnh"]),
        get(&dir, &["root", "user", "device_save", "main.dat"]),
    ];
    let old_left = base.join("install.old").exists();
    fs::remove_dir_all(&base).unwrap();
    assert_eq!(err.to_string(), "Build hub: acnh does not match the bundle");
    assert_eq!(
        seen.each_ref().map(|s| s.as_deref()),
        [Some("abd"), Some("old build"), Some("s")]
    );
    assert!(!old_left);
}

#[test]
fn a_pull_keeps_the_devices_own_logs_and_drops_any_a_hub_still_bundles() {
    use sha2::{Digest, Sha256};
    let base = tmp("inst-logs");
    let (staged, dir) = (base.join("staged"), base.join("install"));
    put(&staged, &["acnh"], "abc");
    // A hub from before #835 published its own log in the bundle.
    put(&staged, &["nx.log"], "the hub's log");
    let mut b = bundle();
    b.files.push(BundleFile {
        path: "nx.log".into(),
        size: 13,
        sha256: format!("{:x}", Sha256::digest(b"the hub's log")),
    });
    put(&dir, &["acnh"], "old build");
    put(&dir, &["nx.log"], "my log");
    put(&dir, &["nx.log.prev"], "my older log");
    put(&dir, &["nx-20261207-101500-4242.log"], "my run");
    let r = install(&b, &staged, &dir);
    let seen = [
        get(&dir, &["acnh"]),
        get(&dir, &["nx.log"]),
        get(&dir, &["nx.log.prev"]),
        get(&dir, &["nx-20261207-101500-4242.log"]),
    ];
    let old_left = base.join("install.old").exists();
    let sizes = acnh_core::bundle::check_sizes(&b, &dir);
    fs::remove_dir_all(&base).unwrap();
    assert!(r.is_ok(), "{r:?}");
    let want = [
        Some("abc"),
        Some("my log"),
        Some("my older log"),
        Some("my run"),
    ];
    assert_eq!(seen.each_ref().map(|s| s.as_deref()), want);
    assert!(!old_left);
    // The installed build still counts as whole: the log in it is the device's own.
    assert!(sizes.is_ok(), "{sizes:?}");
}

#[test]
fn a_device_without_logs_gets_none_from_the_bundle() {
    use sha2::{Digest, Sha256};
    let base = tmp("inst-nologs");
    let (staged, dir) = (base.join("staged"), base.join("install"));
    put(&staged, &["acnh"], "abc");
    put(&staged, &["nx.log.prev"], "the hub's log");
    let mut b = bundle();
    b.files.push(BundleFile {
        path: "nx.log.prev".into(),
        size: 13,
        sha256: format!("{:x}", Sha256::digest(b"the hub's log")),
    });
    let r = install(&b, &staged, &dir);
    let got = (get(&dir, &["acnh"]), dir.join("nx.log.prev").exists());
    fs::remove_dir_all(&base).unwrap();
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(got, (Some("abc".into()), false));
}
