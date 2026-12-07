//! Build bundles (SPEC.md M11; docs/adr/0004-build-hubs.md): the player a hub built, as a
//! list of files with their hashes, which a hub serves and a client checks before it installs.
//! Shape from iannitram/totk-universal's `bundle` (MIT).
//! Implementation copied from totk-universal's bundle module.
//!
//! A bundle never holds game data: not the game folder, not what is made from it (the game
//! library, `romfs.pak`, `spirv.pak`, `gen/`), not a save. `is_forbidden` is checked for every
//! file. The game data a prepare made goes to my own devices separately, over the paired home
//! network connection only (`hub`, the game-data transfer), never in a bundle.

use crate::error::{Error, Result};
use crate::platform::Os;
use std::fs;
use std::path::{Path, PathBuf};

/// One file of a build, its path relative to the build folder (with `/`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleFile {
    pub path: String,
    pub size: u64,
    /// Lowercase hex SHA-256 of the file.
    pub sha256: String,
}

/// A finished player build for one target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    pub target: Os,
    /// The game version it was built for ("3.0.2").
    pub version: String,
    /// The commit of this repo it was built from.
    pub commit: String,
    /// `build_id`: names this exact set of files.
    pub build_id: String,
    /// Sorted by `path`.
    pub files: Vec<BundleFile>,
}

/// The entries at the top of an install that belong to the device, not the build: never
/// bundled, and kept from the old install by `install`: `root` is the data root (the island,
/// `config.ini`, the fan mods, and the game data a prepare made), `logs` the launcher's logs.
pub const DEVICE_OWNED: &[&str] = &["root", "logs"];

/// What `install` carries from the old install into the new one: the `DEVICE_OWNED` entries and
/// `game`, the contained game a pull from a hub put beside the player (#358). `game` is not
/// device-owned for bundling: a build folder holding one is still refused, never skipped.
const KEPT_ON_INSTALL: &[&str] = &["root", "logs", "game"];

/// The launcher, its command-line tool and the artwork its Steam shortcut is made from, when
/// they sit in the install folder beside the player (a Steam shortcut made from there names
/// `install/acnh-app`). A bundle may not carry them, so `install` moves each one the new build
/// lacks from the old install into the new one, at the same path; one the new build carries
/// replaces it there. A pull never deletes the launcher a shortcut points at.
pub const LAUNCHER_FILES: &[&str] = &[
    "acnh-app",
    "acnh-app.exe",
    "acnh-universal",
    "acnh-universal.exe",
    "acnhrecomp.png",
    "acnhrecomp.ico",
];

/// True when a path (relative, with `/`) must never be in a bundle: a file name ending, in any
/// case, in `.nsp`, `.xci`, `.nca`, `.nsz`, `.xcz`, `.nso`, `.pak` or `.keys`; a file whose
/// name starts with `lib` and contains `_game.` (the game library); any path with a part
/// `exefs`, `romfs`, `aoc`, `gen`, `game`, `device_save` or `backups`, unless it is under
/// `mods/` (the fan mods a desktop build carries); or anything whose first part is in
/// `DEVICE_OWNED`.
pub fn is_forbidden(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    let parts: Vec<_> = lower.split('/').collect();
    let Some(name) = parts.last() else {
        return false;
    };
    let fan_mod = parts.first() == Some(&"mods");

    [
        ".nsp", ".xci", ".nca", ".nsz", ".xcz", ".nso", ".pak", ".keys",
    ]
    .iter()
    .any(|suffix| name.ends_with(suffix))
        || (name.starts_with("lib") && name.contains("_game."))
        || (!fan_mod
            && parts.iter().any(|part| {
                matches!(
                    *part,
                    "exefs" | "romfs" | "aoc" | "gen" | "game" | "device_save" | "backups"
                )
            }))
        || DEVICE_OWNED
            .iter()
            .any(|owned| parts.first().is_some_and(|part| part == owned))
}

/// The bundle as text, one item per line, each line ending in `\n`: `acnh-bundle 1`,
/// `target <os key>`, `version <version>`, `commit <commit>`, `build <build_id>`, then one
/// `file <size> <sha256> <path>` line per file in order.
pub fn to_text(b: &Bundle) -> String {
    let mut text = format!(
        "acnh-bundle 1\ntarget {}\nversion {}\ncommit {}\nbuild {}\n",
        b.target.key(),
        b.version,
        b.commit,
        b.build_id
    );
    for file in &b.files {
        text.push_str(&format!(
            "file {} {} {}\n",
            file.size, file.sha256, file.path
        ));
    }
    text
}

/// Reads `to_text`'s format back. Any other first line, a missing or out-of-order header
/// line, an unknown os key, a number that does not parse, or a sha256 that is not 64 lowercase
/// hex digits is `Error::Hub("bad bundle line <n>: <the line>")` (n from 1); a forbidden path
/// is `Error::Hub("refusing to bundle <path>: game data and saves never go in a bundle")`.
pub fn from_text(text: &str) -> Result<Bundle> {
    let lines: Vec<_> = text.lines().collect();
    let bad_line = |index: usize| {
        Error::Hub(format!(
            "bad bundle line {}: {}",
            index + 1,
            lines.get(index).copied().unwrap_or("")
        ))
    };

    if lines.first().copied().unwrap_or("") != "acnh-bundle 1" {
        return Err(bad_line(0));
    }

    let target_line = lines.get(1).copied().unwrap_or("");
    let target = target_line
        .strip_prefix("target ")
        .and_then(Os::from_key)
        .ok_or_else(|| bad_line(1))?;

    let version_line = lines.get(2).copied().unwrap_or("");
    let version = version_line
        .strip_prefix("version ")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| bad_line(2))?
        .to_string();

    let commit_line = lines.get(3).copied().unwrap_or("");
    let commit = commit_line
        .strip_prefix("commit ")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| bad_line(3))?
        .to_string();

    let build_line = lines.get(4).copied().unwrap_or("");
    let build_id = build_line
        .strip_prefix("build ")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| bad_line(4))?
        .to_string();

    let mut files = Vec::new();
    for (index, line) in lines.iter().enumerate().skip(5) {
        let fields: Vec<_> = line.splitn(4, ' ').collect();
        let parsed = if fields.len() == 4 && fields[0] == "file" {
            fields[1].parse::<u64>().ok().and_then(|size| {
                let sha256 = fields[2];
                let path = fields[3];
                (sha256.len() == 64
                    && sha256
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                    && !path.is_empty())
                .then(|| (size, sha256.to_string(), path.to_string()))
            })
        } else {
            None
        };
        let Some((size, sha256, path)) = parsed else {
            return Err(bad_line(index));
        };
        if is_forbidden(&path) {
            return Err(Error::Hub(format!(
                "refusing to bundle {path}: game data and saves never go in a bundle"
            )));
        }
        files.push(BundleFile { path, size, sha256 });
    }

    Ok(Bundle {
        target,
        version,
        commit,
        build_id,
        files,
    })
}

/// The bundle of a build folder: every file under `dir` (recursively; folders themselves are
/// not listed), skipping anything in `DEVICE_OWNED`; a forbidden file is the `from_text`
/// refusal error. `build_id` is the first 16 hex digits of the SHA-256 of all the
/// `file <size> <sha256> <path>\n` lines joined in order.
pub fn manifest(dir: &Path, target: Os, version: &str, commit: &str) -> Result<Bundle> {
    fn walk(root: &Path, folder: &Path, files: &mut Vec<BundleFile>) -> Result<()> {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let path = entry.path();
            let relative = path.strip_prefix(root).expect("walked path is under root");
            let rel_path = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            if relative.components().count() == 1 && DEVICE_OWNED.contains(&rel_path.as_str()) {
                continue;
            }
            if entry.file_type()?.is_dir() {
                walk(root, &path, files)?;
            } else {
                if is_forbidden(&rel_path) {
                    return Err(Error::Hub(format!(
                        "refusing to bundle {rel_path}: game data and saves never go in a bundle"
                    )));
                }
                let bytes = fs::read(&path)?;
                files.push(BundleFile {
                    path: rel_path,
                    size: bytes.len() as u64,
                    sha256: crate::fsutil::sha256_hex(&bytes),
                });
            }
        }
        Ok(())
    }

    let mut files = Vec::new();
    walk(dir, dir, &mut files)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let lines = files
        .iter()
        .map(|file| format!("file {} {} {}\n", file.size, file.sha256, file.path))
        .collect::<String>();
    let build_id = crate::fsutil::sha256_hex(lines.as_bytes())[..16].to_string();
    Ok(Bundle {
        target,
        version: version.to_string(),
        commit: commit.to_string(),
        build_id,
        files,
    })
}

/// Checks every file of `b` in `dir` for its size and hash, in order; the first that is
/// missing or differs is `Error::Hub("<path> does not match the bundle")`. Files in `dir`
/// that the bundle does not list are ignored.
pub fn verify(b: &Bundle, dir: &Path) -> Result<()> {
    for file in &b.files {
        let path: PathBuf = dir.join(&file.path);
        let matches = fs::read(path).ok().is_some_and(|bytes| {
            bytes.len() as u64 == file.size && crate::fsutil::sha256_hex(&bytes) == file.sha256
        });
        if !matches {
            return Err(Error::Hub(format!(
                "{} does not match the bundle",
                file.path
            )));
        }
    }
    Ok(())
}

/// A cheap `verify`: every file of `b` in `dir` exists with the listed size, with no file read
/// or hashed. The first that is missing or differs is `Error::Hub("<path> does not match the
/// bundle")`.
pub fn check_sizes(b: &Bundle, dir: &Path) -> Result<()> {
    for file in &b.files {
        let matches = fs::metadata(dir.join(&file.path))
            .ok()
            .is_some_and(|meta| meta.is_file() && meta.len() == file.size);
        if !matches {
            return Err(Error::Hub(format!(
                "{} does not match the bundle",
                file.path
            )));
        }
    }
    Ok(())
}

/// `<install_dir>.old`: where the previous install waits while a new one is swapped in.
fn old_dir_of(install_dir: &Path) -> PathBuf {
    let mut name = install_dir.as_os_str().to_os_string();
    name.push(".old");
    PathBuf::from(name)
}

/// Finishes or undoes an install a kill interrupted, so the island is never lost:
/// - `<install_dir>.old` without `install_dir` (killed between the two renames): the old
///   install is renamed back.
/// - `<install_dir>.old` beside a new `install_dir` (killed while the device-owned entries
///   moved across): each `DEVICE_OWNED` entry still in `.old` and missing from `install_dir`
///   is moved over; `.old` is deleted only when none is left in it. An entry present in both
///   is kept as `<entry>.recovered-N` in `install_dir`, never deleted. Each `LAUNCHER_FILES`
///   entry in `.old` that `install_dir` lacks is moved over too; one `install_dir` has (the new
///   build carried it) is left in `.old` and deleted with it.
///
/// Without a `.old` this does nothing.
pub fn recover_install(install_dir: &Path) -> Result<()> {
    let old_dir = old_dir_of(install_dir);
    if !old_dir.exists() {
        return Ok(());
    }
    if !install_dir.exists() {
        fs::rename(&old_dir, install_dir)?;
        return Ok(());
    }
    for &entry in KEPT_ON_INSTALL {
        let from = old_dir.join(entry);
        if !from.exists() {
            continue;
        }
        let mut to = install_dir.join(entry);
        let mut n = 0u32;
        while to.exists() {
            // The new install already has its own (a run since the kill made one): keep both.
            n += 1;
            to = install_dir.join(format!("{entry}.recovered-{n}"));
        }
        fs::rename(&from, &to)?;
    }
    for &entry in LAUNCHER_FILES {
        let (from, to) = (old_dir.join(entry), install_dir.join(entry));
        // `symlink_metadata`: a launcher linked into the install moves as the link it is.
        if fs::symlink_metadata(&from).is_ok() && fs::symlink_metadata(&to).is_err() {
            // A rename, not a copy: a running launcher keeps running (Windows allows moving a
            // running exe within its volume, and Unix keeps the same inode).
            fs::rename(&from, &to)?;
        }
    }
    fs::remove_dir_all(&old_dir)?;
    Ok(())
}

/// Sets each bundled file's mode by its content: `0o700` when it starts with an ELF
/// header, a Mach-O header (thin or fat/universal) or `#!`, `0o600` otherwise. Only the
/// owner's bits are set. A file that is not a regular file (a symlink, say) is skipped.
#[cfg(unix)]
fn set_modes(staged: &Path, files: &[BundleFile]) -> Result<()> {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;

    fn is_executable(header: &[u8; 4]) -> bool {
        const MAGICS: [&[u8; 4]; 6] = [
            b"\x7fELF",
            b"\xfe\xed\xfa\xce",
            b"\xfe\xed\xfa\xcf",
            b"\xce\xfa\xed\xfe",
            b"\xcf\xfa\xed\xfe",
            b"\xca\xfe\xba\xbe",
        ];
        MAGICS.contains(&header) || header.starts_with(b"#!")
    }

    for file in files {
        let path = staged.join(&file.path);
        if !fs::symlink_metadata(&path)?.is_file() {
            continue;
        }
        let mut header = [0u8; 4];
        let executable =
            fs::File::open(&path)?.read_exact(&mut header).is_ok() && is_executable(&header);
        let mode = if executable { 0o700 } else { 0o600 };
        fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_modes(_staged: &Path, _files: &[BundleFile]) -> Result<()> {
    Ok(())
}

/// Installs a checked build: `verify(b, staged)` first (nothing changes if it fails); then
/// recover an interrupted earlier install (`recover_install`), rename `install_dir` to
/// `<install_dir>.old`, rename `staged` to `install_dir`, move each `DEVICE_OWNED` entry from
/// the old install into the new one, then each `LAUNCHER_FILES` entry the new build lacks
/// (so the launcher a Steam shortcut points at stays at its path), and delete
/// `<install_dir>.old`. With no old
/// `install_dir`, `staged` is just renamed. The island lives in `root/`, so it moves with it;
/// the update flow backs it up before this runs (M7).
/// The device-owned entries never leave the old install except into the new `install_dir`,
/// and `.old` is only deleted once it holds none of them, so a kill at any step leaves the
/// island in `.old` or in `install_dir`, and the next call to `install` or `recover_install`
/// puts it right. A failed rename of the folders undoes the step before it: the old install
/// is back in `install_dir` and `staged` still holds the new build. A failure to delete the
/// old install after the swap is not reported, and the next install removes it.
pub fn install(b: &Bundle, staged: &Path, install_dir: &Path) -> Result<()> {
    verify(b, staged)?;
    set_modes(staged, &b.files)?;
    recover_install(install_dir)?;

    if !install_dir.exists() {
        fs::rename(staged, install_dir)?;
        return Ok(());
    }

    let old_dir = old_dir_of(install_dir);
    fs::rename(install_dir, &old_dir)?;
    if let Err(error) = fs::rename(staged, install_dir) {
        let _ = fs::rename(&old_dir, install_dir);
        return Err(error.into());
    }
    // From here the new build is in place; an error leaves `.old` for the next recovery.
    recover_install(install_dir)
}
