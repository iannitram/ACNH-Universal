//! Crash-safe `save:/` transactional directory staging, `fsync` tree durability, in-play session
//! locks, and ACNH `main.dat` / `mainHeader.dat` header inspection (split from `saves.rs` in
//! issue #356).

#[allow(unused_imports)]
use super::*;

use std::collections::BTreeMap;

// ---- save_storage equivalents ---------------------------------------------------------------

pub(crate) fn flat_save(d: &Path, why: Option<&mut String>) -> bool {
    if !d.is_dir() {
        if let Some(w) = why {
            *w = String::from("folder not found");
        }
        return false;
    }
    if !d.join("main.dat").is_file() {
        if let Some(w) = why {
            *w = String::from("main.dat missing");
        }
        return false;
    }
    if !d.join("mainHeader.dat").is_file() {
        if let Some(w) = why {
            *w = String::from("mainHeader.dat missing");
        }
        return false;
    }
    if !d.join("Villager0").join("personal.dat").is_file() {
        if let Some(w) = why {
            *w = String::from("Villager0/personal.dat missing");
        }
        return false;
    }
    true
}

/// What a save folder holds. `Unknown`: it can't be listed, so it must not be taken for an empty one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holds {
    Nothing,
    Files,
    Unknown,
}

pub(crate) fn holds(d: &Path) -> Holds {
    match fs::metadata(d) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Holds::Nothing,
        Err(_) => Holds::Unknown,
        Ok(m) if !m.is_dir() => Holds::Unknown,
        Ok(_) => match fs::read_dir(d) {
            Err(_) => Holds::Unknown,
            Ok(mut rd) => match rd.next() {
                None => Holds::Nothing,
                Some(Ok(_)) => Holds::Files,
                Some(Err(_)) => Holds::Unknown,
            },
        },
    }
}

/// What user/device_save is, from one look at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InPlay {
    Present,
    None,       // there is none, nor one aside
    Aside,      // there is none, and device_save.old isn't known to be empty: recover()'s
    Unreadable, // it can't be told, or it isn't a folder
}

fn old_dir(data_root: &str) -> PathBuf {
    user_dir(data_root).join("device_save.old")
}

pub(crate) fn in_play(data_root: &str) -> InPlay {
    let dir = device_dir(data_root);
    match fs::metadata(&dir) {
        Ok(m) if m.is_dir() => InPlay::Present,
        Ok(_) => InPlay::Unreadable,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if holds(&old_dir(data_root)) == Holds::Nothing {
                InPlay::None
            } else {
                InPlay::Aside
            }
        }
        Err(_) => InPlay::Unreadable,
    }
}

/// Puts `device_save.old` back when nothing is in play. `false` when that fails, or when it can't be told whether one
/// is: nothing may start or change then, as a new island would take its place.
pub(crate) fn recover(data_root: &str, err: &mut String) -> bool {
    let dir = device_dir(data_root);
    let old = old_dir(data_root);
    match in_play(data_root) {
        InPlay::Present | InPlay::None => return true,
        InPlay::Unreadable => {
            set_err(
                err,
                format!(
                    "cannot read {} (the island in play): nothing was changed",
                    path_utf8(&dir)
                ),
            );
            return false;
        }
        InPlay::Aside => {}
    }
    let rename_err = fs::rename(&old, &dir).err();
    if in_play(data_root) != InPlay::Present {
        let why = format!(
            "cannot put {} (the island in play) back in its place{}. Nothing else was changed",
            path_utf8(&old),
            rename_err.map(|e| format!(": {e}")).unwrap_or_default()
        );
        host_log(&format!("save_storage: {why}"));
        set_err(err, why);
        return false;
    }
    let mut sync_err = String::new();
    let _ = sync_dir(dir.parent().unwrap_or(&dir), &mut sync_err);
    host_log(&format!(
        "save_storage: restored {} after an interrupted swap",
        path_utf8(&dir)
    ));
    true
}

/// Whether a save can be played (flat_save's files). `Unknown`: some of it can't be read, so it isn't known partial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Save {
    None,
    Whole,
    Partial,
    Unknown,
}

/// Relative path -> whether it is a folder. `false` when it can't be listed whole.
fn list_tree(root: &Path, out: &mut BTreeMap<PathBuf, bool>) -> bool {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, bool>) -> bool {
        let rd = match fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(_) => return false,
        };
        for entry in rd {
            let entry = match entry {
                Ok(e) => e,
                Err(_) => return false,
            };
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(_) => return false,
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let rel = match path.strip_prefix(root) {
                Ok(r) => r.to_path_buf(),
                Err(_) => return false,
            };
            if meta.is_dir() {
                out.insert(rel, true);
                if !walk(root, &path, out) {
                    return false;
                }
            } else if meta.is_file() {
                out.insert(rel, false);
            }
        }
        true
    }
    walk(root, root, out)
}

/// Reads until `buf` is full or the file ends: a short read is not the end of the file.
fn fill(f: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// Both files whole and the same.
fn same_file(a: &Path, b: &Path) -> bool {
    let mut fa = match File::open(a) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut fb = match File::open(b) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut pa = vec![0u8; 1 << 16];
    let mut pb = vec![0u8; 1 << 16];
    loop {
        let na = match fill(&mut fa, &mut pa) {
            Ok(n) => n,
            Err(_) => return false,
        };
        let nb = match fill(&mut fb, &mut pb) {
            Ok(n) => n,
            Err(_) => return false,
        };
        if na != nb || pa[..na] != pb[..nb] {
            return false;
        }
        if na < pa.len() {
            return true;
        }
    }
}

/// The same folders and files, byte by byte (links left out, as `copy_tree_inner` does). `false` when one can't be read.
pub(crate) fn same_tree(a: &Path, b: &Path) -> bool {
    let mut x = BTreeMap::new();
    let mut y = BTreeMap::new();
    if !list_tree(a, &mut x) || !list_tree(b, &mut y) || x != y {
        return false;
    }
    for (rel, is_dir) in &x {
        if !*is_dir && !same_file(&a.join(rel), &b.join(rel)) {
            return false;
        }
    }
    true
}

pub(crate) fn check_save(d: &Path) -> Save {
    match holds(d) {
        Holds::Nothing => return Save::None,
        Holds::Unknown => return Save::Unknown,
        Holds::Files => {}
    }
    let mut all = BTreeMap::new();
    if !list_tree(d, &mut all) {
        return Save::Unknown;
    }
    let needed = [
        PathBuf::from("main.dat"),
        PathBuf::from("mainHeader.dat"),
        PathBuf::from("Villager0").join("personal.dat"),
    ];
    for need in &needed {
        if all.get(need) != Some(&false) {
            return Save::Partial;
        }
    }
    for (rel, is_dir) in &all {
        if *is_dir {
            continue;
        }
        let mut f = match File::open(d.join(rel)) {
            Ok(f) => f,
            Err(_) => return Save::Unknown,
        };
        let mut byte = [0u8; 1];
        if f.read(&mut byte).is_err() {
            return Save::Unknown;
        }
    }
    Save::Whole
}

#[cfg(unix)]
fn sync_path(p: &Path, err: &mut String) -> bool {
    match File::open(p) {
        Ok(f) => match f.sync_all() {
            Ok(()) => true,
            Err(e) => {
                set_err(
                    err,
                    format!("cannot write {} to the disk: {e}", path_utf8(p)),
                );
                false
            }
        },
        Err(e) => {
            set_err(err, format!("cannot open {}: {e}", path_utf8(p)));
            false
        }
    }
}

#[cfg(windows)]
fn sync_path(p: &Path, err: &mut String) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let file = fs::OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(p);
    match file {
        // A folder or a read-only file: it can't be asked for.
        Err(_) => true,
        Ok(f) => match f.sync_all() {
            Ok(()) => true,
            // ERROR_ACCESS_DENIED / ERROR_INVALID_FUNCTION: this file system can't be asked.
            Err(e) if matches!(e.raw_os_error(), Some(5) | Some(1)) => true,
            Err(_) => {
                set_err(err, format!("cannot write {} to the disk", path_utf8(p)));
                false
            }
        },
    }
}

/// On the disk, not only in the system's memory: a power cut after this can't take it back.
pub(crate) fn sync_dir(d: &Path, err: &mut String) -> bool {
    sync_path(d, err)
}

pub(crate) fn sync_tree(d: &Path, err: &mut String) -> bool {
    let mut all = BTreeMap::new();
    if !list_tree(d, &mut all) {
        set_err(err, format!("cannot read {}", path_utf8(d)));
        return false;
    }
    for rel in all.keys() {
        if !sync_path(&d.join(rel), err) {
            return false;
        }
    }
    sync_path(d, err)
}

/// A folder of its own in user/replaced/.
fn new_kept(data_root: &str, label: &str, err: &mut String) -> Option<PathBuf> {
    let root = user_dir(data_root).join("replaced");
    if let Err(e) = fs::create_dir_all(&root) {
        set_err(err, format!("cannot create {}: {e}", path_utf8(&root)));
        return None;
    }
    let name = format!("{label}-{}-", unix_now_seconds());
    for n in 1..10000 {
        let kept = root.join(format!("{name}{n}"));
        match fs::create_dir(&kept) {
            Ok(()) => {
                let mut e1 = String::new();
                let mut e2 = String::new();
                if sync_dir(&root, &mut e1) && sync_dir(root.parent().unwrap_or(&root), &mut e2) {
                    return Some(kept);
                }
                let _ = fs::remove_dir(&kept);
                set_err(err, if e1.is_empty() { e2 } else { e1 });
                return None;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                set_err(err, format!("cannot create {}: {e}", path_utf8(&kept)));
                return None;
            }
        }
    }
    set_err(err, "cannot keep the save that would be replaced");
    None
}

/// A rename; to another disk (user/ or profiles/ can be a link), a checked copy, then the removal.
fn move_tree(from: &Path, to: &Path, err: &mut String) -> bool {
    if fs::rename(from, to).is_ok() {
        return sync_dir(to.parent().unwrap_or(to), err)
            && sync_dir(from.parent().unwrap_or(from), err);
    }
    if !copy_tree_inner(from, to, err) {
        let _ = fs::remove_dir_all(to);
        return false;
    }
    if !same_tree(from, to) {
        let _ = fs::remove_dir_all(to);
        set_err(
            err,
            format!(
                "the copy of {} isn't the same as it: nothing was changed",
                path_utf8(from)
            ),
        );
        return false;
    }
    if !sync_tree(to, err) || !sync_dir(to.parent().unwrap_or(to), err) {
        return false;
    }
    let gone = PathBuf::from(format!("{}.moved", path_utf8(from)));
    let _ = fs::remove_dir_all(&gone);
    if fs::rename(from, &gone).is_err() {
        let _ = fs::remove_dir_all(to);
        set_err(err, format!("cannot move {} aside", path_utf8(from)));
        return false;
    }
    let _ = fs::remove_dir_all(&gone);
    sync_dir(from.parent().unwrap_or(from), err)
}

/// One that a swap cut short left behind, with a save in play: deleted when it is the same as that one or as one of
/// `copies`, else kept (user/replaced/).
pub(crate) fn settle_old(data_root: &str, copies: &[PathBuf], err: &mut String) -> bool {
    let dir = device_dir(data_root);
    let old = old_dir(data_root);
    if !matches!(fs::metadata(&dir), Ok(m) if m.is_dir()) && holds(&old) != Holds::Nothing {
        set_err(
            err,
            format!(
                "{} can't be read, and {} stays: nothing was changed",
                path_utf8(&dir),
                path_utf8(&old)
            ),
        );
        return false;
    }
    match holds(&old) {
        Holds::Unknown => {
            set_err(
                err,
                format!("cannot read {}: nothing was changed", path_utf8(&old)),
            );
            return false;
        }
        Holds::Nothing => {
            // An empty folder, or none.
            return match fs::remove_dir(&old) {
                Ok(()) => true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
                Err(e) => {
                    set_err(err, format!("cannot remove {}: {e}", path_utf8(&old)));
                    false
                }
            };
        }
        Holds::Files => {}
    }
    let mut same = same_tree(&old, &dir);
    for c in copies {
        same = same || same_tree(&old, c);
    }
    if same {
        if fs::remove_dir_all(&old).is_ok() {
            return true;
        }
        set_err(err, format!("cannot remove {}", path_utf8(&old)));
        return false;
    }
    let Some(kept) = new_kept(data_root, "device_save", err) else {
        return false;
    };
    if !move_tree(&old, &kept.join("device_save"), err) {
        let _ = fs::remove_dir(&kept);
        return false;
    }
    host_log(&format!(
        "save_storage: the save in {} is kept in {}",
        path_utf8(&old),
        path_utf8(&kept)
    ));
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Swap {
    Unchanged,
    Swapped, // also when it isn't known to be on the disk yet
    Unknown, // it failed half way and couldn't be undone: nothing is in play until recover()
}

#[cfg(test)]
pub(crate) static SWAP_FAIL_AFTER_ASIDE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Puts `staging` in the place of the device save. The save that was in play is left as `device_save.old`:
/// `settle_old`, with the caller's copy of it.
pub(crate) fn swap_in(data_root: &str, staging: &Path, err: &mut String) -> Swap {
    let dir = device_dir(data_root);
    let old = old_dir(data_root);
    if !recover(data_root, err) || !settle_old(data_root, &[], err) {
        return Swap::Unchanged;
    }
    let there = |p: &Path| fs::symlink_metadata(p).is_ok();
    let now = fs::metadata(&dir);
    let had = match &now {
        Ok(m) if m.is_dir() => true,
        Ok(_) => {
            set_err(err, format!("cannot read {}", path_utf8(&dir)));
            return Swap::Unchanged;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => {
            set_err(err, format!("cannot read {}", path_utf8(&dir)));
            return Swap::Unchanged;
        }
    };
    // A rename can fail after it was done (a network drive): what is there now says it.
    let undo = || {
        if !had {
            return if there(&dir) {
                Swap::Unknown
            } else {
                Swap::Unchanged
            };
        }
        if !there(&dir) && there(&old) {
            let _ = fs::rename(&old, &dir);
        }
        if there(&dir) && !there(&old) {
            Swap::Unchanged
        } else {
            Swap::Unknown
        }
    };
    if had {
        if let Err(e) = fs::rename(&dir, &old) {
            if there(&dir) || !there(&old) {
                set_err(err, format!("cannot move the current save aside: {e}"));
                return undo();
            }
        }
    }
    #[cfg(test)]
    if SWAP_FAIL_AFTER_ASIDE.swap(false, std::sync::atomic::Ordering::SeqCst) {
        set_err(err, "test: cannot move the new save in");
        return Swap::Unknown;
    }
    if let Err(e) = fs::rename(staging, &dir) {
        if there(staging) || !there(&dir) {
            set_err(err, format!("cannot move the new save in: {e}"));
            return undo();
        }
    }
    let mut sync_err = String::new();
    if !sync_dir(dir.parent().unwrap_or(&dir), &mut sync_err) {
        host_log(&format!(
            "save_storage: the new save is in play, but {sync_err}"
        ));
    }
    Swap::Swapped
}

pub(crate) fn copy_tree_inner(src: &Path, dst: &Path, err: &mut String) -> bool {
    if let Err(e) = fs::create_dir_all(dst) {
        set_err(err, format!("cannot create {}: {e}", path_utf8(dst)));
        return false;
    }
    let entries = match fs::read_dir(src) {
        Ok(rd) => rd,
        Err(e) => {
            set_err(err, format!("cannot read {}: {e}", path_utf8(src)));
            return false;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                set_err(err, format!("cannot read {}: {e}", path_utf8(src)));
                return false;
            }
        };
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                set_err(err, format!("cannot copy {}: {e}", path_utf8(&path)));
                return false;
            }
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let to = dst.join(entry.file_name());
        if meta.is_dir() {
            if !copy_tree_inner(&path, &to, err) {
                return false;
            }
        } else if meta.is_file() {
            if let Err(e) = fs::copy(&path, &to) {
                set_err(err, format!("cannot copy {}: {e}", path_utf8(&path)));
                return false;
            }
        }
    }
    true
}

pub(crate) fn island_display_name(save: &Path) -> String {
    let land = save.join("landname.dat");
    let mut f = match File::open(&land) {
        Ok(f) => f,
        Err(_) => return String::new(),
    };
    let mut buf = [0u8; 20];
    let n = f.read(&mut buf).unwrap_or(0) / 2;
    let mut units = Vec::with_capacity(n);
    for i in 0..n {
        let c = u16::from_le_bytes([buf[2 * i], buf[2 * i + 1]]);
        if c == 0 {
            break;
        }
        units.push(c);
    }
    String::from_utf16_lossy(&units)
}

pub(crate) fn last_modified_str(device_save: &Path) -> String {
    let meta = match fs::metadata(device_save.join("main.dat")) {
        Ok(m) => m,
        Err(_) => return String::new(),
    };
    let modified = match meta.modified() {
        Ok(t) => t,
        Err(_) => return String::new(),
    };
    let posix = match modified.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs().min(i64::MAX as u64) as i64,
        Err(e) => -(e.duration().as_secs().min(i64::MAX as u64) as i64),
    };
    let lt = local_time_from_posix(posix);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        lt.year, lt.month, lt.day, lt.hour, lt.minute
    )
}

// ---- saves helpers --------------------------------------------------------------------------

pub(crate) fn subdirs(d: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(d) else {
        return out;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            out.push(p);
        }
    }
    out.sort();
    out
}

pub(crate) fn island_folder(save: &Path) -> String {
    let mut n: String = island_display_name(save)
        .chars()
        .map(|ch| {
            if (ch as u32) < 0x20
                || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    while n.ends_with(' ') || n.ends_with('.') {
        n.pop();
    }
    while n.starts_with(' ') {
        n.remove(0);
    }
    if n.is_empty() {
        return String::from("Unnamed island");
    }
    const RESERVED: [&str; 22] = [
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
        "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
    ];
    let lower = n.to_ascii_lowercase();
    if RESERVED.contains(&lower.as_str()) {
        return format!("{n}_");
    }
    n
}

pub(crate) fn landname_hash(save: &Path) -> u32 {
    let mut h: u32 = 2_166_136_261;
    if let Ok(bytes) = fs::read(save.join("landname.dat")) {
        for b in bytes {
            h = (h ^ u32::from(b)).wrapping_mul(16_777_619);
        }
    }
    h
}

pub(crate) fn island_dir_for(data_root: &str, save: &Path) -> PathBuf {
    backups_root(data_root).join(format!(
        "{} {:08x}",
        island_folder(save),
        landname_hash(save)
    ))
}

pub(crate) fn backups_dir(data_root: &str) -> PathBuf {
    island_dir_for(data_root, &device_dir(data_root))
}

pub(crate) fn unique_in(dir: &Path, base: &str, ext: &str) -> PathBuf {
    let mut p = dir.join(format!("{base}{ext}"));
    for n in 2..1000 {
        if !p.exists() {
            break;
        }
        p = dir.join(format!("{base}-{n}{ext}"));
    }
    p
}

pub(crate) fn find_root(d: &Path, err: &mut String) -> Option<PathBuf> {
    let mut own_why = String::new();
    if flat_save(d, Some(&mut own_why)) {
        return Some(d.to_path_buf());
    }
    if !d.is_dir() {
        set_err(err, own_why);
        return None;
    }
    let mut found = Vec::new();
    for a in subdirs(d) {
        if flat_save(&a, None) {
            found.push(a);
            continue;
        }
        for b in subdirs(&a) {
            if flat_save(&b, None) {
                found.push(b);
            }
        }
    }
    if found.len() == 2
        && found[0].file_name().and_then(|s| s.to_str()) == Some("0")
        && found[1].file_name().and_then(|s| s.to_str()) == Some("1")
        && found[0].parent() == found[1].parent()
    {
        found.pop();
    }
    if found.is_empty() {
        set_err(err, own_why);
        return None;
    }
    if found.len() > 1 {
        set_err(
            err,
            format!("{} saves in this folder: choose one of them", found.len()),
        );
        return None;
    }
    Some(found.remove(0))
}
