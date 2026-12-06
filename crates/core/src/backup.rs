//! Island backups before an update (SPEC.md M7), in upstream's place and shape:
//! `<data root>/user/backups/<YYYYmmdd-HHMMSS>/` holding the synced files of the save folder
//! (`saves::is_synced`) at their relative paths, the 10 newest kept, so one can be restored
//! (`restore`: the Saves page's Restore) or copied back by hand. Copied from
//! iannitram/totk-universal's `backup` (MIT) by its issue.

use crate::error::{Error, Result};
use std::fs;
use std::path::{Path, PathBuf};

/// How many backups `prune` keeps after an update.
pub const KEEP: usize = 10;

/// The UTC date and time of `unix` seconds: year, month, day, hour, minute and second.
pub(crate) fn civil_utc(unix: u64) -> (i64, u32, u32, u32, u32, u32) {
    let secs = (unix % 60) as u32;
    let mins = ((unix / 60) % 60) as u32;
    let hours = ((unix / 3600) % 24) as u32;
    let days = (unix / 86400) as i64;

    // Howard Hinnant's civil date algorithm from days since 1970-01-01 (epoch)
    let z = days + 719468;
    let era = (if z >= 0 { z } else { z - 146096 }) / 146097;
    let doe = (z - era * 146097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d, hours, mins, secs)
}

/// The stamp for `unix` seconds (UTC): `YYYYmmdd-HHMMSS`, e.g. 0 is "19700101-000000".
pub fn stamp(unix: u64) -> String {
    let (year, m, d, hours, mins, secs) = civil_utc(unix);
    format!("{year:04}{m:02}{d:02}-{hours:02}{mins:02}{secs:02}")
}

fn path_to_forward_slash(path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for c in path.components() {
        match c {
            std::path::Component::Normal(s) => parts.push(s.to_str()?),
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

fn collect_files(dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, files)?;
        } else if path.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

/// The prefix of the hidden folder a backup is built in before it takes its stamp. It is not
/// stamp-shaped, so `list` and `prune` never see it.
const STAGING_PREFIX: &str = ".backup-staging-";

/// Copy every synced file under `save_dir` into `<backups>/<stamp>/` (creating folders as
/// needed) and return that folder. Files that do not sync are left out. The copy is built in
/// `<backups>/.backup-staging-<stamp>`, every copied file is read back and must match its
/// source (size and SHA-256), and only then is the folder renamed to `<stamp>`: a kill, a full
/// disk or a bad copy leaves no stamp folder, so a half-written one is never taken for a
/// backup or counted by `prune`. A staging folder left by an earlier kill is removed first
/// (one update runs at a time on a device). An existing `<backups>/<stamp>` is
/// `Error::Saves("backup <stamp> exists")` and nothing is written. A missing `save_dir` is
/// `Error::Saves("no save folder at <save_dir>")`.
pub fn backup_saves(save_dir: &Path, backups: &Path, stamp: &str) -> Result<PathBuf> {
    backup_saves_with(save_dir, backups, stamp, &mut |from, to| {
        fs::copy(from, to).map(|_| ())
    })
}

/// `backup_saves` with the file copy supplied, so a test can make one fail.
pub(crate) fn backup_saves_with(
    save_dir: &Path,
    backups: &Path,
    stamp: &str,
    copy: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<PathBuf> {
    if !save_dir.is_dir() {
        return Err(Error::Saves(format!(
            "no save folder at {}",
            save_dir.display()
        )));
    }
    let dest = backups.join(stamp);
    if dest.exists() {
        return Err(Error::Saves(format!("backup {stamp} exists")));
    }
    remove_stale_staging(backups)?;
    let staging = backups.join(format!("{STAGING_PREFIX}{stamp}"));
    fs::create_dir_all(&staging)?;
    let built = stage_copy(save_dir, &staging, copy)
        .and_then(|()| fs::rename(&staging, &dest).map_err(Error::from));
    if built.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    built.map(|()| dest)
}

/// Copy the synced files of `save_dir` into `staging` and check each copy against its source.
fn stage_copy(
    save_dir: &Path,
    staging: &Path,
    copy: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<()> {
    let mut files = Vec::new();
    collect_files(save_dir, &mut files)?;
    for file in files {
        let Ok(rel) = file.strip_prefix(save_dir) else {
            continue;
        };
        let Some(rel_str) = path_to_forward_slash(rel) else {
            continue;
        };
        if !crate::saves::is_synced(&rel_str) {
            continue;
        }
        let target = staging.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        copy(&file, &target)?;
        if crate::fsutil::size_and_sha256(&file)? != crate::fsutil::size_and_sha256(&target)? {
            return Err(Error::Saves(format!(
                "the backup of {rel_str} does not match the save (the save changed or the copy is bad)"
            )));
        }
    }
    Ok(())
}

/// Remove the staging folders an earlier, killed backup left in `backups`.
fn remove_stale_staging(backups: &Path) -> Result<()> {
    let Ok(entries) = fs::read_dir(backups) else {
        return Ok(());
    };
    for entry in entries {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(STAGING_PREFIX)
            && entry.path().is_dir()
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

/// True for a name shaped like a stamp: `YYYYmmdd-HHMMSS` (8 digits, '-', 6 digits). The
/// runtime keeps its own `<island name> <hash>/` folders and `save-link-fix/` beside the flat
/// stamps; only stamp-shaped names are ours to list or delete.
pub fn is_stamp(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 15
        && b.iter().enumerate().all(|(i, &c)| {
            if i == 8 {
                c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

/// `backup_saves` followed by `prune` to the newest `KEEP`, so a backup made for any reason
/// (an update, a save conflict) never piles up. Returns the new backup's folder.
pub fn backup_saves_pruned(save_dir: &Path, backups: &Path, stamp: &str) -> Result<PathBuf> {
    let dest = backup_saves(save_dir, backups, stamp)?;
    prune(backups, KEEP)?;
    Ok(dest)
}

/// `backup_saves_pruned` before something replaces the island here (Play anyway, keeping the
/// relay's island): `None` when this device has no save folder yet, so there is nothing to lose
/// and nothing is written. A device that has never played can then take the island from the
/// relay. Every other failure is `backup_saves_pruned`'s.
pub fn backup_before_replacing(
    save_dir: &Path,
    backups: &Path,
    stamp: &str,
) -> Result<Option<PathBuf>> {
    if !save_dir.exists() {
        return Ok(None);
    }
    backup_saves_pruned(save_dir, backups, stamp).map(Some)
}

/// The prefix of the hidden folder, beside the save folder, that a restore builds the island in
/// before it touches the save folder.
const RESTORE_STAGING_PREFIX: &str = ".restore-staging-";

/// Put the backup `name` back as the island in `save_dir` (the Saves page's Restore,
/// `docs/design/continue-screen.md`). Never loses an island:
///
/// 1. `name` must be a stamp in `backups` that holds a whole island (`saves::check_island`),
///    else `Error::Saves` and nothing is written.
/// 2. The island now in `save_dir` is backed up first as `<backups>/<stamp>` (no backup when
///    there is no save folder: nothing to lose).
/// 3. The backup's synced files are copied beside the save folder and checked against their
///    source (size and SHA-256) before anything in `save_dir` changes.
/// 4. Only then are the synced files in `save_dir` removed and the checked copies moved in.
///    Files that do not sync (`saves::is_synced`) are left where they are.
///
/// The backups are then pruned to the newest `KEEP`. Returns the backup made of the island that
/// was replaced, if there was one.
pub fn restore(
    save_dir: &Path,
    backups: &Path,
    name: &str,
    stamp: &str,
) -> Result<Option<PathBuf>> {
    let source = backups.join(name);
    if !is_stamp(name) || !source.is_dir() {
        return Err(Error::Saves(format!("no backup {name}")));
    }
    match crate::saves::check_island(&source) {
        Ok(()) => {}
        Err(Error::Saves(reason)) => {
            return Err(Error::Saves(format!(
                "backup {name} is not a whole island ({reason})"
            )))
        }
        Err(error) => return Err(error),
    }
    let kept = if save_dir.exists() {
        Some(backup_saves(save_dir, backups, stamp)?)
    } else {
        None
    };

    let staging = restore_staging(save_dir, stamp)?;
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(&staging)?;
    let staged = stage_copy(&source, &staging, &mut |from, to| {
        fs::copy(from, to).map(|_| ())
    });
    if let Err(error) = staged {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }

    let moved = replace_synced(save_dir, &staging);
    let _ = fs::remove_dir_all(&staging);
    moved?;
    prune(backups, KEEP)?;
    Ok(kept)
}

/// `<save_dir's parent>/.restore-staging-<stamp>`: on the same disk as the save folder, so the
/// checked copies move in by rename.
fn restore_staging(save_dir: &Path, stamp: &str) -> Result<PathBuf> {
    let parent = save_dir
        .parent()
        .ok_or_else(|| Error::Saves("the save folder has no parent folder".into()))?;
    Ok(parent.join(format!("{RESTORE_STAGING_PREFIX}{stamp}")))
}

/// Remove the synced files in `save_dir`, then move every file in `staging` to the same place
/// under `save_dir`.
fn replace_synced(save_dir: &Path, staging: &Path) -> Result<()> {
    fs::create_dir_all(save_dir)?;
    let mut present = Vec::new();
    collect_files(save_dir, &mut present)?;
    for file in present {
        let synced = file
            .strip_prefix(save_dir)
            .ok()
            .and_then(path_to_forward_slash)
            .is_some_and(|rel| crate::saves::is_synced(&rel));
        if synced {
            fs::remove_file(&file)?;
        }
    }
    let mut staged = Vec::new();
    collect_files(staging, &mut staged)?;
    for file in staged {
        let Ok(rel) = file.strip_prefix(staging) else {
            continue;
        };
        let target = save_dir.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&file, &target)?;
    }
    Ok(())
}

/// The backups in `backups`, by folder name, oldest first (names are stamps, which sort by
/// time). A missing `backups` folder is an empty list. Files and folders whose names are not
/// stamps (the runtime's island folders) are not listed.
pub fn list(backups: &Path) -> Result<Vec<String>> {
    if !backups.exists() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(backups)? {
        let entry = entry?;
        if entry.path().is_dir() {
            if let Ok(name) = entry.file_name().into_string() {
                if is_stamp(&name) {
                    names.push(name);
                }
            }
        }
    }
    names.sort();
    Ok(names)
}

/// Delete the oldest backups so that `keep` remain; return the deleted names, oldest first.
pub fn prune(backups: &Path, keep: usize) -> Result<Vec<String>> {
    let all = list(backups)?;
    if all.len() <= keep {
        return Ok(Vec::new());
    }
    let to_remove_count = all.len() - keep;
    let (to_remove, _) = all.split_at(to_remove_count);
    let mut removed = Vec::with_capacity(to_remove_count);
    for name in to_remove {
        fs::remove_dir_all(backups.join(name))?;
        removed.push(name.clone());
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("acnh-backup-unit-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(root: &Path, rel: &str, body: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    #[test]
    fn a_failed_copy_publishes_no_stamp_folder_and_keeps_older_backups() {
        let d = scratch("fail");
        let (saves, backups) = (d.join("device_save"), d.join("backups"));
        put(&saves, "main.dat", "m");
        put(&saves, "mainHeader.dat", "h");
        put(&backups, "20260101-000000/main.dat", "old");
        let mut copies = 0;
        let result = backup_saves_with(&saves, &backups, "20260102-000000", &mut |from, to| {
            copies += 1;
            if copies == 2 {
                return Err(std::io::Error::other("disk full"));
            }
            fs::copy(from, to).map(|_| ())
        });
        assert!(result.is_err());
        assert_eq!(list(&backups).unwrap(), ["20260101-000000"]);
        assert!(!backups.join("20260102-000000").exists());
        assert!(!backups.join(".backup-staging-20260102-000000").exists());
        assert_eq!(prune(&backups, 1).unwrap(), Vec::<String>::new());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_copy_that_does_not_match_its_source_is_refused() {
        let d = scratch("mismatch");
        let (saves, backups) = (d.join("device_save"), d.join("backups"));
        put(&saves, "main.dat", "island");
        let result = backup_saves_with(&saves, &backups, "20260102-000000", &mut |_, to| {
            fs::write(to, "isl@nd")
        });
        match result {
            Err(Error::Saves(message)) => assert!(message.contains("main.dat"), "{message}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(list(&backups).unwrap(), Vec::<String>::new());
        assert!(!backups.join(".backup-staging-20260102-000000").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    fn island(root: &Path, body: &str) {
        for file in crate::saves::REQUIRED {
            put(root, file, &format!("{body} {file}"));
        }
    }

    #[test]
    fn restore_backs_the_island_up_first_then_puts_the_backup_back() {
        let d = scratch("restore");
        let (saves, backups) = (d.join("device_save"), d.join("backups"));
        island(&saves, "now");
        put(&saves, "landname.dat", "only now");
        put(&saves, "main.dat.tmp", "not synced");
        island(&backups.join("20260101-000000"), "old");

        let kept = restore(&saves, &backups, "20260101-000000", "20260102-000000").unwrap();

        let kept = kept.unwrap();
        assert_eq!(kept, backups.join("20260102-000000"));
        assert_eq!(
            fs::read_to_string(kept.join("main.dat")).unwrap(),
            "now main.dat"
        );
        assert_eq!(
            fs::read_to_string(kept.join("landname.dat")).unwrap(),
            "only now"
        );
        for file in crate::saves::REQUIRED {
            assert_eq!(
                fs::read_to_string(saves.join(file)).unwrap(),
                format!("old {file}")
            );
        }
        // A synced file the backup does not have is gone; a file that does not sync stays.
        assert!(!saves.join("landname.dat").exists());
        assert_eq!(
            fs::read_to_string(saves.join("main.dat.tmp")).unwrap(),
            "not synced"
        );
        // The backup that was restored is still there, and no staging folder is left.
        assert_eq!(
            list(&backups).unwrap(),
            ["20260101-000000", "20260102-000000"]
        );
        assert!(!d.join(".restore-staging-20260102-000000").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn restore_onto_a_device_with_no_save_folder_makes_no_backup() {
        let d = scratch("restore-empty");
        let (saves, backups) = (d.join("device_save"), d.join("backups"));
        island(&backups.join("20260101-000000"), "old");
        assert_eq!(
            restore(&saves, &backups, "20260101-000000", "20260102-000000").unwrap(),
            None
        );
        assert_eq!(
            fs::read_to_string(saves.join("main.dat")).unwrap(),
            "old main.dat"
        );
        assert_eq!(list(&backups).unwrap(), ["20260101-000000"]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn restore_refuses_a_missing_or_partial_backup_and_writes_nothing() {
        let d = scratch("restore-refused");
        let (saves, backups) = (d.join("device_save"), d.join("backups"));
        island(&saves, "now");
        put(&backups, "20260101-000000/main.dat", "half");

        for name in ["20251231-000000", "../device_save", "20260101-000000"] {
            match restore(&saves, &backups, name, "20260102-000000") {
                Err(Error::Saves(message)) => assert!(message.contains(name), "{message}"),
                other => panic!("{name}: {other:?}"),
            }
        }
        assert_eq!(
            fs::read_to_string(saves.join("main.dat")).unwrap(),
            "now main.dat"
        );
        assert_eq!(list(&backups).unwrap(), ["20260101-000000"]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn restore_keeps_the_newest_backups_after_its_own() {
        let d = scratch("restore-prune");
        let (saves, backups) = (d.join("device_save"), d.join("backups"));
        island(&saves, "now");
        for day in 1..=KEEP {
            island(&backups.join(format!("202601{day:02}-000000")), "old");
        }
        restore(&saves, &backups, "20260105-000000", "20260201-000000").unwrap();
        let names = list(&backups).unwrap();
        assert_eq!(names.len(), KEEP);
        assert_eq!(names.last().map(String::as_str), Some("20260201-000000"));
        assert!(!names.contains(&"20260101-000000".to_owned()));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_staging_folder_from_a_killed_run_is_removed_and_never_listed() {
        let d = scratch("stale");
        let (saves, backups) = (d.join("device_save"), d.join("backups"));
        put(&saves, "main.dat", "m");
        put(&backups, ".backup-staging-20251231-000000/main.dat", "half");
        assert_eq!(list(&backups).unwrap(), Vec::<String>::new());
        assert_eq!(prune(&backups, 0).unwrap(), Vec::<String>::new());
        let made = backup_saves(&saves, &backups, "20260102-000000").unwrap();
        assert_eq!(fs::read_to_string(made.join("main.dat")).unwrap(), "m");
        assert!(!backups.join(".backup-staging-20251231-000000").exists());
        assert_eq!(list(&backups).unwrap(), ["20260102-000000"]);
        fs::remove_dir_all(&d).unwrap();
    }
}
