//! NVN shaders built into the executable (not in any RomFS container): the Rust port of
//! `tools/maxwell/exefs_shaders.py`.
//!
//! Code blocks and control sections are found by their magics in the flat image that
//! `tools/nso2bin.py` writes. A block has no pointer to its control section, so each block is
//! paired with a control section whose fields describe it exactly. Blocks that a RomFS container
//! also holds are left out: every `manifest.tsv` next to the output folder is read first, so this
//! runs after the containers.
//!
//! Nothing here reads or writes game data: the finder only looks at the bytes it is given.

use crate::error::{Error, Result};
use crate::maxwell::containers;
use sha1::{Digest, Sha1};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

const CODE_MAGIC_COMPUTE: u32 = 0x1234_5679;
const CONTROL_MAGIC: u32 = 0x9876_1234;
/// `struct.pack("<Q", 0xe30000000007000f)`: every Maxwell program ends with it.
const EXIT: [u8; 8] = [0x0f, 0x00, 0x07, 0x00, 0x00, 0x00, 0x00, 0xe3];
/// How many bytes of a control section a group's output holds, as `containers.py --extract` does.
const CONTROL_SIZE: usize = 0x880;

/// What one run wrote and what it has to say (the Python's stdout and stderr lines).
pub struct Outcome {
    /// Code blocks written (`manifest.tsv` not counted).
    pub written: usize,
    pub notes: Vec<String>,
}

fn up(x: usize) -> usize {
    (x + 0xff) & !0xff
}

fn le_u32(d: &[u8], o: usize) -> Option<u32> {
    let b = d.get(o..o.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// All non-overlapping occurrences of `needle` in `d`, as `re.finditer` finds them.
fn find_all(d: &[u8], needle: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + needle.len() <= d.len() {
        if &d[i..i + needle.len()] == needle {
            out.push(i);
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

fn contains(d: &[u8], from: usize, to: usize, needle: &[u8]) -> bool {
    let end = to.min(d.len());
    let start = from.min(end);
    let region = &d[start..end];
    region.len() >= needle.len() && region.windows(needle.len()).any(|w| w == needle)
}

fn all_zero(d: &[u8], from: usize, to: usize) -> bool {
    let end = to.min(d.len());
    let start = from.min(end);
    d[start..end].iter().all(|&b| b == 0)
}

/// The Python slice `d[o:o+n]`: clamped at the end, empty when `o` is past it.
fn clamped(d: &[u8], o: usize, n: usize) -> &[u8] {
    if o >= d.len() {
        return &[];
    }
    let end = o.saturating_add(n).min(d.len());
    &d[o..end]
}

/// Whether control section `c` describes the code block at `p` exactly.
fn fits(d: &[u8], p: usize, c: usize) -> bool {
    let Some(size) = le_u32(d, c + 0x704) else {
        return false;
    };
    let Some(start) = le_u32(d, c + 0x708) else {
        return false;
    };
    let Some(plen) = le_u32(d, c + 0x6f8) else {
        return false;
    };
    let Some(csize) = le_u32(d, c + 0x6fc) else {
        return false;
    };
    let Some(coff) = le_u32(d, c + 0x700) else {
        return false;
    };
    let Some(magic) = le_u32(d, p) else {
        return false;
    };
    let compute = magic == CODE_MAGIC_COMPUTE;
    let (size, start, plen, csize, coff) = (
        size as usize,
        start as usize,
        plen as usize,
        csize as usize,
        coff as usize,
    );
    if p.saturating_add(size) > d.len()
        || start != if compute { 0x100 } else { 0x30 }
        || start.saturating_add(plen) > size
    {
        return false;
    }
    let program = p + start;
    let program_end = program + plen;
    if !contains(d, program, program_end, &EXIT) {
        return false;
    }
    if plen < 8 || all_zero(d, program_end - 8, program_end) {
        return false;
    }
    if csize != 0 {
        if coff != up(start + plen)
            || size != up(coff + csize)
            || !all_zero(d, p + coff + csize, p + size)
        {
            return false;
        }
    } else if size != up(start + plen) {
        return false;
    }
    if !all_zero(d, p + start + plen, p + up(start + plen)) {
        return false;
    }
    compute || matches!((le_u32(d, p + start).unwrap_or(0) >> 10) & 0xf, 1 | 5)
}

/// The embedded blocks as `(code offset, control offset)`, plus a note per block whose control
/// sections disagree (which is then skipped).
pub fn find(d: &[u8]) -> (Vec<(usize, usize)>, Vec<String>) {
    let control = CONTROL_MAGIC.to_le_bytes();
    let mut ctrls = Vec::new();
    for c in find_all(d, &control) {
        let size = le_u32(d, c + 0x704).unwrap_or(0);
        if c % 4 == 0 && c + CONTROL_SIZE <= d.len() && size > 0 && size < 1 << 24 {
            ctrls.push(c);
        }
    }

    let mut codes = Vec::new();
    let mut i = 0;
    while i + 0x30 <= d.len() {
        let header = (d[i] == 0x78 || d[i] == 0x79)
            && d[i + 1..i + 4] == [0x56, 0x34, 0x12]
            && d[i + 4..i + 0x30].iter().all(|&b| b == 0);
        if header {
            codes.push(i);
            i += 0x30;
        } else {
            i += 1;
        }
    }

    let mut notes = Vec::new();
    let mut found = Vec::new();
    for (index, &p) in codes.iter().enumerate() {
        // A block ends before the next one starts.
        let room = codes.get(index + 1).copied().unwrap_or(d.len()) - p;
        let mut cands: Vec<usize> = ctrls
            .iter()
            .copied()
            .filter(|&c| le_u32(d, c + 0x704).unwrap_or(0) as usize <= room && fits(d, p, c))
            .collect();
        if !cands.is_empty() {
            // A shorter size can also fit when the constant data happens to be zeros: take the longest.
            let size = cands
                .iter()
                .map(|&c| le_u32(d, c + 0x704).unwrap_or(0))
                .max()
                .unwrap_or(0);
            cands.retain(|&c| le_u32(d, c + 0x704).unwrap_or(0) == size);
        }
        let keys: HashSet<(&[u8], &[u8])> = cands
            .iter()
            .map(|&c| (clamped(d, c + 0x6f8, 0x14), clamped(d, c + 0x748, 0x10)))
            .collect();
        if keys.len() > 1 {
            notes.push(format!(
                "code at {p:#x}: {} control sections that disagree, skipped",
                cands.len()
            ));
        } else if let Some(&c) = cands.first() {
            found.push((p, c));
        }
    }
    (found, notes)
}

/// The hashes of the blocks the sibling groups already extracted (column 11 of their
/// `manifest.tsv`). Every folder beside `out` is read, except `out` itself.
fn known_from_siblings(out: &Path) -> Result<HashSet<String>> {
    let mut known = HashSet::new();
    let absolute = if out.is_absolute() {
        out.to_path_buf()
    } else {
        std::env::current_dir()?.join(out)
    };
    let Some(parent) = absolute.parent() else {
        return Ok(known);
    };
    let own = absolute.file_name();
    let Ok(entries) = fs::read_dir(parent) else {
        return Ok(known);
    };
    for entry in entries {
        let path = entry?.path();
        if !path.is_dir() || path.file_name() == own {
            continue;
        }
        let manifest = path.join("manifest.tsv");
        if !manifest.is_file() {
            continue;
        }
        known.extend(manifest_hashes(&fs::read_to_string(manifest)?));
    }
    Ok(known)
}

/// The `code_sha1_16` column (11th) of a `manifest.tsv`, skipping its header.
pub(crate) fn manifest_hashes(text: &str) -> Vec<String> {
    text.lines()
        .skip(1)
        .filter(|line| !line.is_empty())
        .filter_map(|line| line.split('\t').nth(10).map(str::to_owned))
        .collect()
}

fn sha1_16(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    let hex = format!("{:x}", hasher.finalize());
    hex[..16].to_string()
}

/// Find the blocks in `main` and write the new ones under `out`.
pub fn extract_in(repo: &Path, main: &Path, out: &Path) -> Result<Outcome> {
    if !containers::output_allowed(repo, out) {
        return Err(Error::Build(format!(
            "refusing to write game data into the repository outside private/: {}",
            out.display()
        )));
    }
    let data = fs::read(main)?;
    extract_bytes(&data, out)
}

fn extract_bytes(d: &[u8], out: &Path) -> Result<Outcome> {
    let known = known_from_siblings(out)?;
    let (found, mut notes) = find(d);
    fs::create_dir_all(out)?;
    let mut manifest = String::from(
        "id\tstage\tcode_off\tcode_size\tctrl_off\tctrl_size\tprogram_start\tprogram_bytes\t\
         const_off\tconst_size\tcode_sha1_16\tcode_file\tctrl_file\n",
    );
    let mut seen: HashSet<String> = HashSet::new();
    for (p, c) in found {
        let size = le_u32(d, c + 0x704).unwrap_or(0) as usize;
        let code = clamped(d, p, size);
        let ctrl = clamped(d, c, CONTROL_SIZE);
        let hash = sha1_16(code);
        if seen.contains(&hash) || known.contains(&hash) {
            continue;
        }
        seen.insert(hash.clone());
        let stage = if le_u32(d, p) == Some(CODE_MAGIC_COMPUTE) {
            "compute"
        } else {
            match (le_u32(d, p + 0x30).unwrap_or(0) >> 10) & 0xf {
                1 => "vertex",
                _ => "pixel",
            }
        };
        let ctrl_file = format!("ctrl_{}.bin", sha1_16(ctrl));
        fs::write(out.join(format!("code_{hash}.bin")), code)?;
        fs::write(out.join(&ctrl_file), ctrl)?;
        manifest.push_str(&format!(
            "main/{p:#x}/{stage}\t{stage}\t{p:#x}\t{size:#x}\t{c:#x}\t{CONTROL_SIZE:#x}\t\
             {start:#x}\t{length:#x}\t{const_off:#x}\t{const_size:#x}\t{hash}\tcode_{hash}.bin\t{ctrl_file}\n",
            start = le_u32(d, c + 0x708).unwrap_or(0),
            length = le_u32(d, c + 0x6f8).unwrap_or(0),
            const_off = le_u32(d, c + 0x700).unwrap_or(0),
            const_size = le_u32(d, c + 0x6fc).unwrap_or(0),
        ));
    }
    fs::write(out.join("manifest.tsv"), manifest)?;
    notes.push(format!(
        "{} code blocks extracted to {}",
        seen.len(),
        out.display()
    ));
    Ok(Outcome {
        written: seen.len(),
        notes,
    })
}
