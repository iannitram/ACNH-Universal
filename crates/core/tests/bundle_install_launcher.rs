//! Regression tests ensuring hub bundle installs preserve co-located `acnh-app` launcher binaries referenced by Steam shortcuts (`#68`).
// A pull never deletes the launcher beside the player (found on #68, 2026-12-07): the Steam
// shortcut made from `install/acnh-app` must still point at a launcher after
// `bundle::install`, and an install cut off partway keeps it too.
use acnh_core::bundle::{install, recover_install, Bundle, BundleFile, LAUNCHER_FILES};
use acnh_core::platform::Os;
use acnh_core::steam::{launcher_shortcut_for, write_shortcut};
use acnh_core::vdf::{self, Value};
use std::fs;
use std::path::{Path, PathBuf};

const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn file(path: &str, size: u64, sha256: &str) -> BundleFile {
    BundleFile {
        path: path.into(),
        size,
        sha256: sha256.into(),
    }
}

fn bundle(files: Vec<BundleFile>) -> Bundle {
    Bundle {
        target: Os::current(),
        version: "3.0.3".into(),
        commit: "c".into(),
        build_id: "x".into(),
        files,
    }
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("acnh-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn put(dir: &Path, rel: &str, data: &[u8]) {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, data).unwrap();
}

fn get(dir: &Path, rel: &str) -> Option<Vec<u8>> {
    fs::read(dir.join(rel)).ok()
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

#[test]
fn a_pull_keeps_the_launcher_and_its_artwork_beside_the_player() {
    let base = tmp("inst-launcher-kept");
    let (staged, dir) = (base.join("staged"), base.join("install"));
    put(&staged, "acnh", b"abc");
    put(&dir, "acnh", b"old build");
    put(&dir, "stale.bin", b"gone");
    put(&dir, "root/user/device_save/main.dat", b"island");
    for name in LAUNCHER_FILES {
        put(&dir, name, name.as_bytes());
    }

    let r = install(&bundle(vec![file("acnh", 3, ABC)]), &staged, &dir);

    let kept: Vec<_> = LAUNCHER_FILES
        .iter()
        .map(|name| (*name, get(&dir, name)))
        .collect();
    let seen = (
        get(&dir, "acnh"),
        get(&dir, "stale.bin"),
        get(&dir, "root/user/device_save/main.dat"),
        base.join("install.old").exists(),
    );
    fs::remove_dir_all(&base).unwrap();
    r.unwrap();
    for (name, data) in kept {
        assert_eq!(
            data.as_deref(),
            Some(name.as_bytes()),
            "{name} was not kept"
        );
    }
    assert_eq!(seen.0.as_deref(), Some(&b"abc"[..]));
    assert_eq!(seen.1, None, "other files of the old build still go");
    assert_eq!(seen.2.as_deref(), Some(&b"island"[..]));
    assert!(!seen.3);
}

#[test]
fn a_launcher_the_new_build_carries_replaces_the_old_one_at_the_same_path() {
    let base = tmp("inst-launcher-replaced");
    let (staged, dir) = (base.join("staged"), base.join("install"));
    let new_app = b"new launcher";
    put(&staged, "acnh", b"abc");
    put(&staged, "acnh-app", new_app);
    put(&dir, "acnh", b"old build");
    put(&dir, "acnh-app", b"old launcher");
    put(&dir, "acnh-universal", b"old cli");
    let b = bundle(vec![
        file("acnh", 3, ABC),
        file("acnh-app", new_app.len() as u64, &sha256_hex(new_app)),
    ]);

    let r = install(&b, &staged, &dir);

    let seen = (get(&dir, "acnh-app"), get(&dir, "acnh-universal"));
    let leftovers: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("recovered"))
        .collect();
    fs::remove_dir_all(&base).unwrap();
    r.unwrap();
    assert_eq!(seen.0.as_deref(), Some(&new_app[..]));
    assert_eq!(seen.1.as_deref(), Some(&b"old cli"[..]));
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn an_install_cut_off_after_the_swap_still_keeps_the_launcher() {
    let base = tmp("inst-launcher-recover");
    let (dir, old) = (base.join("install"), base.join("install.old"));
    // Killed after `staged -> install`: the launcher is still only in `.old`.
    put(&dir, "acnh", b"abc");
    put(&old, "acnh", b"old build");
    put(&old, "acnh-app", b"launcher");
    put(&old, "acnhrecomp.png", b"picture");
    put(&old, "root/user/device_save/main.dat", b"island");

    let r = recover_install(&dir);

    let seen = (
        get(&dir, "acnh-app"),
        get(&dir, "acnhrecomp.png"),
        get(&dir, "root/user/device_save/main.dat"),
        old.exists(),
    );
    fs::remove_dir_all(&base).unwrap();
    r.unwrap();
    assert_eq!(seen.0.as_deref(), Some(&b"launcher"[..]));
    assert_eq!(seen.1.as_deref(), Some(&b"picture"[..]));
    assert_eq!(seen.2.as_deref(), Some(&b"island"[..]));
    assert!(!seen.3);
}

/// The `Exe` of the one shortcut in `<userdata>/<user>/config/shortcuts.vdf`, unquoted.
fn shortcut_exe(user: &Path) -> PathBuf {
    let doc = vdf::read(&fs::read(user.join("config/shortcuts.vdf")).unwrap()).unwrap();
    let Value::Map(entries) = &doc[0].1 else {
        panic!("no shortcuts map");
    };
    let Value::Map(fields) = &entries[0].1 else {
        panic!("no shortcut");
    };
    fields
        .iter()
        .find_map(|(key, value)| match value {
            Value::Str(exe) if key == "Exe" => Some(PathBuf::from(exe.trim_matches('"'))),
            _ => None,
        })
        .expect("an Exe")
}

#[test]
fn the_steam_shortcut_on_the_install_launcher_still_works_after_a_pull() {
    let base = tmp("inst-launcher-steam");
    let (staged, dir, userdata) = (
        base.join("staged"),
        base.join("install"),
        base.join("userdata"),
    );
    let user = userdata.join("1234");
    fs::create_dir_all(user.join("config")).unwrap();
    let launcher_name = if cfg!(windows) {
        "acnh-app.exe"
    } else {
        "acnh-app"
    };
    put(&dir, "acnh", b"old build");
    put(&dir, launcher_name, b"launcher");
    put(&staged, "acnh", b"abc");
    // The shortcut `steam-add` writes when the launcher runs from the install folder (#68).
    let launcher = dir.join(launcher_name);
    let s = launcher_shortcut_for(
        &launcher,
        None,
        None,
        "Animal Crossing: New Horizons",
        &dir.join("acnhrecomp.png"),
    );
    write_shortcut(&userdata, &s, &[], &|| false).unwrap();
    let exe = shortcut_exe(&user);

    let r = install(&bundle(vec![file("acnh", 3, ABC)]), &staged, &dir);

    let target = fs::read(&exe).ok();
    fs::remove_dir_all(&base).unwrap();
    r.unwrap();
    assert_eq!(exe, launcher);
    assert_eq!(target.as_deref(), Some(&b"launcher"[..]));
}

/// Starts a copy of a long-running system program as `<dir>/<launcher>`, standing in for the
/// launcher that runs the pull itself.
fn run_copy_as_launcher(dir: &Path) -> (PathBuf, std::process::Child) {
    #[cfg(windows)]
    let (program, launcher, args) = (
        PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()))
            .join(r"System32\ping.exe"),
        dir.join("acnh-app.exe"),
        vec!["-n", "30", "127.0.0.1"],
    );
    #[cfg(not(windows))]
    let (program, launcher, args) = (
        PathBuf::from(if Path::new("/bin/sleep").exists() {
            "/bin/sleep"
        } else {
            "/usr/bin/sleep"
        }),
        dir.join("acnh-app"),
        vec!["30"],
    );
    fs::create_dir_all(dir).unwrap();
    fs::copy(&program, &launcher).unwrap();
    let child = std::process::Command::new(&launcher)
        .args(args)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    (launcher, child)
}

#[test]
fn a_pull_run_by_the_launcher_in_the_install_folder_keeps_it_running_in_place() {
    let base = tmp("inst-launcher-running");
    let (staged, dir) = (base.join("staged"), base.join("install"));
    put(&dir, "acnh", b"old build");
    let (launcher, mut child) = run_copy_as_launcher(&dir);
    let before = fs::read(&launcher).unwrap();
    put(&staged, "acnh", b"abc");

    let r = install(&bundle(vec![file("acnh", 3, ABC)]), &staged, &dir);

    let after = fs::read(&launcher).ok();
    let still_running = child.try_wait().unwrap().is_none();
    let old_left = base.join("install.old").exists();
    let _ = child.kill();
    let _ = child.wait();
    let _ = fs::remove_dir_all(&base);
    r.unwrap();
    assert_eq!(after.as_deref(), Some(&before[..]));
    assert!(still_running);
    assert!(!old_left);
}
