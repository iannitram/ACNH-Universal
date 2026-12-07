//! Prepared game data (Android, Linux, Windows) over a separate paired protocol.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::UNIX_EPOCH;

const DATA_WIRE: &[u8; 8] = b"ACNHDAT2";
const INDEX_FILE: &str = ".prepared-index.json";
const MAX_FILES: usize = 100_000;

/// What a hub serves for one target: the manifest's target name, the files at the top of the
/// tree (always sent) and every file the pulling device must receive for the game to start.
struct Layout {
    name: &'static str,
    root_files: &'static [&'static str],
    required: &'static [&'static str],
}

/// Android: the prepared tree is the app's `game/` folder, with the game library in it.
const ANDROID: Layout = Layout {
    name: "android",
    root_files: &["libacnh_game.so", "romfs.pak", "spirv.pak"],
    required: &["libacnh_game.so", "romfs.pak", "spirv.pak"],
};

/// Linux: the tree is the contained `game/` folder beside the player (what
/// `NX_GAME_ROOT` points at); the player and its libraries come in the ordinary bundle.
const LINUX: Layout = Layout {
    name: "linux",
    root_files: &["romfs.pak", "spirv.pak"],
    required: &["analysis/main.bin", "romfs.pak", "spirv.pak"],
};

/// Windows: the same contained `game/` folder as Linux.
const WINDOWS: Layout = Layout {
    name: "windows",
    ..LINUX
};

fn layout(target: Os) -> Result<&'static Layout> {
    match target {
        Os::Android => Ok(&ANDROID),
        Os::Linux => Ok(&LINUX),
        Os::Windows => Ok(&WINDOWS),
        _ => Err(hub_error(
            "prepared data is only available for Android, Linux and Windows",
        )),
    }
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    target: String,
    files: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    path: String,
    size: u64,
    hash: String,
}

// Accept the prepared layout of `layout` and the RomFS overlays produced by Prepare. No part
// may be one of a device's runtime files (`bundle::is_device_runtime_file`: its logs), at any
// depth: the hub's own logs never go to another device (#835).
fn allowed(path: &str, layout: &Layout) -> bool {
    let parts: Vec<_> = path.split('/').collect();
    if parts.iter().any(|p| {
        p.is_empty()
            || bundle::is_device_runtime_file(p)
            || *p == "."
            || *p == ".."
            || p.ends_with(['.', ' '])
            || p.chars()
                .any(|c| c.is_control() || "\\:<>\"|?*".contains(c))
    }) {
        return false;
    }
    match parts.as_slice() {
        [name] => layout.root_files.contains(name),
        ["analysis" | "aoc", rest @ ..] if !rest.is_empty() => {
            rest.iter().all(|component| overlay_component(component))
        }
        ["fonts", file] => {
            *file == "shared.ttf" || (0..=5).any(|n| *file == format!("shared_{n}.ttf"))
        }
        ["fonts", "glyphs_xbox" | "glyphs_playstation" | "glyphs_switch", "console" | "xbox" | "nintendo", "romfs", "Font", "ScalableFont.sarc.zs"] => {
            true
        }
        ["mods", name, "romfs", rest @ ..] if !rest.is_empty() => std::iter::once(name)
            .chain(rest)
            .all(|component| overlay_component(component)),
        _ => false,
    }
}

fn overlay_component(component: &str) -> bool {
    let lower = component.to_ascii_lowercase();
    let mut segments = lower.split('.');
    let stem = segments.next().unwrap_or_default();
    !matches!(
        stem,
        "" | "analysis"
            | "aoc"
            | "backups"
            | "device_save"
            | "exefs"
            | "firmware"
            | "gen"
            | "keys"
            | "logs"
            | "user"
            | "con"
            | "prn"
            | "aux"
            | "nul"
    ) && !(stem.len() == 4
        && matches!(&stem.as_bytes()[..3], b"com" | b"lpt")
        && matches!(stem.as_bytes()[3], b'1'..=b'9'))
        && !matches!(
            lower.as_str(),
            "config.ini" | "launcher.ini" | "main.dat" | "mainheader.dat"
        )
        && !segments.any(|ext| {
            matches!(
                ext,
                "keys"
                    | "key"
                    | "pem"
                    | "p12"
                    | "nsp"
                    | "xci"
                    | "nca"
                    | "nsz"
                    | "xcz"
                    | "nso"
                    | "sav"
                    | "log"
            )
        })
}

fn parse_have(bytes: &[u8], count: usize) -> Result<BTreeSet<usize>> {
    let list: Vec<u64> =
        serde_json::from_slice(bytes).map_err(|_| hub_error("invalid prepared resume list"))?;
    if list.len() > count {
        return Err(hub_error("invalid prepared resume list"));
    }
    let mut have = BTreeSet::new();
    for index in list {
        let index =
            usize::try_from(index).map_err(|_| hub_error("invalid prepared resume list"))?;
        if index >= count || !have.insert(index) {
            return Err(hub_error("invalid prepared resume list"));
        }
    }
    Ok(have)
}

fn validate(manifest: &Manifest, layout: &Layout) -> Result<()> {
    if manifest.target != layout.name
        || manifest.files.is_empty()
        || manifest.files.len() > MAX_FILES
    {
        return Err(hub_error("invalid prepared data manifest"));
    }
    let mut paths = BTreeSet::new();
    for file in &manifest.files {
        if !allowed(&file.path, layout)
            || file.hash.len() != 64
            || !file
                .hash
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            || !paths.insert(file.path.to_ascii_lowercase())
        {
            return Err(hub_error("invalid prepared data manifest"));
        }
    }
    for name in &paths {
        for (at, _) in name.match_indices('/') {
            if paths.contains(&name[..at]) {
                return Err(hub_error("overlapping prepared paths"));
            }
        }
    }
    for &required in layout.required {
        if !manifest
            .files
            .iter()
            .any(|file| file.path == required && file.size > 0)
        {
            return Err(hub_error("prepared data is incomplete"));
        }
    }
    Ok(())
}

fn trusted(dirs: &AppDirs, device: &str) -> Result<Peer> {
    read_peers(dirs)?
        .into_iter()
        .find(|p| p.device == device)
        .ok_or_else(|| hub_error("this device is not paired"))
}

fn target_android(target: Os) -> Result<()> {
    if target == Os::Android {
        Ok(())
    } else {
        Err(hub_error("prepared data is only available for Android"))
    }
}

fn hash_file(path: &Path) -> Result<(u64, String)> {
    crate::fsutil::size_and_sha256(path)
}

/// `game_source.txt` holds one path; anything longer than this is not one.
const MAX_GAME_SOURCE: u64 = 4 * 1024;

// The game folder named on the first line of `<root>/game_source.txt`: a plain file no
// bigger than `MAX_GAME_SOURCE`, naming an absolute path.
fn game_source(root: &Path) -> Option<PathBuf> {
    let source_file = root.join("game_source.txt");
    let meta = fs::symlink_metadata(&source_file).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_GAME_SOURCE {
        return None;
    }
    // Read at most one byte past the cap, so a file that grew after the check is refused too.
    let mut bytes = Vec::new();
    File::open(&source_file)
        .ok()?
        .take(MAX_GAME_SOURCE + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_GAME_SOURCE {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    let game = Path::new(text.lines().next()?.trim());
    // A relative path would resolve against the hub's working directory.
    if game.as_os_str().is_empty() || !game.is_absolute() {
        return None;
    }
    Some(game.to_path_buf())
}

fn aoc_link_target(root: &Path, link: &Path) -> Option<PathBuf> {
    if !crate::platform::is_dir_link(link) {
        return None;
    }
    let game = game_source(root)?;
    // Canonicalize `<game>/aoc` itself, so a game folder whose `aoc` is a link (or spelled
    // differently) still matches the canonical link target.
    let aoc_root = fs::canonicalize(game.join("aoc")).ok()?;
    let target = fs::canonicalize(link).ok()?;
    if target.is_dir() && target.starts_with(&aoc_root) && target != aoc_root {
        Some(target)
    } else {
        None
    }
}

// Walk only recognized roots, and reject symlinks rather than follow them
// (except vetted `aoc/<name>` directory links into `game_source.txt`).
fn collect(
    root: &Path,
    dir: &Path,
    relative: &str,
    layout: &Layout,
    items: &mut Vec<(Entry, PathBuf)>,
) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
        Ok(m) if !m.is_dir() || m.file_type().is_symlink() => {
            return Err(hub_error("prepared folder is not a plain directory"));
        }
        Ok(_) => {}
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| hub_error("invalid prepared path"))?;
        if name.starts_with('.') {
            continue;
        }
        let path = format!("{relative}/{name}");
        let disk_path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_symlink() || crate::platform::is_dir_link(&disk_path) {
            if relative == "aoc" {
                if let Some(target) = aoc_link_target(root, &disk_path) {
                    collect(root, &target, &path, layout, items)?;
                    continue;
                }
            }
            return Err(hub_error("prepared path is a symlink"));
        }
        if kind.is_dir() {
            collect(root, &disk_path, &path, layout, items)?;
        } else if kind.is_file() && allowed(&path, layout) {
            let (size, hash) = hash_file(&disk_path)?;
            items.push((Entry { path, size, hash }, disk_path));
        }
    }
    Ok(())
}

fn make_manifest(root: &Path, layout: &Layout) -> Result<(Manifest, Vec<PathBuf>)> {
    require_dir(root)?;
    let mut items = Vec::new();
    for &name in layout.root_files {
        let disk_path = file_path(root, name, false)?;
        let (size, hash) = hash_file(&disk_path)?;
        items.push((
            Entry {
                path: name.into(),
                size,
                hash,
            },
            disk_path,
        ));
    }
    for dir in ["analysis", "aoc", "fonts", "mods"] {
        collect(root, &root.join(dir), dir, layout, &mut items)?;
    }
    items.sort_by(|(a, _), (b, _)| a.path.cmp(&b.path));
    let (files, paths): (Vec<Entry>, Vec<PathBuf>) = items.into_iter().unzip();
    let result = Manifest {
        target: layout.name.into(),
        files,
    };
    validate(&result, layout)?;
    Ok((result, paths))
}

/// What a hub sends in place of the manifest when it can't serve the set, so the client can
/// say why. Older clients read it as an invalid manifest and still fail cleanly.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Refusal {
    refused: String,
}

const MAX_REASON: usize = 120;

// Tell the client why the set was refused. Only the hub's own fixed messages go on the wire;
// any other error (I/O, with whatever it names) becomes a plain line.
fn send_refusal(t: &mut dyn Transport, channel: &mut Channel, error: &Error) {
    let refused = match error {
        Error::Hub(message) => message.clone(),
        _ => "a build file is unavailable".into(),
    };
    if let Ok(text) = serde_json::to_vec(&Refusal { refused }) {
        let _ = channel.send(t, b"prepared-manifest/v1", text);
    }
}

// The reason a hub gave, cut to one short printable line.
fn refusal_reason(text: &[u8]) -> Option<String> {
    let refusal: Refusal = serde_json::from_slice(text).ok()?;
    let reason: String = refusal
        .refused
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_REASON)
        .collect();
    let reason = reason.trim();
    (!reason.is_empty()).then(|| reason.to_string())
}

/// Windows `FILE_ATTRIBUTE_REPARSE_POINT`: the file is a symbolic link, junction or other
/// reparse point.
#[cfg(any(windows, test))]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

#[cfg(any(windows, test))]
fn is_reparse_point(attributes: u32) -> bool {
    attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

// Open `path` without following a link at it. On Windows that is `FILE_FLAG_OPEN_REPARSE_POINT`,
// which opens a reparse point itself, so `opened_plain` sees its attribute. On Unix the inode
// check in `open_unchanged` catches a swap.
fn open_no_follow(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }
    #[cfg(not(windows))]
    {
        File::open(path)
    }
}

// What was opened is a plain file of the manifest's size, and (on Windows) not a reparse point.
fn opened_plain(after: &fs::Metadata, size: u64) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if is_reparse_point(after.file_attributes()) {
            return false;
        }
    }
    after.is_file() && !after.file_type().is_symlink() && after.len() == size
}

// Open a file vetted by `make_manifest` and make sure it is still that plain file: not a link
// (on Windows, not a reparse point), the manifest's size, and (on Unix) the same inode as the
// one checked before opening.
fn open_unchanged(path: &Path, size: u64) -> Result<File> {
    let changed = || hub_error("a build file changed while serving");
    let before = fs::symlink_metadata(path)?;
    if !before.is_file() || before.file_type().is_symlink() || before.len() != size {
        return Err(changed());
    }
    let file = open_no_follow(path)?;
    let after = file.metadata()?;
    if !opened_plain(&after, size) {
        return Err(changed());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
            return Err(changed());
        }
    }
    Ok(file)
}

/// Serve prepared data for `target` (Android, Linux or Windows) to a locally remembered peer
/// over a sealed channel. `root` contains the target's packs, analysis and optional assets
/// (and, for Android, the game library). The caller supplies a
/// home-network transport. Success means the client received and verified every file.
pub fn serve_prepared(
    t: &mut dyn Transport,
    dirs: &AppDirs,
    device: &str,
    target: Os,
    root: &Path,
) -> Result<()> {
    (|| {
        let layout = layout(target)?;
        let peer = trusted(dirs, device)?;
        let key = pairing_key(&peer)?;
        let mut channel = handshake_for(t, &key, target, true, DATA_WIRE)?;
        let (manifest, paths) = match make_manifest(root, layout) {
            Ok(made) => made,
            Err(error) => {
                send_refusal(t, &mut channel, &error);
                return Err(error);
            }
        };
        let text = serde_json::to_vec(&manifest)
            .map_err(|_| hub_error("invalid prepared data manifest"))?;
        if text.len() > MAX_MANIFEST {
            return Err(hub_error("prepared data manifest too large"));
        }
        let digest = Sha256::digest(&text);
        channel.send(t, b"prepared-manifest/v1", text)?;
        let bytes = channel.receive(t, b"prepared-have/v1", MAX_MANIFEST)?;
        let have = parse_have(&bytes, manifest.files.len())?;
        for (i, entry) in manifest.files.iter().enumerate() {
            if have.contains(&i) {
                continue;
            }
            let mut source = open_unchanged(&paths[i], entry.size)?;
            let mut remaining = entry.size;
            let mut index = 0u64;
            while remaining > 0 {
                let len = remaining.min(CHUNK_SIZE as u64) as usize;
                let mut bytes = vec![0; len];
                source.read_exact(&mut bytes)?;
                let mut aad = digest.to_vec();
                aad.extend_from_slice(&(i as u64).to_be_bytes());
                aad.extend_from_slice(&index.to_be_bytes());
                channel.send(t, &aad, bytes)?;
                remaining -= len as u64;
                index += 1;
            }
        }
        if channel.receive(t, &digest, 1)? != [1] {
            return Err(hub_error("prepared transfer not confirmed"));
        }
        channel.send(t, &digest, vec![1])?;
        Ok(())
    })()
    .map_err(transfer_error)
}

fn lock_install(data_root: &Path) -> Result<File> {
    // Keep this inode between transfers so a waiting process always locks the same file.
    // Closing the handle also releases the lock if the app exits before installing.
    let path = data_root.join(".prepared-install-lock");
    let file = match crate::platform::open_private_new(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if !fs::symlink_metadata(&path)?.is_file() {
                return Err(hub_error("prepared install lock is not a plain file"));
            }
            fs::OpenOptions::new().write(true).open(&path)?
        }
        Err(e) => return Err(e.into()),
    };
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(hub_error("prepared installation is busy")),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Staging folders made by the pullers; a kill leaves them behind because only `Drop` removes them.
const STALE_STAGING: [&str; 4] = [".hub-pull-", ".prepared-pull-", ".continue-", ".first-run-"];

/// Remove leftover pull staging folders in `root`. Only real directories are removed (a symlink
/// is never followed), and the caller must hold the install lock so no live pull is touched.
fn sweep_staging(root: &Path) -> usize {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !STALE_STAGING.iter().any(|prefix| name.starts_with(prefix)) {
            continue;
        }
        if entry.file_type().is_ok_and(|t| t.is_dir()) && fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Take the install lock for `root` and, while holding it, remove staging folders left by an
/// earlier killed pull. Keep the returned handle for the whole pull; dropping it releases the lock.
pub fn lock_install_and_sweep(root: &Path) -> Result<File> {
    let lock = lock_install(root)?;
    sweep_staging(root);
    Ok(lock)
}

struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn directory_exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => Ok(true),
        Ok(_) => Err(hub_error("prepared install path is not a plain directory")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

// Called with the install lock held. The previous tree is authoritative until the staged
// tree has been renamed to game. A retry can always tell which rename had completed.
fn recover_install(dest: &Path, backup: &Path, stage: &Path, keep_stage: bool) -> Result<bool> {
    let mut has_game = directory_exists(dest)?;
    if directory_exists(backup)? {
        if has_game {
            fs::remove_dir_all(backup)?;
        } else {
            fs::rename(backup, dest)?;
            has_game = true;
        }
    }
    if !keep_stage && directory_exists(stage)? {
        fs::remove_dir_all(stage)?;
    }
    Ok(has_game)
}

fn prune_stage_dir(root: &Path, relative: &str, keep: &BTreeSet<&str>) -> Result<bool> {
    let dir = if relative.is_empty() {
        root.to_path_buf()
    } else {
        root.join(relative)
    };
    let mut has_kept = false;
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| hub_error("invalid prepared path"))?;
        let rel = if relative.is_empty() {
            name
        } else {
            format!("{relative}/{name}")
        };
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            fs::remove_file(entry.path())?;
        } else if kind.is_dir() {
            if prune_stage_dir(root, &rel, keep)? {
                has_kept = true;
            }
        } else if kind.is_file() {
            if keep.contains(rel.as_str()) {
                has_kept = true;
            } else {
                fs::remove_file(entry.path())?;
            }
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    if !relative.is_empty() && !has_kept {
        fs::remove_dir(&dir)?;
    }
    Ok(has_kept)
}

// Keep only complete manifest files in the stage; remove every other file, symlink and empty
// folder. The returned indices are the files the hub may skip.
fn resume_stage(stage: &Path, manifest: &Manifest) -> Result<BTreeSet<usize>> {
    let mut have = BTreeSet::new();
    for (i, entry) in manifest.files.iter().enumerate() {
        let path = stage.join(&entry.path);
        match fs::symlink_metadata(&path) {
            Ok(metadata)
                if metadata.is_file()
                    && !metadata.file_type().is_symlink()
                    && metadata.len() == entry.size =>
            {
                let (_, hash) = hash_file(&path)?;
                if hash == entry.hash {
                    have.insert(i);
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    let keep = have
        .iter()
        .map(|&i| manifest.files[i].path.as_str())
        .collect();
    prune_stage_dir(stage, "", &keep)?;
    Ok(have)
}

/// Cached SHA-256 hashes of files installed in `<install>/game/` so unchanged files can be
/// linked or copied into the next pull's stage without re-hashing the whole tree.
#[derive(Serialize, Deserialize)]
struct PreparedIndex {
    files: Vec<IndexEntry>,
}

#[derive(Serialize, Deserialize)]
struct IndexEntry {
    path: String,
    size: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    sha256: String,
}

fn file_mtime(metadata: &fs::Metadata) -> Option<(u64, u32)> {
    let modified = metadata.modified().ok()?;
    let duration = modified.duration_since(UNIX_EPOCH).ok()?;
    Some((duration.as_secs(), duration.subsec_nanos()))
}

fn read_prepared_index(installed: &Path) -> BTreeMap<String, IndexEntry> {
    let Ok(bytes) = fs::read(installed.join(INDEX_FILE)) else {
        return BTreeMap::new();
    };
    let Ok(index) = serde_json::from_slice::<PreparedIndex>(&bytes) else {
        return BTreeMap::new();
    };
    index
        .files
        .into_iter()
        .map(|entry| (entry.path.clone(), entry))
        .collect()
}

fn write_prepared_index(dest: &Path, manifest: &Manifest) -> Result<()> {
    let mut files = Vec::with_capacity(manifest.files.len());
    for entry in &manifest.files {
        let path = dest.join(&entry.path);
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() != entry.size
        {
            continue;
        }
        let Some((mtime_secs, mtime_nanos)) = file_mtime(&metadata) else {
            continue;
        };
        files.push(IndexEntry {
            path: entry.path.clone(),
            size: entry.size,
            mtime_secs,
            mtime_nanos,
            sha256: entry.hash.clone(),
        });
    }
    let bytes = serde_json::to_vec(&PreparedIndex { files })
        .map_err(|_| hub_error("could not encode the prepared index"))?;
    crate::platform::atomic_write(&dest.join(INDEX_FILE), &bytes)
}

/// Reuse unchanged files from the currently installed `game/` folder by hard-linking (or
/// copying across filesystems) into `stage`, trusting `.prepared-index.json` when size and mtime
/// match and hashing otherwise.
fn resume_from_installed(
    installed: &Path,
    stage: &Path,
    manifest: &Manifest,
    have: &mut BTreeSet<usize>,
) -> Result<()> {
    if !directory_exists(installed)? {
        return Ok(());
    }
    let index = read_prepared_index(installed);
    let mut stage_ready = directory_exists(stage)?;
    for (i, entry) in manifest.files.iter().enumerate() {
        if have.contains(&i) {
            continue;
        }
        let src = installed.join(&entry.path);
        let metadata = match fs::symlink_metadata(&src) {
            Ok(m) if m.is_file() && !m.file_type().is_symlink() && m.len() == entry.size => m,
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let hash_matches = match index.get(&entry.path) {
            Some(cached)
                if cached.size == metadata.len()
                    && file_mtime(&metadata) == Some((cached.mtime_secs, cached.mtime_nanos)) =>
            {
                cached.sha256 == entry.hash
            }
            _ => hash_file(&src)?.1 == entry.hash,
        };
        if !hash_matches {
            continue;
        }
        if !stage_ready {
            make_dir(stage)?;
            stage_ready = true;
        }
        let dst = file_path(stage, &entry.path, true)?;
        if fs::hard_link(&src, &dst).is_err() {
            fs::copy(&src, &dst)?;
        }
        have.insert(i);
    }
    Ok(())
}

fn check_cancel(cancel: &dyn Fn() -> bool) -> Result<()> {
    if cancel() {
        Err(hub_error("prepared transfer cancelled"))
    } else {
        Ok(())
    }
}

struct PullOptions<'a> {
    free_bytes: u64,
    resume: bool,
    installed: Option<&'a Path>,
    cancel: &'a dyn Fn() -> bool,
}

fn pull_verified_to_stage(
    t: &mut dyn Transport,
    dirs: &AppDirs,
    device: &str,
    target: Os,
    stage_dir: &Path,
    options: &PullOptions<'_>,
) -> Result<Manifest> {
    let layout = layout(target)?;
    let peer = trusted(dirs, device)?;
    let key = pairing_key(&peer)?;
    let mut channel = match handshake_for(t, &key, target, false, DATA_WIRE) {
        Ok(channel) => channel,
        Err(Error::Io(_)) => return Err(hub_error("prepared data is not available")),
        Err(error) => return Err(error),
    };
    let text = match channel.receive(t, b"prepared-manifest/v1", MAX_MANIFEST) {
        Ok(text) => text,
        Err(Error::Io(_)) => {
            return Err(hub_error(
                "the hub refused the prepared set; see the hub's log",
            ))
        }
        Err(error) => return Err(error),
    };
    if let Some(reason) = refusal_reason(&text) {
        return Err(Error::Hub(format!(
            "the hub refused the prepared set: {reason}"
        )));
    }
    let manifest: Manifest =
        serde_json::from_slice(&text).map_err(|_| hub_error("invalid prepared data manifest"))?;
    validate(&manifest, layout)?;
    let mut have = if options.resume && directory_exists(stage_dir)? {
        resume_stage(stage_dir, &manifest)?
    } else {
        BTreeSet::new()
    };
    if options.resume {
        if let Some(installed) = options.installed {
            resume_from_installed(installed, stage_dir, &manifest, &mut have)?;
        }
    }
    let needed = manifest
        .files
        .iter()
        .enumerate()
        .filter(|(i, _)| !have.contains(i))
        .fold(0u64, |sum, (_, file)| sum.saturating_add(file.size));
    if needed > options.free_bytes {
        return Err(hub_error("not enough free space for the prepared data"));
    }
    if !directory_exists(stage_dir)? {
        make_dir(stage_dir)?;
    }
    let list: Vec<u64> = have.iter().map(|&i| i as u64).collect();
    let bytes = serde_json::to_vec(&list)
        .map_err(|_| hub_error("could not encode the prepared resume list"))?;
    channel.send(t, b"prepared-have/v1", bytes)?;
    let digest = Sha256::digest(&text);
    for (i, entry) in manifest.files.iter().enumerate() {
        if have.contains(&i) {
            continue;
        }
        let path = file_path(stage_dir, &entry.path, true)?;
        let mut output = crate::platform::open_private_new(&path)?;
        let mut hash = Sha256::new();
        let mut remaining = entry.size;
        let mut index = 0u64;
        while remaining > 0 {
            check_cancel(options.cancel)?;
            let len = remaining.min(CHUNK_SIZE as u64) as usize;
            let mut aad = digest.to_vec();
            aad.extend_from_slice(&(i as u64).to_be_bytes());
            aad.extend_from_slice(&index.to_be_bytes());
            let bytes = channel.receive(t, &aad, len)?;
            if bytes.len() != len {
                return Err(hub_error("prepared chunk has wrong size"));
            }
            output.write_all(&bytes)?;
            hash.update(&bytes);
            remaining -= len as u64;
            index += 1;
        }
        output.sync_all()?;
        if format!("{:x}", hash.finalize()) != entry.hash {
            return Err(hub_error("prepared file failed verification"));
        }
    }
    check_cancel(options.cancel)?;
    channel.send(t, &digest, vec![1])?;
    if channel.receive(t, &digest, 1)? != [1] {
        return Err(hub_error("hub did not finish the prepared transfer"));
    }
    Ok(manifest)
}

/// Receive a verified prepared Android tree into `data_root/game`, preserving its siblings
/// (including the client's saves and settings). `data_root` must be app-private storage,
/// with `game/` reserved for files managed by this transfer.
pub fn pull_prepared(
    t: &mut dyn Transport,
    dirs: &AppDirs,
    device: &str,
    target: Os,
    data_root: &Path,
) -> Result<()> {
    (|| {
        target_android(target)?;
        require_dir(data_root)?;
        let _lock = lock_install_and_sweep(data_root)?;
        let dest = data_root.join("game");
        let backup = data_root.join(".prepared-previous");
        let stage_path = data_root.join(".prepared-staging");
        let had_old = recover_install(&dest, &backup, &stage_path, false)?;
        fs::create_dir(&stage_path)?;
        let stage = Staging(stage_path);
        pull_verified_to_stage(
            t,
            dirs,
            device,
            target,
            &stage.0,
            &PullOptions {
                free_bytes: u64::MAX,
                resume: false,
                installed: None,
                cancel: &|| false,
            },
        )?;
        swap_in(&stage.0, &dest, &backup, had_old)
    })()
    .map_err(transfer_error)
}

// Move the verified tree to `dest`, keeping the old tree in `backup` until the rename is done.
fn swap_in(stage: &Path, dest: &Path, backup: &Path, had_old: bool) -> Result<()> {
    if had_old {
        fs::rename(dest, backup)?;
    }
    if let Err(e) = fs::rename(stage, dest) {
        if had_old {
            let _ = fs::rename(backup, dest);
        }
        return Err(e.into());
    }
    if had_old {
        let _ = fs::remove_dir_all(backup);
    }
    Ok(())
}

/// Receive a verified prepared tree for a Linux or Windows `target` and install it as the
/// contained `game/` folder beside the player, `<install>/game/` (where the player and the
/// first run look for `analysis/main.bin`). The tree is staged in `dirs.data`, so the swap is
/// one rename on the same disk; `free_bytes` is checked against the manifest before any file is
/// written. Saves, settings and the player are never touched. The install folder must already
/// hold the player (pull the bundle first). Returns the installed folder.
pub fn pull_prepared_desktop(
    t: &mut dyn Transport,
    dirs: &AppDirs,
    device: &str,
    target: Os,
    free_bytes: u64,
    cancel: &dyn Fn() -> bool,
) -> Result<PathBuf> {
    (|| {
        if !matches!(target, Os::Linux | Os::Windows) {
            return Err(hub_error(
                "prepared data here is only for Linux and Windows",
            ));
        }
        require_dir(&dirs.data)?;
        let install = dirs.install();
        require_dir(&install)?;
        let _lock = lock_install_and_sweep(&dirs.data)?;
        let dest = install.join("game");
        let backup = dirs.data.join(".prepared-previous");
        let stage_path = dirs.data.join(".prepared-staging");
        let had_old = recover_install(&dest, &backup, &stage_path, true)?;
        let manifest = pull_verified_to_stage(
            t,
            dirs,
            device,
            target,
            &stage_path,
            &PullOptions {
                free_bytes,
                resume: true,
                installed: Some(&dest),
                cancel,
            },
        )?;
        swap_in(&stage_path, &dest, &backup, had_old)?;
        // The game is installed and verified; the index only speeds up the next pull, so a
        // failure to write it must not turn a finished install into a reported error.
        let _ = write_prepared_index(&dest, &manifest);
        Ok(dest)
    })()
    .map_err(transfer_error)
}

/// Receive a verified prepared Android tree into a staging folder inside `private_dir`
/// and install it into `<private_dir>/game/` through [`crate::appgame::install`].
pub fn pull_prepared_app(
    t: &mut dyn Transport,
    dirs: &AppDirs,
    device: &str,
    target: Os,
    private_dir: &Path,
    free_bytes: u64,
) -> Result<PathBuf> {
    let ci = std::env::var_os("CI").is_some_and(|v| !v.is_empty())
        || std::env::var_os("GITHUB_ACTIONS").is_some_and(|v| !v.is_empty());
    pull_prepared_app_with(t, dirs, device, target, private_dir, free_bytes, ci)
}

/// Like [`pull_prepared_app`], with an explicit `ci` flag for deterministic host tests.
pub fn pull_prepared_app_with(
    t: &mut dyn Transport,
    dirs: &AppDirs,
    device: &str,
    target: Os,
    private_dir: &Path,
    free_bytes: u64,
    ci: bool,
) -> Result<PathBuf> {
    target_android(target)?;
    require_dir(private_dir)?;
    let _lock = lock_install_and_sweep(private_dir)?;
    let staged = tempfile::Builder::new()
        .prefix(".prepared-pull-")
        .tempdir_in(private_dir)?;
    pull_verified_to_stage(
        t,
        dirs,
        device,
        target,
        staged.path(),
        &PullOptions {
            free_bytes: u64::MAX,
            resume: false,
            installed: None,
            cancel: &|| false,
        },
    )
    .map_err(transfer_error)?;
    let dest = private_dir.join(crate::appgame::GAME_DIR);
    let mut copy = |from: &Path, to: &Path| -> Result<()> {
        fs::copy(from, to)?;
        Ok(())
    };
    crate::appgame::install_with(staged.path(), private_dir, &dest, free_bytes, ci, &mut copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_list_rejects_oversized_out_of_range_and_repeated_entries() {
        assert_eq!(parse_have(b"[0,2]", 3).unwrap(), BTreeSet::from([0, 2]));
        assert!(parse_have(b"[0,1,2]", 2).is_err());
        assert!(parse_have(b"[3]", 3).is_err());
        assert!(parse_have(b"[0,0]", 3).is_err());
        assert!(parse_have(b"not json", 3).is_err());
    }

    #[test]
    fn manifest_rejects_duplicates_wrong_target_empty_packs_and_bad_hashes() {
        let entry = |path: &str| Entry {
            path: path.into(),
            size: 1,
            hash: "0".repeat(64),
        };
        let mut manifest = Manifest {
            target: "android".into(),
            files: vec![
                entry("libacnh_game.so"),
                entry("romfs.pak"),
                entry("spirv.pak"),
            ],
        };
        assert!(validate(&manifest, &ANDROID).is_ok());
        manifest.files.push(entry("romfs.pak"));
        assert!(validate(&manifest, &ANDROID).is_err());
        manifest.files.pop();
        manifest.target = "linux".into();
        assert!(validate(&manifest, &ANDROID).is_err());
        manifest.target = "android".into();
        manifest.files[1].size = 0;
        assert!(validate(&manifest, &ANDROID).is_err());
        manifest.files[1].size = 1;
        manifest.files[0].hash = "bad".into();
        assert!(validate(&manifest, &ANDROID).is_err());
    }

    #[test]
    fn desktop_manifest_needs_its_own_target_and_required_files() {
        let entry = |path: &str| Entry {
            path: path.into(),
            size: 1,
            hash: "0".repeat(64),
        };
        let files = || {
            vec![
                entry("analysis/main.bin"),
                entry("romfs.pak"),
                entry("spirv.pak"),
            ]
        };
        for (target, layout, other) in [("linux", &LINUX, &WINDOWS), ("windows", &WINDOWS, &LINUX)]
        {
            let mut manifest = Manifest {
                target: target.into(),
                files: files(),
            };
            assert!(validate(&manifest, layout).is_ok(), "{target}");
            // Another target's manifest, or an Android one, is never accepted.
            assert!(validate(&manifest, other).is_err(), "{target}");
            assert!(validate(&manifest, &ANDROID).is_err(), "{target}");
            // Missing the analysis the game starts from.
            manifest.files.remove(0);
            assert!(validate(&manifest, layout).is_err(), "{target}");
            // The Android game library is not part of a desktop tree.
            let mut manifest = Manifest {
                target: target.into(),
                files: files(),
            };
            manifest.files.push(entry("libacnh_game.so"));
            assert!(validate(&manifest, layout).is_err(), "{target}");
        }
        assert!(layout(Os::Linux).is_ok() && layout(Os::Windows).is_ok());
        assert!(layout(Os::Mac).is_err() && layout(Os::Ios).is_err());
    }

    #[test]
    fn manifest_rejects_unsafe_and_sensitive_paths() {
        for path in [
            "../romfs.pak",
            "mods/ptbr/romfs/../key.pack",
            "mods/ptbr/romfs/secret.keys",
            "mods/ptbr/romfs/secret.keys.zs",
            "mods/ptbr/romfs/user/device_save/test.pack",
            "mods/ptbr/romfs/con.pack",
            "mods/ptbr/romfs/config.ini",
            "fonts/../romfs.pak",
            "analysis/../secret.keys",
            "aoc/secret.keys",
            "mods/ptbr/romfs/analysis/main.bin",
            "user/device_save",
            "exefs/main",
        ] {
            assert!(!allowed(path, &ANDROID), "{path}");
            assert!(!allowed(path, &LINUX), "{path}");
        }
        assert!(allowed("analysis/main.bin", &ANDROID));
        assert!(allowed("analysis/main.bin", &LINUX));
        assert!(allowed("aoc/1/data", &ANDROID));
        assert!(allowed("aoc/1/data", &LINUX));
        assert!(allowed("fonts/shared.ttf", &ANDROID));
        assert!(allowed("fonts/shared.ttf", &LINUX));
        assert!(allowed("mods/custom/romfs/Layout/test.bflyt", &ANDROID));
        assert!(allowed("mods/custom/romfs/Layout/test.bflyt", &LINUX));
        assert!(allowed(
            "fonts/glyphs_xbox/console/romfs/Font/ScalableFont.sarc.zs",
            &ANDROID
        ));
        assert!(!allowed(
            "fonts/glyphs_xbox/console/romfs/Font/other.sarc.zs",
            &ANDROID
        ));
        assert!(allowed("romfs.pak", &WINDOWS) && !allowed("libacnh_game.so", &WINDOWS));
    }

    #[test]
    fn the_prepared_set_never_serves_a_devices_logs() {
        let root = tempfile::tempdir().unwrap();
        let put = |rel: &str| {
            let path = root.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, rel).unwrap();
        };
        for rel in [
            "romfs.pak",
            "spirv.pak",
            "analysis/main.bin",
            "mods/speedfix60/romfs/System/a.bin",
            "nx.log",
            "nx.log.prev",
            "nx-20261207-101500-4242.log",
            "analysis/nx.log",
            "analysis/desktop.ini",
            "mods/speedfix60/romfs/nx_play.log.prev",
            "mods/speedfix60/romfs/System/.DS_Store",
        ] {
            put(rel);
        }
        for layout in [&LINUX, &WINDOWS] {
            let (manifest, _) = make_manifest(root.path(), layout).unwrap();
            let served: Vec<_> = manifest.files.iter().map(|f| f.path.as_str()).collect();
            assert_eq!(
                served,
                [
                    "analysis/main.bin",
                    "mods/speedfix60/romfs/System/a.bin",
                    "romfs.pak",
                    "spirv.pak"
                ]
            );
        }
        for path in [
            "analysis/nx.log.prev",
            "mods/x/romfs/nx-20261207-101500-1.log",
        ] {
            assert!(!allowed(path, &LINUX), "{path}");
        }
    }

    #[test]
    fn sweep_removes_stale_staging_only_and_needs_the_lock() {
        let root = tempfile::tempdir().unwrap();
        for name in [
            ".hub-pull-a",
            ".prepared-pull-b",
            ".continue-c",
            ".first-run-d",
        ] {
            fs::create_dir(root.path().join(name)).unwrap();
            fs::write(root.path().join(name).join("part"), b"x").unwrap();
        }
        fs::create_dir(root.path().join("game")).unwrap();
        fs::write(root.path().join(".hub-pull-file"), b"keep").unwrap();
        let held = lock_install_and_sweep(root.path()).unwrap();
        assert!(lock_install_and_sweep(root.path()).is_err());
        for name in [
            ".hub-pull-a",
            ".prepared-pull-b",
            ".continue-c",
            ".first-run-d",
        ] {
            assert!(!root.path().join(name).exists(), "{name}");
        }
        assert!(root.path().join("game").is_dir());
        assert!(root.path().join(".hub-pull-file").is_file());
        drop(held);
    }

    #[test]
    fn install_recovers_both_sides_of_an_interrupted_swap() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("game");
        let backup = root.path().join(".prepared-previous");
        let stage = root.path().join(".prepared-staging");
        let lock = lock_install(root.path()).unwrap();
        assert!(lock_install(root.path()).is_err());

        fs::create_dir(&backup).unwrap();
        fs::write(backup.join("old"), b"old tree").unwrap();
        fs::create_dir(&stage).unwrap();
        assert!(recover_install(&dest, &backup, &stage, false).unwrap());
        assert_eq!(fs::read(dest.join("old")).unwrap(), b"old tree");
        assert!(!backup.exists());
        assert!(!stage.exists());

        fs::rename(&dest, &backup).unwrap();
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("new"), b"new tree").unwrap();
        drop(lock);
        let _lock = lock_install(root.path()).unwrap();
        assert!(recover_install(&dest, &backup, &stage, false).unwrap());
        assert_eq!(fs::read(dest.join("new")).unwrap(), b"new tree");
        assert!(!backup.exists());
    }

    #[cfg(unix)]
    #[test]
    fn make_manifest_refuses_symlinks_outside_aoc() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("prepared");
        let game = temp.path().join("game");
        fs::create_dir_all(root.join("analysis")).unwrap();
        fs::create_dir_all(game.join("analysis")).unwrap();
        fs::write(root.join("romfs.pak"), b"romfs").unwrap();
        fs::write(root.join("spirv.pak"), b"spirv").unwrap();
        fs::write(game.join("analysis/main.bin"), b"main").unwrap();
        fs::write(
            root.join("game_source.txt"),
            format!("{}\n", game.display()),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            game.join("analysis/main.bin"),
            root.join("analysis/main.bin"),
        )
        .unwrap();
        let err = match make_manifest(&root, &LINUX) {
            Ok(_) => panic!("expected symlink under analysis/ to be refused"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("prepared path is a symlink"));
    }

    // A prepared root with `aoc/1000` linked (as `build` links it) into `<game>/aoc/1000`, and
    // `game_source.txt` holding `source`.
    fn linked_aoc_root(temp: &Path, source: &[u8]) -> PathBuf {
        let root = temp.join("prepared");
        let game = temp.join("game");
        fs::create_dir_all(root.join("aoc")).unwrap();
        fs::create_dir_all(root.join("analysis")).unwrap();
        fs::create_dir_all(game.join("aoc/1000")).unwrap();
        fs::write(root.join("analysis/main.bin"), b"main").unwrap();
        fs::write(root.join("romfs.pak"), b"romfs").unwrap();
        fs::write(root.join("spirv.pak"), b"spirv").unwrap();
        fs::write(game.join("aoc/1000/data"), b"dlc").unwrap();
        crate::platform::link_dir(&game.join("aoc/1000"), &root.join("aoc/1000")).unwrap();
        fs::write(root.join("game_source.txt"), source).unwrap();
        root
    }

    #[test]
    fn game_source_must_be_absolute_and_small() {
        let temp = tempfile::tempdir().unwrap();
        let game = temp.path().join("game");
        let root = temp.path();
        let source = root.join("game_source.txt");

        fs::write(&source, format!("{}\nignored\n", game.display())).unwrap();
        assert_eq!(game_source(root), Some(game.clone()));

        for relative in ["game", "./game", "../game", "", "   "] {
            fs::write(&source, format!("{relative}\n")).unwrap();
            assert_eq!(game_source(root), None, "{relative:?} should be refused");
        }

        // Exactly at the cap is read; one byte over is refused.
        let line = game.display().to_string();
        let pad = MAX_GAME_SOURCE as usize - line.len() - 1;
        fs::write(&source, format!("{line}\n{}", "x".repeat(pad))).unwrap();
        assert_eq!(fs::metadata(&source).unwrap().len(), MAX_GAME_SOURCE);
        assert_eq!(game_source(root), Some(game.clone()));
        fs::write(&source, format!("{line}\n{}", "x".repeat(pad + 1))).unwrap();
        assert_eq!(game_source(root), None);

        fs::remove_file(&source).unwrap();
        assert_eq!(game_source(root), None);
    }

    #[test]
    fn aoc_link_is_refused_when_game_source_is_relative_or_too_big() {
        let temp = tempfile::tempdir().unwrap();
        let game = temp.path().join("game");
        let root = linked_aoc_root(temp.path(), format!("{}\n", game.display()).as_bytes());
        let (manifest, _) = make_manifest(&root, &LINUX).unwrap();
        assert!(manifest.files.iter().any(|f| f.path == "aoc/1000/data"));

        // A relative path would resolve against the hub's working directory: refused.
        fs::write(root.join("game_source.txt"), b"game\n").unwrap();
        let err = make_manifest(&root, &LINUX)
            .err()
            .expect("relative path refused");
        assert!(err.to_string().contains("prepared path is a symlink"));

        let big = format!(
            "{}\n{}",
            game.display(),
            " ".repeat(MAX_GAME_SOURCE as usize)
        );
        fs::write(root.join("game_source.txt"), big).unwrap();
        let err = make_manifest(&root, &LINUX)
            .err()
            .expect("oversized file refused");
        assert!(err.to_string().contains("prepared path is a symlink"));
    }

    #[test]
    fn reparse_point_attribute_is_recognized() {
        assert!(!is_reparse_point(0));
        // FILE_ATTRIBUTE_ARCHIVE | FILE_ATTRIBUTE_NORMAL
        assert!(!is_reparse_point(0x20 | 0x80));
        assert!(is_reparse_point(FILE_ATTRIBUTE_REPARSE_POINT));
        // FILE_ATTRIBUTE_ARCHIVE | FILE_ATTRIBUTE_REPARSE_POINT, as a file symlink reports.
        assert!(is_reparse_point(0x20 | FILE_ATTRIBUTE_REPARSE_POINT));
    }

    // The check `open_unchanged` makes after opening: a file link opened in place of the plain
    // file (a swap between the manifest and the open) is the link itself, and is refused.
    #[cfg(windows)]
    #[test]
    fn windows_opened_file_link_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real");
        let link = temp.path().join("link");
        fs::write(&real, b"four").unwrap();
        let file = open_no_follow(&real).unwrap();
        assert!(opened_plain(&file.metadata().unwrap(), 4));
        // Making a file symlink needs Developer Mode or an elevated shell. Without it the
        // attribute test above still covers the check.
        if std::os::windows::fs::symlink_file(&real, &link).is_err() {
            return;
        }
        let opened = open_no_follow(&link).unwrap();
        let meta = opened.metadata().unwrap();
        use std::os::windows::fs::MetadataExt;
        assert!(is_reparse_point(meta.file_attributes()));
        assert!(!opened_plain(&meta, 4));
        assert!(open_unchanged(&link, 4).is_err());
    }

    #[test]
    fn refusal_reason_is_one_short_printable_line() {
        let text = serde_json::to_vec(&Refusal {
            refused: format!("bad\n\x1b[31mset{}", "x".repeat(500)),
        })
        .unwrap();
        let reason = refusal_reason(&text).unwrap();
        assert!(reason.starts_with("bad[31mset"));
        assert_eq!(reason.chars().count(), MAX_REASON);
        assert!(!reason.chars().any(char::is_control));
        assert_eq!(refusal_reason(br#"{"refused":" \n "}"#), None);
        // A real manifest is never read as a refusal.
        let manifest = serde_json::to_vec(&Manifest {
            target: "linux".into(),
            files: Vec::new(),
        })
        .unwrap();
        assert_eq!(refusal_reason(&manifest), None);
    }

    #[test]
    fn open_unchanged_refuses_a_file_that_changed_after_the_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("file");
        fs::write(&path, b"four").unwrap();
        assert!(open_unchanged(&path, 4).is_ok());
        let changed = open_unchanged(&path, 5).unwrap_err().to_string();
        assert!(changed.contains("a build file changed while serving"));
        #[cfg(unix)]
        {
            let other = temp.path().join("other");
            fs::write(&other, b"four").unwrap();
            fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(&other, &path).unwrap();
            let linked = open_unchanged(&path, 4).unwrap_err().to_string();
            assert!(linked.contains("a build file changed while serving"));
        }
    }
}
