//! End-to-end integration tests for the `acnh-universal` CLI binary (`check`, `build`, `play`,
//! `manifest`, `playlog`, `--json`, and exit-code contracts).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("acnh-cli-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

fn nibble(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'A'..=b'F' => byte - b'A' + 10,
        b'a'..=b'f' => byte - b'a' + 10,
        _ => 0,
    }
}

fn header(build_id: &str) -> Vec<u8> {
    let mut header = vec![0u8; 0x60];
    header[..4].copy_from_slice(b"NSO0");
    for (index, byte) in build_id.bytes().take(32).enumerate() {
        let shift = if index % 2 == 0 { 4 } else { 0 };
        header[0x40 + index / 2] |= nibble(byte) << shift;
    }
    header
}

fn game_folder(name: &str, build_id: &str) -> PathBuf {
    let root = temp(name);
    let exefs = root.join("exefs");
    fs::create_dir_all(&exefs).unwrap();
    fs::write(exefs.join("main"), header(build_id)).unwrap();
    for file in ["sdk", "subsdk0", "main.npdm"] {
        fs::write(exefs.join(file), b"").unwrap();
    }
    fs::create_dir_all(root.join("romfs")).unwrap();
    root
}

fn run(args: &[&str]) -> (Option<i32>, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_acnh-universal"))
        .args(args)
        .output()
        .unwrap();
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn game_path(root: &Path) -> &str {
    root.to_str().unwrap()
}

#[test]
fn check_accepts_a_known_version() {
    let root = game_folder("known", "FCD2BB238ABE99E925B4E452DF1F41F1");
    let (code, out, err) = run(&["check", "--game", game_path(&root)]);
    fs::remove_dir_all(root).unwrap();
    assert_eq!(code, Some(0), "{err}");
    assert!(out.contains("3.0.2"), "{out}");
}

#[test]
fn check_names_the_first_missing_file() {
    let root = temp("missing");
    let exefs = root.join("exefs");
    fs::create_dir_all(&exefs).unwrap();
    fs::write(exefs.join("main"), b"").unwrap();
    fs::write(exefs.join("sdk"), b"").unwrap();
    fs::write(exefs.join("subsdk0"), b"").unwrap();
    fs::create_dir_all(root.join("romfs")).unwrap();
    let (code, _, err) = run(&["check", "--game", game_path(&root)]);
    fs::remove_dir_all(root).unwrap();
    assert_eq!(code, Some(1));
    assert!(err.contains("exefs/main.npdm is missing"), "{err}");
}

#[test]
fn check_refuses_another_version_with_the_four_versions() {
    let root = game_folder("wrong", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    let (code, _, err) = run(&["check", "--game", game_path(&root)]);
    fs::remove_dir_all(root).unwrap();
    assert_eq!(code, Some(1));
    for version in ["3.0.2", "3.0.3", "2.0.7", "1.0.0"] {
        assert!(err.contains(version), "{version} missing from {err}");
    }
}

#[test]
fn json_prints_the_error_code() {
    let root = game_folder("json", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    let (code, out, _) = run(&["check", "--json", "--game", game_path(&root)]);
    fs::remove_dir_all(root).unwrap();
    assert_eq!(code, Some(1));
    assert!(out.contains("\"wrong_version\""), "{out}");
}

#[test]
fn unknown_commands_exit_2_with_usage() {
    let (code, out, err) = run(&["frobnicate"]);
    assert_eq!(code, Some(2));
    assert!(
        out.contains("usage: acnh-universal") || err.contains("usage: acnh-universal"),
        "{out}{err}"
    );
}

#[test]
fn no_command_exits_2_with_usage() {
    let (code, out, err) = run(&[]);
    assert_eq!(code, Some(2));
    assert!(
        out.contains("usage: acnh-universal") || err.contains("usage: acnh-universal"),
        "{out}{err}"
    );
}

/// A 1x1 PNG: the project icon of a fake mount, so no real image is needed.
#[cfg(unix)]
const TINY_PNG: [u8; 70] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xe0, 0xaa, 0x38, 0xf1,
    0x1f, 0x00, 0x04, 0x24, 0x02, 0x4a, 0x36, 0x33, 0xa1, 0x38, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

#[cfg(unix)]
#[test]
fn steam_add_writes_the_appimage_shortcut_with_persistent_artwork() {
    use acnh_core::platform::{AppDirs, Os, Vars};
    use acnh_core::{steam, vdf};
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let appimage = root.join("ACNH Universal.AppImage");
    let mount = root.join("mount");
    let assets = mount.join("usr/share/acnh-universal");
    fs::create_dir_all(&assets).unwrap();
    fs::write(&appimage, []).unwrap();
    fs::write(assets.join("acnhrecomp.png"), TINY_PNG).unwrap();

    let home = root.join("user");
    let data = root.join("data");
    let vars = Vars::from_lookup(Os::current(), |name| match name {
        "HOME" => Some(home.display().to_string()),
        "XDG_DATA_HOME" => Some(data.display().to_string()),
        _ => None,
    })
    .unwrap();
    let user = steam::userdata_roots(&vars)[0].join("1");
    fs::create_dir_all(&user).unwrap();
    let pgrep = root.join("pgrep");
    fs::write(&pgrep, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(pgrep, fs::Permissions::from_mode(0o755)).unwrap();

    let result = Command::new(env!("CARGO_BIN_EXE_acnh-universal"))
        .arg("steam-add")
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &data)
        .env("APPIMAGE", &appimage)
        .env("APPDIR", &mount)
        .env("PATH", root)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    drop(fs::remove_dir_all(&mount));
    // The CLI writes the artwork the app writes: the icon is the generated one, and the grid
    // folder holds every library image.
    let icon = AppDirs::new(&vars).data.join("steam-icon.png");
    let icon_image = image_size(&fs::read(&icon).unwrap());
    assert_eq!(
        icon_image,
        acnh_core::artwork::size(acnh_core::artwork::Art::Icon)
    );
    let file = user.join("config/shortcuts.vdf");
    let prev_home = std::env::var_os("HOME");
    std::env::set_var("HOME", &home);
    let expected = steam::launcher_shortcut(
        Path::new("unused"),
        Some(&appimage),
        "Animal Crossing: New Horizons",
        &icon,
    );
    match prev_home {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }
    let mut shortcuts = vec![];
    let app_id = steam::upsert(&mut shortcuts, &expected).unwrap();
    assert_eq!(vdf::read(&fs::read(file).unwrap()).unwrap(), shortcuts);
    for (art, path) in acnh_core::artwork::paths(&user, app_id) {
        assert_eq!(
            image_size(&fs::read(&path).unwrap()),
            acnh_core::artwork::size(art),
            "{art:?}"
        );
    }
}

/// The width and height a PNG's header gives.
#[cfg(unix)]
fn image_size(png: &[u8]) -> (u32, u32) {
    let number = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
    (number(16), number(20))
}

#[cfg(unix)]
#[test]
fn steam_add_treats_a_missing_pgrep_as_steam_running() {
    use acnh_core::platform::{Os, Vars};
    use acnh_core::steam;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let appimage = root.join("ACNH Universal.AppImage");
    fs::write(&appimage, []).unwrap();
    let home = root.join("user");
    let data = root.join("data");
    let vars = Vars::from_lookup(Os::current(), |name| match name {
        "HOME" => Some(home.display().to_string()),
        "XDG_DATA_HOME" => Some(data.display().to_string()),
        _ => None,
    })
    .unwrap();
    let user = steam::userdata_roots(&vars)[0].join("1");
    fs::create_dir_all(&user).unwrap();
    let empty_path = root.join("no-programs");
    fs::create_dir_all(&empty_path).unwrap();

    let result = Command::new(env!("CARGO_BIN_EXE_acnh-universal"))
        .arg("steam-add")
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &data)
        .env("APPIMAGE", &appimage)
        .env("PATH", &empty_path)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("Desktop Mode"),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!user.join("config/shortcuts.vdf").exists());
}

#[test]
fn help_exits_0_for_check_and_build_without_a_game() {
    for command in ["check", "build"] {
        let (code, out, _) = run(&[command, "--help"]);
        assert_eq!(code, Some(0), "{command}");
        assert!(out.contains("usage:"), "{out}");
        let (code, _, _) = run(&["--help", command]);
        assert_eq!(code, Some(0), "{command}");
        let (code, out, _) = run(&[command]);
        assert_eq!(code, Some(2), "{command} without --game is a usage error");
        assert!(out.contains("--game <folder> is needed"), "{out}");
    }
}

fn skip_space(line: &[u8], mut i: usize) -> usize {
    while i < line.len() && line[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// A quoted JSON string from `i`: its raw text with quotes, and where it ends.
fn read_quoted(line: &[u8], i: usize) -> Option<(String, usize)> {
    if line.get(i) != Some(&b'"') {
        return None;
    }
    let mut j = i + 1;
    while j < line.len() {
        match line[j] {
            b'\\' => j = (j + 2).min(line.len()),
            b'"' => {
                let raw = std::str::from_utf8(&line[i..=j]).ok()?.to_owned();
                return Some((raw, j + 1));
            }
            _ => j += 1,
        }
    }
    None
}

/// One JSON object line's fields, in order: the key unquoted, the value as written.
fn json_fields(line: &str) -> Option<Vec<(String, String)>> {
    let bytes = line.as_bytes();
    let mut i = skip_space(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    let mut fields = Vec::new();
    loop {
        i = skip_space(bytes, i);
        if bytes.get(i) == Some(&b'}') {
            i += 1;
            break;
        }
        let (key, next) = read_quoted(bytes, i)?;
        let key = key[1..key.len() - 1].to_owned();
        i = skip_space(bytes, next);
        if bytes.get(i) != Some(&b':') {
            return None;
        }
        i = skip_space(bytes, i + 1);
        let (value, next) = if bytes.get(i) == Some(&b'"') {
            read_quoted(bytes, i)?
        } else {
            let start = i;
            while i < bytes.len() && bytes[i] != b',' && bytes[i] != b'}' {
                i += 1;
            }
            (
                std::str::from_utf8(&bytes[start..i])
                    .ok()?
                    .trim()
                    .to_owned(),
                i,
            )
        };
        fields.push((key, value));
        i = skip_space(bytes, next);
        match bytes.get(i) {
            Some(&b',') => i += 1,
            Some(&b'}') => {
                i += 1;
                break;
            }
            _ => return None,
        }
    }
    if skip_space(bytes, i) != bytes.len() {
        return None;
    }
    Some(fields)
}

const PLAYLOG_KEYS: [&str; 7] = ["time", "part", "day", "place", "result", "fps", "note"];

fn playlog_keys(fields: &[(String, String)]) -> Vec<&str> {
    fields.iter().map(|(key, _)| key.as_str()).collect()
}

#[test]
fn playlog_appends_one_json_line_per_run() {
    let root = temp("playlog");
    let execute = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_acnh-universal"))
            .args(args)
            .current_dir(&root)
            .output()
            .unwrap()
    };
    let first = execute(&[
        "playlog", "--part", "a", "--day", "1", "--place", "Tent", "--result", "ok",
    ]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let second = execute(&[
        "playlog",
        "--part",
        "b",
        "--day",
        "2",
        "--place",
        "Nook's Cranny",
        "--result",
        "fail",
        "--fps",
        "30",
        "--note",
        "a note",
    ]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let text = fs::read_to_string(root.join("playlog.jsonl")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    for line in &lines {
        let fields = json_fields(line).unwrap_or_else(|| panic!("not a JSON object: {line}"));
        assert_eq!(playlog_keys(&fields), PLAYLOG_KEYS, "{line}");
    }
    let first_fields = json_fields(lines[0]).unwrap();
    assert_eq!(first_fields[5].1, "null", "{text}");
    let second_fields = json_fields(lines[1]).unwrap();
    assert_eq!(second_fields[5].1, "30", "{text}");
    assert_eq!(second_fields[6].1, "\"a note\"", "{text}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_playlog_template_has_the_writers_keys_and_valid_values() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("docs/playlog.template.jsonl");
    let text =
        fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let mut lines = 0;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        lines += 1;
        let fields = json_fields(line).unwrap_or_else(|| panic!("not a JSON object: {line}"));
        assert_eq!(playlog_keys(&fields), PLAYLOG_KEYS, "{line}");
        assert!(fields[0].1.starts_with('"'), "time is not a string: {line}");
        assert!(
            matches!(fields[1].1.as_str(), "\"a\"" | "\"b\"" | "\"c\"" | "\"d\""),
            "part is not a-d: {line}"
        );
        assert!(
            fields[2].1.parse::<u32>().is_ok(),
            "day is not a number: {line}"
        );
        assert!(
            matches!(fields[4].1.as_str(), "\"ok\"" | "\"fail\""),
            "result is not ok or fail: {line}"
        );
        assert!(
            fields[0].1.len() == 22 && fields[0].1.ends_with("Z\""),
            "time is not 20 characters ending in Z: {line}"
        );
        assert!(
            fields[5].1 == "null" || fields[5].1.parse::<u32>().is_ok(),
            "fps is not null or a number: {line}"
        );
        assert!(fields[6].1.starts_with('"'), "note is not a string: {line}");
    }
    assert!(lines > 0, "{} has no lines", path.display());
}
