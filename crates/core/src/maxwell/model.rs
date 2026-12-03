//! The shader code blocks that only models carry, as one extraction group: the Rust port of
//! `tools/maxwell/model_shaders.py`.
//!
//! Many `Model/*.Nin_NX_NVN.zs` archives hold their own shading model with variations no other
//! container has. A full extraction of every model would write the same block tens of thousands
//! of times, so this keeps only what the other groups do not have: every `manifest.tsv` under the
//! output folder is read first, and blocks already seen are skipped.
//!
//! Nothing here reads or writes game data: the readers only look at the bytes they are given.

use crate::error::{Error, Result};
use crate::maxwell::containers;
use crate::maxwell::yaz0;
use sha1::{Digest, Sha1};
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;

use super::exefs::manifest_hashes;

const GROUP: &str = "model";
const MANIFEST_HEADER: &str = "id\tstage\tcode_off\tcode_size\tctrl_off\tctrl_size\t\
                              program_start\tprogram_bytes\tconst_off\tconst_size\tcode_sha1_16\t\
                              code_file\tctrl_file\n";

/// What one run wrote and what it has to say (the Python's stdout lines).
pub struct Outcome {
    /// New code blocks written (`manifest.tsv` not counted).
    pub rows: usize,
    /// Archives the parsers did not know.
    pub failed: usize,
    pub notes: Vec<String>,
}

/// One stage whose code no other group has: the manifest fields and the two byte blobs.
struct Found {
    id: String,
    kind: String,
    code_off: usize,
    code_size: usize,
    ctrl_off: usize,
    ctrl_size: usize,
    start: u32,
    length: u32,
    const_off: u32,
    const_size: u32,
    hash: String,
    code: Vec<u8>,
    ctrl: Vec<u8>,
}

fn clamped(d: &[u8], o: usize, n: usize) -> &[u8] {
    if o >= d.len() {
        return &[];
    }
    let end = o.saturating_add(n).min(d.len());
    &d[o..end]
}

fn ends_with(path: &Path, suffix: &str) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(suffix))
}

/// A `.zs` is zstd, and the result may still be Yaz0 (`containers.read_file`).
fn read_file(path: &Path) -> Result<Vec<u8>> {
    let mut data = fs::read(path)?;
    if ends_with(path, ".zs") {
        data = zstd_decompress(&data)?;
    }
    if yaz0::is_yaz0(&data) {
        data = yaz0::decompress(&data)?;
    }
    Ok(data)
}

fn zstd_decompress(data: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(data)
        .map_err(|error| Error::Build(format!("zstd: {error}")))?;
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|error| Error::Build(format!("zstd: {error}")))?;
    Ok(out)
}

fn sha1_16(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    let hex = format!("{:x}", hasher.finalize());
    hex[..16].to_string()
}

/// The blocks the other groups already have: every `manifest.tsv` under `root`, except the one in
/// the `model` group itself.
fn known_hashes(root: &Path) -> Result<HashSet<String>> {
    let mut known = HashSet::new();
    walk_known(root, &mut known)?;
    Ok(known)
}

fn walk_known(dir: &Path, known: &mut HashSet<String>) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let mut subdirs = Vec::new();
    let mut has_manifest = false;
    for entry in entries {
        let path = entry?.path();
        if path.is_dir() {
            subdirs.push(path);
        } else if path.file_name().and_then(|name| name.to_str()) == Some("manifest.tsv") {
            has_manifest = true;
        }
    }
    if has_manifest && dir.file_name().and_then(|name| name.to_str()) != Some(GROUP) {
        let text = fs::read_to_string(dir.join("manifest.tsv"))?;
        known.extend(manifest_hashes(&text));
    }
    subdirs.sort();
    for sub in subdirs {
        walk_known(&sub, known)?;
    }
    Ok(())
}

/// The stages of one model file whose code no other group has, or the parse error.
fn scan(path: &Path, known: &HashSet<String>) -> (Vec<Found>, Option<String>) {
    let data = match read_file(path) {
        Ok(data) => data,
        Err(error) => return (Vec::new(), Some(error.to_string())),
    };
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_owned();
    let data = Rc::new(data);
    let container = match containers::open_blob(&data, 0, data.len(), &name, false) {
        Ok(Some(container)) => container,
        Ok(None) => return (Vec::new(), None),
        Err(error) => return (Vec::new(), Some(error.to_string())),
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for stage in containers::all_stages(&container) {
        if known.contains(&stage.hash) || seen.contains(&stage.hash) {
            continue;
        }
        seen.insert(stage.hash.clone());
        let source = stage.data.as_slice();
        out.push(Found {
            id: stage.id.clone(),
            kind: stage.kind.clone(),
            code_off: stage.code_off,
            code_size: stage.code_size,
            ctrl_off: stage.ctrl_off,
            ctrl_size: stage.ctrl_size,
            start: stage.start,
            length: stage.length,
            const_off: stage.const_off,
            const_size: stage.const_size,
            hash: stage.hash.clone(),
            code: clamped(source, stage.code_off, stage.code_size).to_vec(),
            ctrl: clamped(source, stage.ctrl_off, stage.ctrl_size).to_vec(),
        });
    }
    (out, None)
}

/// The `*.Nin_NX_NVN.zs` archives under `models`, in the Python's sorted order.
fn archives(models: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(models)? {
        let path = entry?.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".Nin_NX_NVN.zs"))
        {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// What [`scan`] returns for one archive.
type Scanned = (Vec<Found>, Option<String>);

/// [`scan`] over `files` on up to `jobs` threads, the results in the order of `files`.
fn scan_all(files: &[PathBuf], known: &HashSet<String>, jobs: usize) -> Vec<Scanned> {
    let next = AtomicUsize::new(0);
    let slots: Vec<Mutex<Option<Scanned>>> = files.iter().map(|_| Mutex::new(None)).collect();
    thread::scope(|scope| {
        for _ in 0..jobs.clamp(1, files.len().max(1)) {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(path) = files.get(index) else {
                    break;
                };
                let scanned = scan(path, known);
                *slots[index]
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(scanned);
            });
        }
    });
    slots
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .unwrap_or_else(|| (Vec::new(), Some("scan did not finish".to_owned())))
        })
        .collect()
}

/// Extract the model-only blocks from `models` under `root/model`, scanning archives on up to
/// `jobs` threads (the Python's `--jobs` pool); the manifest keeps the sorted archive order.
pub fn extract_in(repo: &Path, models: &Path, root: &Path, jobs: usize) -> Result<Outcome> {
    let out = root.join(GROUP);
    if !containers::output_allowed(repo, &out) {
        return Err(Error::Build(format!(
            "refusing to write game data into the repository outside private/: {}",
            out.display()
        )));
    }
    let known = known_hashes(root)?;
    let files = archives(models)?;
    let mut notes = vec![format!(
        "{} model archives, {} code blocks known from the other groups",
        files.len(),
        known.len()
    )];
    fs::create_dir_all(&out)?;
    let mut manifest = String::from(MANIFEST_HEADER);
    let mut written: HashSet<String> = HashSet::new();
    let mut rows = 0;
    let mut failed = 0;
    // Batches keep only a few archives' blocks in memory at once.
    let batch = jobs.max(1) * 16;
    let scanned = files
        .chunks(batch)
        .flat_map(|chunk| scan_all(chunk, &known, jobs));
    for (n, (path, (stages, error))) in files.iter().zip(scanned).enumerate() {
        if error.is_some() {
            failed += 1;
        }
        let base = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        for found in stages {
            if written.contains(&found.hash) {
                continue;
            }
            let rest = found
                .id
                .split_once('/')
                .map(|(_, rest)| rest)
                .unwrap_or(&found.id);
            let sid = format!("{base}/{rest}");
            let code_file = format!("code_{}.bin", found.hash);
            let ctrl_file = format!("ctrl_{}.bin", sha1_16(&found.ctrl));
            fs::write(out.join(&code_file), &found.code)?;
            fs::write(out.join(&ctrl_file), &found.ctrl)?;
            written.insert(found.hash.clone());
            manifest.push_str(&format!(
                "{sid}\t{}\t{:#x}\t{:#x}\t{:#x}\t{:#x}\t{:#x}\t{:#x}\t{:#x}\t{:#x}\t{}\t{code_file}\t{ctrl_file}\n",
                found.kind,
                found.code_off,
                found.code_size,
                found.ctrl_off,
                found.ctrl_size,
                found.start,
                found.length,
                found.const_off,
                found.const_size,
                found.hash
            ));
            rows += 1;
        }
        if (n + 1) % 2000 == 0 {
            notes.push(format!(
                "  {}/{} archives, {rows} new code blocks",
                n + 1,
                files.len()
            ));
        }
    }
    fs::write(out.join("manifest.tsv"), manifest)?;
    notes.push(format!(
        "{rows} code blocks only in models -> {} ({failed} archives not parsed)",
        out.display()
    ));
    Ok(Outcome {
        rows,
        failed,
        notes,
    })
}
