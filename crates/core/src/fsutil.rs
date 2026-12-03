// SPDX-License-Identifier: MIT
// Copyright (c) 2026 iannitram
//! File-tree helpers shared by the game packers and the Mac assembler: read-only and writable
//! trees, a streaming SHA-256, the git work tree check and a filtered tree copy.

use crate::error::Result;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Remove the write bits of `dir` and everything under it.
pub(crate) fn make_read_only_recursive(dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            make_read_only_recursive(&path)?;
        } else {
            set_read_only(&path)?;
        }
    }
    set_read_only(dir)?;
    Ok(())
}

pub(crate) fn set_read_only(path: &Path) -> Result<()> {
    let mut perms = fs::metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perms.set_mode(perms.mode() & !0o222);
    }
    #[cfg(not(unix))]
    {
        perms.set_readonly(true);
    }
    fs::set_permissions(path, perms)?;
    Ok(())
}

/// Make `dir` writable, then delete it. A missing folder is not an error.
pub(crate) fn remove_tree_writable(dir: &Path) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    make_writable_recursive(dir)?;
    fs::remove_dir_all(dir)?;
    Ok(())
}

pub(crate) fn make_writable_recursive(dir: &Path) -> Result<()> {
    set_writable(dir)?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            make_writable_recursive(&path)?;
        } else {
            set_writable(&path)?;
        }
    }
    Ok(())
}

pub(crate) fn set_writable(path: &Path) -> Result<()> {
    let mut perms = fs::metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perms.set_mode(perms.mode() | 0o200);
    }
    #[cfg(not(unix))]
    {
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
    }
    fs::set_permissions(path, perms)?;
    Ok(())
}

/// Size and lowercase hex SHA-256 of a file, read in 64 KiB blocks.
pub(crate) fn size_and_sha256(path: &Path) -> Result<(u64, String)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size = size.saturating_add(n as u64);
        hasher.update(&buf[..n]);
    }
    Ok((size, format!("{:x}", hasher.finalize())))
}

/// Copy `from` to `to` and return the lowercase hex SHA-256 of what was copied, reading the
/// source once: a 10 GB pak is copied and hashed in one pass, not copied and then read again.
/// The permissions carry over as `std::fs::copy` does.
pub(crate) fn copy_and_sha256(from: &Path, to: &Path) -> Result<String> {
    let mut source = File::open(from)?;
    let mut target = File::create(to)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = source.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        std::io::Write::write_all(&mut target, &buf[..n])?;
    }
    drop(target);
    std::fs::set_permissions(to, source.metadata()?.permissions())?;
    Ok(format!("{:x}", hasher.finalize()))
}

/// Lowercase hex SHA-256 of `bytes`.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The work tree `path` is in, if any: the nearest folder above it that holds `.git` (a
/// folder, or a file for a linked work tree). It reads the disk only, so it needs no git: the
/// Mac assembler, which may run where git is not installed, asks it.
pub(crate) fn git_work_tree(path: &Path) -> Option<PathBuf> {
    let path = std::path::absolute(path).ok()?;
    path.ancestors()
        .find(|folder| folder.join(".git").exists())
        .map(Path::to_path_buf)
}

/// What asking git about a folder came to.
pub(crate) enum GitTree {
    Inside,
    Outside,
    /// Git could not answer; what it said, if anything.
    Unknown(String),
}

/// How git is run: its arguments in, whether it succeeded with what it wrote to standard
/// output and to standard error out; `None` when it cannot be started. The prepare tests
/// and the packer tests stand in for it.
pub(crate) type GitRun<'a> = &'a mut dyn FnMut(&[&str]) -> Option<(bool, String, String)>;

/// Whether `existing` (a folder that exists) is inside a git work tree. Only git's own word
/// that this is no repository counts as outside when it fails.
pub(crate) fn git_in_work_tree(existing: &Path, run: GitRun<'_>) -> GitTree {
    let folder = existing.display().to_string();
    match run(&["-C", &folder, "rev-parse", "--is-inside-work-tree"]) {
        Some((true, answer, _)) if answer.trim() == "true" => GitTree::Inside,
        Some((true, ..)) => GitTree::Outside,
        Some((false, _, error)) if error.contains("not a git repository") => GitTree::Outside,
        Some((false, _, error)) => GitTree::Unknown(error.trim().to_owned()),
        None => GitTree::Unknown(String::new()),
    }
}

/// `git_in_work_tree` with the git on this machine.
pub(crate) fn host_git_in_work_tree(existing: &Path) -> GitTree {
    git_in_work_tree(existing, &mut |args| {
        let output = std::process::Command::new("git")
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        Some((
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ))
    })
}

/// The nearest folder at or above `path` that exists, as `git -C` needs one.
pub(crate) fn nearest_existing_dir(path: &Path) -> &Path {
    let mut existing = path;
    while !existing.is_dir() {
        match existing.parent() {
            Some(parent) => existing = parent,
            None => break,
        }
    }
    existing
}

/// Copy the files of `from` into `to` (created if needed), skipping each folder `skip` names.
pub(crate) fn copy_tree_skipping(
    from: &Path,
    to: &Path,
    skip: &dyn Fn(&Path) -> bool,
) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            if skip(&path) {
                continue;
            }
            copy_tree_skipping(&path, &target, skip)?;
        } else {
            fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

/// Copy the files of `from` into `to` (created if needed), following links and leaving out
/// `.DS_Store` and anything that is neither a file nor a folder.
pub(crate) fn copy_tree_following_links(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".DS_Store" {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let meta = fs::metadata(&src_path)?;
        if meta.is_dir() {
            copy_tree_following_links(&src_path, &dst_path)?;
        } else if meta.is_file() {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

/// Append `line` and a newline to `path`, rotating the file when it reaches `max_bytes`.
///
/// Just before appending, if `path` exists and is at least `max_bytes` long, it is rotated:
/// `<stem>.<keep-1>.<ext>` is removed, the lower-numbered files shift up by one
/// (`<stem>.1.<ext>` → `<stem>.2.<ext>`, …), and `path` becomes `<stem>.1.<ext>`. The current
/// file keeps its name, so readers keep the same path. At most `keep` files remain: `path` plus
/// `<stem>.1.<ext>` .. `<stem>.(keep-1).<ext>`. For `hub.log` and `keep` 5 that is `hub.log`
/// and `hub.1.log` .. `hub.4.log`.
///
/// `keep == 0` or `keep == 1` keeps only `path`: when the file is over the limit it is removed
/// and started fresh. A missing source is skipped while shifting, but any other rename failure
/// is returned so the caller can still try to append. A missing parent folder is created.
pub fn append_line_rotating(
    path: &Path,
    line: &str,
    max_bytes: u64,
    keep: usize,
) -> std::io::Result<()> {
    if fs::metadata(path).is_ok_and(|meta| meta.len() >= max_bytes) {
        rotate(path, keep)?;
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(line.as_bytes())?;
    file.write_all(b"\n")?;
    Ok(())
}

/// Rotate `path` so that `keep` files remain: the current one plus `keep - 1` numbered ones.
fn rotate(path: &Path, keep: usize) -> std::io::Result<()> {
    if keep <= 1 {
        return match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        };
    }
    // The oldest numbered file goes first, freeing the slot the shift moves into.
    let _ = fs::remove_file(rotated_path(path, keep - 1));
    for index in (1..=keep - 2).rev() {
        rename_ignoring_missing(&rotated_path(path, index), &rotated_path(path, index + 1))?;
    }
    rename_ignoring_missing(path, &rotated_path(path, 1))
}

/// `<stem>.<index>.<ext>`, or `<stem>.<index>` when `path` has no extension.
fn rotated_path(path: &Path, index: usize) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default();
    let mut name = OsString::from(stem);
    name.push(format!(".{index}"));
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    path.with_file_name(name)
}

/// Rename `from` to `to`, clearing `to` first (Windows refuses to rename onto an existing
/// file) and treating a missing `from` as nothing to do.
fn rename_ignoring_missing(from: &Path, to: &Path) -> std::io::Result<()> {
    let _ = fs::remove_file(to);
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    fn numbered_lines(path: &Path) -> Vec<usize> {
        read(path)
            .lines()
            .map(|line| line.parse().unwrap())
            .collect()
    }

    #[test]
    fn appending_below_the_limit_grows_one_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hub.log");
        for line in ["one", "two", "three"] {
            append_line_rotating(&path, line, 1024, 5).unwrap();
        }
        assert_eq!(read(&path), "one\ntwo\nthree\n");
        assert!(!dir.path().join("hub.1.log").exists());
    }

    #[test]
    fn filling_past_the_limit_keeps_the_newest_five_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hub.log");
        for line in 0..100 {
            append_line_rotating(&path, &format!("{line:04}"), 20, 5).unwrap();
        }
        let names = [
            "hub.log",
            "hub.1.log",
            "hub.2.log",
            "hub.3.log",
            "hub.4.log",
        ];
        for name in names {
            assert!(dir.path().join(name).exists(), "{name} is missing");
        }
        assert!(!dir.path().join("hub.5.log").exists());
        let files: Vec<Vec<usize>> = names
            .iter()
            .map(|name| numbered_lines(&dir.path().join(name)))
            .collect();
        for (index, file) in files.iter().enumerate() {
            assert!(
                file.windows(2).all(|pair| pair[0] < pair[1]),
                "file {index} is out of order"
            );
        }
        // hub.log is newest, then hub.1.log down to hub.4.log.
        for pair in files.windows(2) {
            assert!(
                pair[0][0] > *pair[1].last().unwrap(),
                "the numbered files are out of order"
            );
        }
        assert_eq!(files[0].last().copied(), Some(99));
        assert!(
            !files.iter().flatten().any(|line| *line == 0),
            "the oldest lines are gone"
        );
    }

    #[test]
    fn keep_one_leaves_only_the_current_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hub.log");
        for line in 0..50 {
            append_line_rotating(&path, &format!("{line:04}"), 10, 1).unwrap();
        }
        assert!(path.exists());
        assert!(!dir.path().join("hub.1.log").exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        assert_eq!(numbered_lines(&path).last().copied(), Some(49));
    }

    #[test]
    fn appending_creates_the_parent_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("logs").join("hub.log");
        append_line_rotating(&path, "hello", 1024, 5).unwrap();
        assert_eq!(read(&path), "hello\n");
    }
}
