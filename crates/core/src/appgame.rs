//! Android private-storage game installer (#192).
//!
//! Copies only the six prepared game entries (`analysis/`, `romfs.pak`, `spirv.pak`,
//! `fonts/`, `aoc/` when present, and `libacnh_game.so`) into `<private>/game.partial/`,
//! resuming over matching-size files, atomically renames `game.partial/` to
//! `<private>/game/`, then marks the tree read-only (macOS will not rename a directory without
//! write permission). Writes nowhere outside the given private folder.

use crate::error::{Error, Result};
use crate::fsutil::{make_read_only_recursive, remove_tree_writable, set_writable};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

/// Final folder name inside the app's private storage.
pub const GAME_DIR: &str = "game";
/// Staging folder name while copying.
pub const PARTIAL_DIR: &str = "game.partial";

const REQUIRED_FILES: [&str; 4] = [
    "analysis/main.bin",
    "romfs.pak",
    "spirv.pak",
    "libacnh_game.so",
];

#[derive(Debug, Clone)]
struct CopyItem {
    src: PathBuf,
    rel: PathBuf,
    size: u64,
}

/// Install the prepared game from `source` into `dest` (inside `private_dir`), checking
/// that `free_bytes` covers the remaining bytes to copy.
pub fn install(source: &Path, private_dir: &Path, dest: &Path, free_bytes: u64) -> Result<PathBuf> {
    let ci = env_nonempty("CI") || env_nonempty("GITHUB_ACTIONS");
    let mut copy = |from: &Path, to: &Path| -> Result<()> {
        fs::copy(from, to)?;
        Ok(())
    };
    install_with(source, private_dir, dest, free_bytes, ci, &mut copy)
}

/// Install with explicit CI flag and file-copy seam for deterministic tests.
pub fn install_with(
    source: &Path,
    private_dir: &Path,
    dest: &Path,
    free_bytes: u64,
    ci: bool,
    copy_file: &mut dyn FnMut(&Path, &Path) -> Result<()>,
) -> Result<PathBuf> {
    check_dest_inside_private(private_dir, dest)?;
    let items = collect_copy_plan(source, ci)?;

    let partial = private_dir.join(PARTIAL_DIR);
    let mut needed_bytes: u64 = 0;
    for item in &items {
        let dst_file = partial.join(&item.rel);
        if !already_copied(&dst_file, item.size) {
            needed_bytes = needed_bytes.saturating_add(item.size);
        }
    }
    if free_bytes < needed_bytes {
        return Err(Error::Io(format!(
            "not enough free space: need {needed_bytes} bytes ({free_bytes} bytes available)"
        )));
    }

    fs::create_dir_all(&partial)?;
    for item in &items {
        let dst_file = partial.join(&item.rel);
        if already_copied(&dst_file, item.size) {
            continue;
        }
        if let Some(parent) = dst_file.parent() {
            fs::create_dir_all(parent)?;
            if parent.exists() {
                set_writable(parent)?;
            }
        }
        if dst_file.exists() {
            set_writable(&dst_file)?;
        }
        copy_file(&item.src, &dst_file)?;
    }

    finalize_partial(&partial, dest)
}

fn finalize_partial(partial: &Path, dest: &Path) -> Result<PathBuf> {
    if dest.exists() {
        remove_tree_writable(dest)?;
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    // Rename first, then make the tree read-only: macOS refuses to rename a directory that has no
    // write permission when its `..` entry must change (EACCES), so a read-only `game.partial/`
    // cannot always be moved into place.
    fs::rename(partial, dest)?;
    make_read_only_recursive(dest)?;
    Ok(dest.to_path_buf())
}

fn env_nonempty(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

fn check_dest_inside_private(private_dir: &Path, dest: &Path) -> Result<()> {
    let norm_private = normalize_path(private_dir)?;
    let norm_dest = normalize_path(dest)?;
    if !norm_dest.starts_with(&norm_private) || norm_dest == norm_private {
        return Err(Error::Unsupported(format!(
            "destination {} is outside private folder {}",
            dest.display(),
            private_dir.display()
        )));
    }
    if private_dir.exists() {
        let canon_private = fs::canonicalize(private_dir)?;
        let mut probe = private_dir.to_path_buf();
        if let Ok(rel) = norm_dest.strip_prefix(&norm_private) {
            for comp in rel.components() {
                probe.push(comp);
                if probe.exists() {
                    let canon_probe = fs::canonicalize(&probe)?;
                    if !canon_probe.starts_with(&canon_private) {
                        return Err(Error::Unsupported(format!(
                            "destination {} escapes private folder {}",
                            dest.display(),
                            private_dir.display()
                        )));
                    }
                }
            }
        }
    }
    Ok(())
}

fn normalize_path(path: &Path) -> Result<PathBuf> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return Err(Error::Unsupported(format!(
                        "invalid path {}",
                        path.display()
                    )));
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    Ok(out)
}

fn resolve_game_lib(source: &Path) -> Option<PathBuf> {
    let direct = source.join("libacnh_game.so");
    if direct.is_file() {
        return Some(direct);
    }
    let importer = source.join("game/android-arm64/libacnh_game.so");
    if importer.is_file() {
        return Some(importer);
    }
    None
}

fn collect_copy_plan(source: &Path, ci: bool) -> Result<Vec<CopyItem>> {
    if !source.is_dir() {
        return Err(Error::BadGameFolder(format!(
            "{} is not a folder",
            source.display()
        )));
    }
    for req in REQUIRED_FILES {
        let ok = if req == "libacnh_game.so" {
            resolve_game_lib(source).is_some()
        } else {
            source.join(req).is_file()
        };
        if !ok {
            return Err(Error::BadGameFolder(format!("{req} is missing")));
        }
    }

    let mut items = Vec::new();
    for dir_name in ["analysis", "fonts", "aoc"] {
        let dir = source.join(dir_name);
        if dir.is_dir() {
            collect_dir(&dir, Path::new(dir_name), &mut items)?;
        }
    }
    for file_name in ["romfs.pak", "spirv.pak"] {
        let src = source.join(file_name);
        let meta = fs::metadata(&src)?;
        items.push(CopyItem {
            src,
            rel: PathBuf::from(file_name),
            size: meta.len(),
        });
    }
    let lib_src = resolve_game_lib(source)
        .ok_or_else(|| Error::BadGameFolder("libacnh_game.so is missing".into()))?;
    let lib_meta = fs::metadata(&lib_src)?;
    items.push(CopyItem {
        src: lib_src,
        rel: PathBuf::from("libacnh_game.so"),
        size: lib_meta.len(),
    });

    items.sort_by(|a, b| a.rel.cmp(&b.rel));

    if ci {
        for item in &items {
            if item.size > 0 {
                return Err(Error::Build(format!(
                    "under CI, game file must be an empty decoy: {}",
                    item.rel.display()
                )));
            }
        }
    }

    Ok(items)
}

fn collect_dir(dir: &Path, rel_prefix: &Path, items: &mut Vec<CopyItem>) -> Result<()> {
    let mut entries = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        let rel = rel_prefix.join(entry.file_name());
        if file_type.is_dir() {
            collect_dir(&path, &rel, items)?;
        } else if file_type.is_file() {
            let meta = fs::metadata(&path)?;
            items.push(CopyItem {
                src: path,
                rel,
                size: meta.len(),
            });
        }
    }
    Ok(())
}

fn already_copied(dst: &Path, expected_size: u64) -> bool {
    fs::metadata(dst)
        .map(|m| m.is_file() && m.len() == expected_size)
        .unwrap_or(false)
}

/// One file entry in `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestFile {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

/// Prepared Android game manifest (`manifest.json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: u32,
    pub build_id: String,
    pub nx_game_abi: String,
    pub files: Vec<ManifestFile>,
}

impl Manifest {
    /// The one way to make a manifest to write: a real build id and `NX_GAME_ABI` are required
    /// (an app that expects either rejects a manifest without it), and so is at least one file.
    /// Files are sorted by path.
    pub fn new(build_id: &str, nx_game_abi: &str, mut files: Vec<ManifestFile>) -> Result<Self> {
        Self::check_stamp(build_id, nx_game_abi)?;
        if files.is_empty() {
            return Err(Error::Build("a manifest needs at least one file".into()));
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Manifest {
            version: 1,
            build_id: build_id.to_owned(),
            nx_game_abi: nx_game_abi.to_owned(),
            files,
        })
    }

    /// Refuse an empty build id or ABI, so a caller can stop before it does slow work.
    pub fn check_stamp(build_id: &str, nx_game_abi: &str) -> Result<()> {
        if build_id.trim().is_empty() {
            return Err(Error::Build(
                "a manifest needs the game's build id (--build-id)".into(),
            ));
        }
        if nx_game_abi.trim().is_empty() {
            return Err(Error::Build(
                "a manifest needs the game library's NX_GAME_ABI (--abi)".into(),
            ));
        }
        Ok(())
    }

    /// Hash every file under `root` (links followed; `.DS_Store` and any `manifest.json*` left
    /// out) into a manifest with paths relative to `root`, written with `/`.
    pub fn scan(root: &Path, build_id: &str, nx_game_abi: &str) -> Result<Self> {
        Self::scan_with_digests(root, build_id, nx_game_abi, &HashMap::new())
    }

    /// `scan`, but a file whose relative path is in `known` takes that SHA-256 instead of being
    /// read again: a pak hashed while it was copied is not read a second time.
    pub fn scan_with_digests(
        root: &Path,
        build_id: &str,
        nx_game_abi: &str,
        known: &HashMap<String, String>,
    ) -> Result<Self> {
        let mut files = Vec::new();
        collect_files(root, Path::new(""), known, &mut files)?;
        Self::new(build_id, nx_game_abi, files)
    }

    /// Write `manifest.json` into `root`: first check that the JSON parses back to this very
    /// manifest, that every path and digest is well formed, and that every listed file is there
    /// with the listed size; then write a temporary file and rename it, so the manifest is never
    /// half written.
    pub fn write_to(&self, root: &Path) -> Result<PathBuf> {
        let json = self.to_json();
        if Manifest::from_json(json.as_bytes())? != *self {
            return Err(Error::Build(
                "the manifest does not parse back to itself".into(),
            ));
        }
        self.validate(&[], "")?;
        for file in &self.files {
            let len = fs::metadata(root.join(&file.path))
                .map_err(|e| Error::Build(format!("{}: {e}", file.path)))?
                .len();
            if len != file.size {
                return Err(Error::Build(format!(
                    "{} is {len} bytes, the manifest says {}",
                    file.path, file.size
                )));
            }
        }
        let tmp = root.join("manifest.json.tmp");
        fs::write(&tmp, json.as_bytes())?;
        let dst = root.join("manifest.json");
        if dst.exists() {
            set_writable(&dst)?;
        }
        fs::rename(&tmp, &dst)?;
        Ok(dst)
    }

    /// Serialize the manifest as compact JSON.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\"version\":");
        out.push_str(&self.version.to_string());
        out.push_str(",\"build_id\":\"");
        push_json_escaped(&mut out, &self.build_id);
        out.push_str("\",\"nx_game_abi\":\"");
        push_json_escaped(&mut out, &self.nx_game_abi);
        out.push_str("\",\"files\":[");
        for (i, file) in self.files.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"path\":\"");
            push_json_escaped(&mut out, &file.path);
            out.push_str("\",\"size\":");
            out.push_str(&file.size.to_string());
            out.push_str(",\"sha256\":\"");
            push_json_escaped(&mut out, &file.sha256.to_ascii_lowercase());
            out.push_str("\"}");
        }
        out.push_str("]}");
        out
    }

    /// Parse a `manifest.json` payload.
    pub fn from_json(raw: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(raw)
            .map_err(|e| Error::BadGameFolder(format!("manifest.json is not valid UTF-8: {e}")))?;
        // serde_json bounds its own recursion (128 levels), so a hostile manifest cannot
        // overflow the stack, and it rejects trailing characters.
        let root: serde_json::Value = serde_json::from_str(text)
            .map_err(|e| Error::BadGameFolder(format!("manifest.json is not valid JSON: {e}")))?;
        let root = root
            .as_object()
            .ok_or_else(|| Error::BadGameFolder("manifest.json must be a JSON object".into()))?;

        let version = match root.get("version") {
            Some(v) => v
                .as_u64()
                .ok_or_else(|| {
                    Error::BadGameFolder("manifest.json version must be an integer".into())
                })
                .and_then(|n| {
                    u32::try_from(n).map_err(|_| {
                        Error::BadGameFolder("manifest.json version out of range".into())
                    })
                })?,
            None => 1,
        };
        let build_id = match root.get("build_id") {
            Some(v) => v
                .as_str()
                .ok_or_else(|| {
                    Error::BadGameFolder("manifest.json build_id must be a string".into())
                })?
                .to_owned(),
            None => String::new(),
        };
        let nx_game_abi = match root.get("nx_game_abi") {
            Some(v) => v
                .as_str()
                .ok_or_else(|| {
                    Error::BadGameFolder("manifest.json nx_game_abi must be a string".into())
                })?
                .to_owned(),
            None => String::new(),
        };
        let files_val = root
            .get("files")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| Error::BadGameFolder("manifest.json is missing files array".into()))?;

        let mut files = Vec::with_capacity(files_val.len());
        for entry in files_val {
            let obj = entry.as_object().ok_or_else(|| {
                Error::BadGameFolder("manifest.json files entry must be an object".into())
            })?;
            let path = obj
                .get("path")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    Error::BadGameFolder("manifest.json file entry is missing path".into())
                })?
                .to_owned();
            let size = obj
                .get("size")
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| {
                    Error::BadGameFolder(format!("manifest.json file '{path}' is missing size"))
                })?;
            let sha256 = obj
                .get("sha256")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    Error::BadGameFolder(format!("manifest.json file '{path}' is missing sha256"))
                })?
                .to_ascii_lowercase();
            files.push(ManifestFile { path, size, sha256 });
        }

        Ok(Manifest {
            version,
            build_id,
            nx_game_abi,
            files,
        })
    }

    /// Validate that the manifest's `build_id` is one of `expected_build_ids` (compared without
    /// regard to case; an empty set skips the check) and that its `NX_GAME_ABI` is `expected_abi`
    /// (empty skips it), and that every file entry has a safe relative path and valid SHA-256
    /// hex digest.
    pub fn validate(&self, expected_build_ids: &[&str], expected_abi: &str) -> Result<()> {
        if !expected_build_ids.is_empty()
            && !expected_build_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&self.build_id))
        {
            return Err(Error::Unsupported(format!(
                "game build id mismatch: expected one of {}, got {}",
                expected_build_ids.join(", "),
                self.build_id
            )));
        }
        if !expected_abi.is_empty() && self.nx_game_abi != expected_abi {
            return Err(Error::Unsupported(format!(
                "NX_GAME_ABI mismatch: expected {expected_abi}, got {}",
                self.nx_game_abi
            )));
        }
        let mut seen = HashSet::with_capacity(self.files.len());
        for file in &self.files {
            validate_manifest_path(&file.path)?;
            if !seen.insert(file.path.as_str()) {
                return Err(Error::BadGameFolder(format!(
                    "duplicate file in manifest.json: {}",
                    file.path
                )));
            }
            if file.sha256.len() != 64 || !file.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::BadGameFolder(format!(
                    "invalid sha256 in manifest.json for {}",
                    file.path
                )));
            }
        }
        Ok(())
    }
}

fn validate_manifest_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains("..")
        || path.contains('\\')
        || path.starts_with("manifest.json")
        || path.starts_with("user/")
        || path.starts_with("root/user/")
    {
        return Err(Error::BadGameFolder(format!(
            "invalid file path in manifest.json: {path}"
        )));
    }
    Ok(())
}

/// The build ids this app accepts in a downloaded game's manifest: those of every supported
/// game [`Version`](crate::version::Version), from the one list (`version::ALL`).
pub fn supported_build_ids() -> Vec<&'static str> {
    crate::version::ALL
        .into_iter()
        .map(crate::version::Version::build_id)
        .collect()
}

/// The `NX_GAME_ABI` this app was built with: the value `prepare::deliver::nx_game_abi` gives
/// for this source tree, taken at build time by the build script (a test keeps them equal).
pub const EXPECTED_NX_GAME_ABI: &str = env!("ACNH_NX_GAME_ABI");

/// Transport for fetching the game manifest and resumable file byte ranges.
pub trait DownloadTransport {
    /// Fetch the raw `manifest.json` bytes.
    fn fetch_manifest(&mut self) -> Result<Vec<u8>>;
    /// Fetch bytes for `path` starting at `offset`, writing them into `out` and returning the
    /// number of bytes written. `total` is the file's size from the manifest, so a transport
    /// can bound each request and check the answer against it.
    fn fetch_range(
        &mut self,
        path: &str,
        offset: u64,
        total: u64,
        out: &mut dyn Write,
    ) -> Result<u64>;
}

/// A [`DownloadTransport`] that reports the bytes fetched so far and can stop the download.
///
/// `watch(done, total)` is called as bytes arrive (`total` is the manifest's size sum, `done`
/// the bytes fetched by this transport, so a resumed download starts again from 0 for what it
/// already had); returning `false` cancels: the transfer stops and the call fails with
/// `Error::Io("download cancelled")`, leaving the partial files for a later resume.
pub struct Watched<'a, T> {
    inner: T,
    total: u64,
    done: u64,
    watch: &'a mut dyn FnMut(u64, u64) -> bool,
}

impl<'a, T: DownloadTransport> Watched<'a, T> {
    pub fn new(inner: T, watch: &'a mut dyn FnMut(u64, u64) -> bool) -> Self {
        Self {
            inner,
            total: 0,
            done: 0,
            watch,
        }
    }
}

struct CountingWriter<'w> {
    out: &'w mut dyn Write,
    total: u64,
    done: &'w mut u64,
    watch: &'w mut dyn FnMut(u64, u64) -> bool,
    cancelled: bool,
}

impl Write for CountingWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.out.write(buf)?;
        *self.done += n as u64;
        if !(self.watch)(*self.done, self.total) {
            self.cancelled = true;
            // Not `ErrorKind::Interrupted`: `write_all` and `io::copy` retry that kind, so a
            // cancel reported as an interrupt would never stop the transfer.
            return Err(std::io::Error::other("download cancelled"));
        }
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

impl<T: DownloadTransport> DownloadTransport for Watched<'_, T> {
    fn fetch_manifest(&mut self) -> Result<Vec<u8>> {
        let bytes = self.inner.fetch_manifest()?;
        if let Ok(manifest) = Manifest::from_json(&bytes) {
            self.total = manifest.files.iter().map(|f| f.size).sum();
        }
        if !(self.watch)(self.done, self.total) {
            return Err(Error::Io("download cancelled".into()));
        }
        Ok(bytes)
    }

    fn fetch_range(
        &mut self,
        path: &str,
        offset: u64,
        total: u64,
        out: &mut dyn Write,
    ) -> Result<u64> {
        let mut counting = CountingWriter {
            out,
            total: self.total,
            done: &mut self.done,
            watch: &mut *self.watch,
            cancelled: false,
        };
        let result = self.inner.fetch_range(path, offset, total, &mut counting);
        if counting.cancelled {
            return Err(Error::Io("download cancelled".into()));
        }
        result
    }
}

/// Download the prepared game into `<private_dir>/game.partial/`, resume partial files via
/// `DownloadTransport::fetch_range`, verify every file's size and SHA-256, and finalize into
/// `dest` (`<private_dir>/game/`).
pub fn download(
    private_dir: &Path,
    dest: &Path,
    free_bytes: u64,
    expected_build_ids: &[&str],
    expected_abi: &str,
    transport: &mut dyn DownloadTransport,
) -> Result<PathBuf> {
    check_dest_inside_private(private_dir, dest)?;

    let manifest_bytes = transport.fetch_manifest()?;
    let manifest = Manifest::from_json(&manifest_bytes)?;
    manifest.validate(expected_build_ids, expected_abi)?;

    let partial = private_dir.join(PARTIAL_DIR);
    let mut needed_bytes: u64 = 0;
    for item in &manifest.files {
        let dst_file = partial.join(&item.path);
        needed_bytes = needed_bytes.saturating_add(remaining_bytes(&dst_file, item)?);
    }
    if free_bytes < needed_bytes {
        return Err(Error::Io(format!(
            "not enough free space: need {needed_bytes} bytes ({free_bytes} bytes available)"
        )));
    }

    fs::create_dir_all(&partial)?;
    for item in &manifest.files {
        download_one(&partial, item, transport)?;
    }

    let manifest_dst = partial.join("manifest.json");
    if manifest_dst.exists() {
        set_writable(&manifest_dst)?;
    }
    fs::write(&manifest_dst, &manifest_bytes)?;

    finalize_partial(&partial, dest)
}

fn remaining_bytes(dst_file: &Path, item: &ManifestFile) -> Result<u64> {
    let Ok(meta) = fs::metadata(dst_file) else {
        return Ok(item.size);
    };
    if !meta.is_file() {
        return Ok(item.size);
    }
    let len = meta.len();
    if len == item.size {
        if sha256_file(dst_file)? == item.sha256 {
            return Ok(0);
        }
        return Ok(item.size);
    }
    if len < item.size {
        return Ok(item.size - len);
    }
    Ok(item.size)
}

fn download_one(
    partial: &Path,
    item: &ManifestFile,
    transport: &mut dyn DownloadTransport,
) -> Result<()> {
    let dst_file = partial.join(&item.path);
    if let Ok(meta) = fs::metadata(&dst_file) {
        if meta.is_file() && meta.len() == item.size && sha256_file(&dst_file)? == item.sha256 {
            return Ok(());
        }
    }

    if let Some(parent) = dst_file.parent() {
        fs::create_dir_all(parent)?;
        set_writable(parent)?;
    }

    for attempt in 0..2 {
        if attempt > 0 && dst_file.exists() {
            set_writable(&dst_file)?;
            fs::remove_file(&dst_file)?;
        }
        if let Ok(meta) = fs::metadata(&dst_file) {
            if !meta.is_file() || meta.len() > item.size {
                set_writable(&dst_file)?;
                fs::remove_file(&dst_file)?;
            }
        }

        if item.size == 0 {
            File::create(&dst_file)?;
        } else {
            let mut have = fs::metadata(&dst_file).map(|m| m.len()).unwrap_or(0);
            while have < item.size {
                if dst_file.exists() {
                    set_writable(&dst_file)?;
                }
                let mut file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&dst_file)?;
                let written = transport.fetch_range(&item.path, have, item.size, &mut file)?;
                file.flush()?;
                let new_len = fs::metadata(&dst_file)?.len();
                if written == 0 && new_len <= have {
                    return Err(Error::Io(format!(
                        "unexpected EOF downloading {} at offset {have}",
                        item.path
                    )));
                }
                have = new_len;
            }
        }

        let actual_len = fs::metadata(&dst_file)?.len();
        if actual_len == item.size && sha256_file(&dst_file)? == item.sha256 {
            return Ok(());
        }
        if attempt == 1 {
            let _ = fs::remove_file(&dst_file);
            return Err(Error::Io(format!(
                "{} failed SHA-256 verification twice",
                item.path
            )));
        }
    }
    unreachable!()
}

/// How much of `item` a stepwise download (a platform that moves the bytes itself, such as
/// iOS's background `URLSession`) already holds in `<private_dir>/game.partial/`, by the same
/// resume rule as `download`: a complete file with the right hash is `item.size`, a shorter one
/// is its length (the fetch continues from there), and a longer one, or one with the wrong hash,
/// is deleted and counts as 0. Creates `game.partial/`.
pub fn partial_bytes(private_dir: &Path, item: &ManifestFile) -> Result<u64> {
    let partial = private_dir.join(PARTIAL_DIR);
    fs::create_dir_all(&partial)?;
    let dst_file = partial.join(&item.path);
    let Ok(meta) = fs::metadata(&dst_file) else {
        return Ok(0);
    };
    let len = if meta.is_file() { meta.len() } else { u64::MAX };
    if len < item.size {
        return Ok(len);
    }
    if len == item.size && sha256_file(&dst_file)? == item.sha256 {
        return Ok(item.size);
    }
    set_writable(&dst_file)?;
    if meta.is_dir() {
        fs::remove_dir_all(&dst_file)?;
    } else {
        fs::remove_file(&dst_file)?;
    }
    Ok(0)
}

/// Check one file a stepwise download finished: true when it has the manifest's size and
/// SHA-256. A wrong one is deleted (so the next `partial_bytes` is 0) and is `Ok(false)`.
pub fn verify_partial(private_dir: &Path, item: &ManifestFile) -> Result<bool> {
    let dst_file = private_dir.join(PARTIAL_DIR).join(&item.path);
    if let Ok(meta) = fs::metadata(&dst_file) {
        if meta.is_file() && meta.len() == item.size && sha256_file(&dst_file)? == item.sha256 {
            return Ok(true);
        }
        set_writable(&dst_file)?;
        fs::remove_file(&dst_file)?;
    }
    Ok(false)
}

/// Finish a stepwise download: every file of `manifest_bytes` must be in `game.partial/` with its
/// size (the caller has checked the hashes, `verify_partial`); the manifest is written beside
/// them and `game.partial/` becomes `dest` in one rename, read-only, as `download` does.
pub fn install_partial(private_dir: &Path, dest: &Path, manifest_bytes: &[u8]) -> Result<PathBuf> {
    check_dest_inside_private(private_dir, dest)?;
    let manifest = Manifest::from_json(manifest_bytes)?;
    let partial = private_dir.join(PARTIAL_DIR);
    for item in &manifest.files {
        validate_manifest_path(&item.path)?;
        let ok = fs::metadata(partial.join(&item.path))
            .map(|m| m.is_file() && m.len() == item.size)
            .unwrap_or(false);
        if !ok {
            return Err(Error::Io(format!(
                "{} is not complete: the game was not installed",
                item.path
            )));
        }
    }
    let manifest_dst = partial.join("manifest.json");
    if manifest_dst.exists() {
        set_writable(&manifest_dst)?;
    }
    fs::write(&manifest_dst, manifest_bytes)?;
    finalize_partial(&partial, dest)
}

fn collect_files(
    dir: &Path,
    prefix: &Path,
    known: &HashMap<String, String>,
    out: &mut Vec<ManifestFile>,
) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == ".DS_Store" || name_str.starts_with("manifest.json") {
            continue;
        }
        let path = entry.path();
        let rel = prefix.join(&name);
        let meta = fs::metadata(&path)?;
        if meta.is_dir() {
            collect_files(&path, &rel, known, out)?;
        } else if meta.is_file() {
            let rel_str = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let sha256 = match known.get(&rel_str) {
                Some(sha256) => sha256.clone(),
                None => sha256_file(&path)?,
            };
            out.push(ManifestFile {
                path: rel_str,
                size: meta.len(),
                sha256,
            });
        }
    }
    Ok(())
}

/// Compute lowercase hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> Result<String> {
    Ok(crate::fsutil::size_and_sha256(path)?.1)
}

fn push_json_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
}
