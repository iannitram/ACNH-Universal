//! Switch Maxwell shader container parser (`BNSH`, `FSHA`, `VFXB`, `BAHS`, `SARC`, `Yaz0`).
//!
//! Pure-Rust port of `tools/maxwell/containers.py` with byte-identical diagnostics and recursive
//! `open_blob` unwrapping (for example, `Yaz0` inside a `SARC` member, or `BNSH`/`FSHA` embedded
//! inside a `VFXB` visual-effect section).
//!
//! # Binary Magic & Shader Stage Identification
//!
//! - **Outer Containers**: `BNSH\0\0\0\0` (NintendoWare binary shader), `FSHA    ` (res shader
//!   archive), `VFXB    ` (particle/VFX binary), and nested `SARC`/`Yaz0` envelopes.
//! - **Stage Headers**: Graphics stages (`vertex`, `hull`, `domain`, `geometry`, `pixel`) carry a
//!   `0x30`-byte prefix starting with `0x1234_5678`; `compute` stages start with `0x1234_5679`;
//!   companion NVN control sections start with `0x9876_1234`.
//! - **Stage Hash**: First 16 lowercase hex digits of `SHA-1(code_bytes)`, matching the runtime's
//!   `spirv.pak` lookup keys.
//!
//! Operates strictly on caller-supplied byte slices without persisting or logging game assets.

use crate::error::{Error, Result};
use crate::maxwell::yaz0;
use sha1::{Digest, Sha1};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const STAGES: [&str; 6] = ["vertex", "hull", "domain", "geometry", "pixel", "compute"];

/// First word of the 0x30-byte header in front of vertex..pixel code.
const CODE_MAGIC_GRAPHICS: u32 = 0x12345678;
/// Same header in front of compute code.
const CODE_MAGIC_COMPUTE: u32 = 0x12345679;
/// First word of an NVN control section.
const CONTROL_MAGIC: u32 = 0x98761234;

const BNSH_MAGIC: &[u8] = b"BNSH\0\0\0\0";
const FSHA_MAGIC: &[u8] = b"FSHA    ";
const VFXB_MAGIC: &[u8] = b"VFXB    ";

/// One shader stage of one program: where its code and control section are, in the buffer
/// their offsets refer to (a nested Yaz0 member has its own).
pub struct Stage {
    pub id: String,
    pub kind: String,
    pub code_off: usize,
    pub code_size: usize,
    pub ctrl_off: usize,
    pub ctrl_size: usize,
    /// The buffer the offsets refer to.
    pub data: Rc<Vec<u8>>,
    /// SHA-1 of the code block, first 16 hex digits.
    pub hash: String,
    pub start: u32,
    pub length: u32,
    pub const_off: u32,
    pub const_size: u32,
    pub problems: Vec<String>,
}

/// A shader-bearing file (or part of one). `programs` is a list of `(name, stages)`.
pub struct Container {
    pub kind: String,
    pub path: String,
    pub off: usize,
    pub size: usize,
    pub programs: Vec<(String, Vec<Stage>)>,
    /// Distinct compiled variations (programs with code).
    pub variations: usize,
    /// Human-readable lines, printed under the header by [`describe`].
    pub info: Vec<String>,
    pub children: Vec<Container>,
    /// Programs as the engine names them (FSHA shading-model programs, BAHS programs).
    pub named: usize,
}

impl Container {
    fn new(kind: &str, path: &str, off: usize, size: usize) -> Container {
        Container {
            kind: kind.to_string(),
            path: path.to_string(),
            off,
            size,
            programs: Vec::new(),
            variations: 0,
            info: Vec::new(),
            children: Vec::new(),
            named: 0,
        }
    }
}

fn eof(o: usize) -> Error {
    Error::Build(format!("containers: read past the end at {o:#x}"))
}

fn bytes_at(d: &[u8], o: usize, n: usize) -> Result<&[u8]> {
    o.checked_add(n)
        .and_then(|end| d.get(o..end))
        .ok_or_else(|| eof(o))
}

fn u16(d: &[u8], o: usize) -> Result<u16> {
    let b = bytes_at(d, o, 2)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn u32(d: &[u8], o: usize) -> Result<u32> {
    let b = bytes_at(d, o, 4)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn s32(d: &[u8], o: usize) -> Result<i32> {
    let b = bytes_at(d, o, 4)?;
    Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u64(d: &[u8], o: usize) -> Result<u64> {
    let b = bytes_at(d, o, 8)?;
    Ok(u64::from_le_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}

/// The Python slice `d[o:o+n]`: clamped at the end, empty when `o` is past it.
fn clamped(d: &[u8], o: usize, n: usize) -> &[u8] {
    if o >= d.len() {
        return &[];
    }
    let end = o.saturating_add(n).min(d.len());
    &d[o..end]
}

fn has_at(d: &[u8], o: usize, magic: &[u8]) -> bool {
    d.get(o..o.saturating_add(magic.len()))
        .is_some_and(|s| s == magic)
}

fn any_nonzero(d: &[u8], from: usize, to: usize) -> bool {
    let from = from.min(d.len());
    let to = to.min(d.len());
    from < to && d[from..to].iter().any(|&b| b != 0)
}

/// nn::util BinString: u16 length, then the characters (NUL terminated).
fn binstr(d: &[u8], o: usize) -> Result<String> {
    let n = u16(d, o)? as usize;
    let available = d.get(o.saturating_add(2)..).unwrap_or(&[]);
    let take = available.len().min(n);
    Ok(String::from_utf8_lossy(&available[..take]).into_owned())
}

fn cstr(d: &[u8], o: usize) -> Result<String> {
    let available = clamped(d, o, 256);
    let end = available
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| Error::Build(format!("containers: no string terminator at {o:#x}")))?;
    Ok(String::from_utf8_lossy(&available[..end]).into_owned())
}

/// nn::util ResDic (a Patricia tree): the keys in entry order. Signature `_DIC` in BNSH, 0 in FSHA.
fn resdic(d: &[u8], base: usize, off: usize) -> Result<Vec<String>> {
    if off == 0 {
        return Ok(Vec::new());
    }
    let o = base + off;
    let sig = clamped(d, o, 4);
    if !(sig.starts_with(b"_DIC") || sig.starts_with(b"\0\0\0\0")) || s32(d, o + 8)? != -1 {
        return Err(Error::Build(format!("containers: no dictionary at {o:#x}")));
    }
    let count = u32(d, o + 4)? as usize;
    let mut out = Vec::with_capacity(count);
    for k in 1..=count {
        let ptr = u64(d, o + 8 + k * 0x10 + 8)? as usize;
        out.push(binstr(d, base + ptr)?);
    }
    Ok(out)
}

/// One `_RLT` section: `(position, size, first, count)`.
type RltSection = (u32, u32, u32, u32);
/// `_RLT` sections and the positions of its pointers.
type Rlt = (Vec<RltSection>, Vec<usize>);

/// nn::util RelocationTable (`_RLT`): sections and the positions of its pointers.
fn rlt(d: &[u8], base: usize, off: usize) -> Result<Rlt> {
    let o = base + off;
    if !has_at(d, o, b"_RLT") {
        return Err(Error::Build(format!("containers: no _RLT at {o:#x}")));
    }
    let nsec = u32(d, o + 8)? as usize;
    let mut sections = Vec::with_capacity(nsec);
    for k in 0..nsec {
        let at = o + 0x10 + k * 0x18;
        let position = u32(d, at + 8)?;
        let size = u32(d, at + 0x0C)?;
        let first = u32(d, at + 0x10)?;
        let count = u32(d, at + 0x14)?;
        sections.push((position, size, first, count));
    }
    let entries = o + 0x10 + nsec * 0x18;
    let mut ptrs = Vec::new();
    for &(_, _, first, count) in &sections {
        for k in first..first + count {
            let at = entries + k as usize * 8;
            let pos = u32(d, at)? as usize;
            let structs = u16(d, at + 4)? as usize;
            let n = bytes_at(d, at + 6, 1)?[0] as usize;
            let skip = bytes_at(d, at + 7, 1)?[0] as usize;
            for s in 0..structs {
                for p in 0..n {
                    ptrs.push(pos + (s * (n + skip) + p) * 8);
                }
            }
        }
    }
    Ok((sections, ptrs))
}

impl Stage {
    fn new(
        id: String,
        kind: &str,
        code_off: usize,
        code_size: usize,
        ctrl_off: usize,
        ctrl_size: usize,
        data: &Rc<Vec<u8>>,
    ) -> Result<Stage> {
        let b = data.as_slice();
        let code = clamped(b, code_off, code_size);
        let mut hasher = Sha1::new();
        hasher.update(code);
        let hex = format!("{:x}", hasher.finalize());
        let hash = hex[..16].to_string();
        let full = ctrl_size >= 0x710;
        let start = if full { u32(b, ctrl_off + 0x708)? } else { 0 };
        let length = if full { u32(b, ctrl_off + 0x6F8)? } else { 0 };
        let const_off = if full { u32(b, ctrl_off + 0x700)? } else { 0 };
        let const_size = if full { u32(b, ctrl_off + 0x6FC)? } else { 0 };
        let mut stage = Stage {
            id,
            kind: kind.to_string(),
            code_off,
            code_size,
            ctrl_off,
            ctrl_size,
            data: Rc::clone(data),
            hash,
            start,
            length,
            const_off,
            const_size,
            problems: Vec::new(),
        };
        stage.problems = check_stage(&stage, b)?;
        Ok(stage)
    }
}

/// What does not match the layout we expect. Empty = the stage looks right.
fn check_stage(st: &Stage, d: &[u8]) -> Result<Vec<String>> {
    let mut bad = Vec::new();
    let code_end = st.code_off.checked_add(st.code_size);
    let ctrl_end = st.ctrl_off.checked_add(st.ctrl_size);
    if code_end.is_none_or(|end| end > d.len()) || ctrl_end.is_none_or(|end| end > d.len()) {
        return Ok(vec!["out of file".to_string()]);
    }
    let magic = u32(d, st.code_off)?;
    let want = if st.kind == "compute" {
        CODE_MAGIC_COMPUTE
    } else {
        CODE_MAGIC_GRAPHICS
    };
    // SDK 20 (ACNH): compute code has no NVN header; the program starts at 0 (control +0x708).
    let headerless = st.kind == "compute" && st.start == 0 && st.ctrl_size >= 0x710;
    if magic != want && !headerless {
        bad.push(format!("code magic {magic:#x}"));
    }
    if u32(d, st.ctrl_off)? != CONTROL_MAGIC {
        bad.push("control magic".to_string());
    } else if st.ctrl_size >= 0x710 {
        let c = st.code_off;
        let end = st.start as u64 + st.length as u64;
        if u32(d, st.ctrl_off + 0x704)? != st.code_size as u32 {
            bad.push("ctrl+0x704 != code size".to_string());
        }
        if any_nonzero(d, c + 4, c + st.start as usize) {
            bad.push("header not zero".to_string());
        }
        let aligned_end = (end + 0xFF) & !0xFFu64;
        let aligned_size = (st.const_off as u64 + st.const_size as u64 + 0xFF) & !0xFFu64;
        if st.const_off as u64 != aligned_end || st.code_size as u64 != aligned_size {
            bad.push("program / constants / size do not line up".to_string());
        } else if any_nonzero(d, c + end as usize, c + st.const_off as usize)
            || any_nonzero(
                d,
                c + st.const_off as usize + st.const_size as usize,
                c + st.code_size,
            )
        {
            bad.push("padding not zero".to_string());
        }
    }
    if st.kind != "compute" {
        let sph = u32(d, st.code_off + 0x30)?;
        let t = (sph >> 10) & 0xF;
        let name = match t {
            1 => Some("vertex"),
            2 => Some("hull"),
            3 => Some("domain"),
            4 => Some("geometry"),
            5 => Some("pixel"),
            _ => None,
        };
        if name != Some(st.kind.as_str()) {
            bad.push(format!("SPH type {t}"));
        }
    }
    Ok(bad)
}

/// BNSH: nn::gfx ResShaderFile. All pointers inside are offsets from `base`.
fn parse_bnsh(d: &Rc<Vec<u8>>, base: usize, path: &str, reflect: bool) -> Result<Container> {
    let b = d.as_slice();
    if !has_at(b, base, BNSH_MAGIC) {
        return Err(Error::Build(format!("containers: no BNSH at {base:#x}")));
    }
    let ver = u32(b, base + 8)?;
    let first_block = u16(b, base + 0x16)? as usize;
    let rlt_off = u32(b, base + 0x18)? as usize;
    let size = u32(b, base + 0x1C)? as usize;
    let mut c = Container::new("BNSH", path, base, size);
    let g = base + first_block;
    if !has_at(b, g, b"grsc") {
        return Err(Error::Build(format!("containers: no grsc block at {g:#x}")));
    }
    let api = u16(b, g + 0x10)?;
    let api_ver = u16(b, g + 0x12)?;
    let code_type = bytes_at(b, g + 0x14, 1)?[0];
    let compiler = u32(b, g + 0x18)?;
    let nvar = u32(b, g + 0x1C)? as usize;
    let var_array = u64(b, g + 0x20)? as usize;
    let pool = u64(b, g + 0x28)? as usize;
    let pool_prop = u32(b, base + pool)?;
    let pool_size = u32(b, base + pool + 4)? as usize;
    let pool_off = u64(b, base + pool + 8)? as usize;
    let (sections, ptrs) = rlt(b, base, rlt_off)?;
    c.info.push(format!(
        "version {}.{}.{}, api {} (4 = NVN) v{}, code type {}, compiler {:#x}, {} variations",
        ver >> 16,
        (ver >> 8) & 0xFF,
        ver & 0xFF,
        api,
        api_ver,
        code_type,
        compiler,
        nvar
    ));
    c.info.push(format!(
        "code pool {:#x}..{:#x} ({:#x} bytes, property {:#x}); _RLT at {:#x}: {} sections, {} pointers",
        pool_off,
        pool_off + pool_size,
        pool_size,
        pool_prop,
        rlt_off,
        sections.len(),
        ptrs.len()
    ));
    for k in 0..nvar {
        let binary = u64(b, base + var_array + k * 0x40 + 0x10)? as usize;
        if binary == 0 {
            c.programs.push((format!("v{k:05}"), Vec::new()));
            continue;
        }
        c.variations += 1;
        let p = base + binary;
        let mut stages = Vec::new();
        for (s, kind) in STAGES.iter().enumerate() {
            let sc = u64(b, p + 8 + s * 8)? as usize;
            if sc == 0 {
                continue;
            }
            let sc = base + sc;
            let ctrl = u64(b, sc + 8)? as usize;
            let code = u64(b, sc + 0x10)? as usize;
            let code_size = u32(b, sc + 0x18)? as usize;
            let ctrl_size = u32(b, sc + 0x1C)? as usize;
            stages.push(Stage::new(
                format!("{path}/v{k:05}/{kind}"),
                kind,
                base + code,
                code_size,
                base + ctrl,
                ctrl_size,
                d,
            )?);
        }
        c.programs.push((format!("v{k:05}"), stages));
        if reflect {
            let refl = u64(b, p + 0x78)? as usize;
            if refl != 0 {
                for (s, kind) in STAGES.iter().enumerate() {
                    let r = u64(b, base + refl + s * 8)? as usize;
                    if r != 0 {
                        c.info
                            .push(format!("  v{k:05} {kind:8} {}", reflection(b, base, r)?));
                    }
                }
            }
        }
    }
    let mut blocks: Vec<(usize, usize)> = c
        .programs
        .iter()
        .flat_map(|(_, stages)| stages.iter())
        .map(|s| (s.code_off.saturating_sub(base), s.code_size))
        .collect();
    blocks.sort_unstable();
    blocks.dedup();
    let mut ctrls: Vec<usize> = c
        .programs
        .iter()
        .flat_map(|(_, stages)| stages.iter())
        .map(|s| s.ctrl_off.saturating_sub(base))
        .collect();
    ctrls.sort_unstable();
    ctrls.dedup();
    let mut at = pool_off;
    let mut gaps = 0usize;
    for &(off, n) in &blocks {
        if off != at {
            gaps += 1;
        }
        at = at.max(off + n);
    }
    let block_bytes: usize = blocks.iter().map(|&(_, n)| n).sum();
    let inside = ctrls
        .iter()
        .filter(|&&x| pool_off <= x && x < pool_off + pool_size)
        .count();
    c.info.push(format!(
        "{} distinct code blocks, {:#x} bytes, {} to {:#x} ({} the pool); {} distinct control sections, {} inside the pool",
        blocks.len(),
        block_bytes,
        if gaps == 0 {
            "back to back from the pool start".to_string()
        } else {
            format!("{gaps} gaps")
        },
        at,
        if at <= pool_off + pool_size {
            "inside"
        } else {
            "PAST"
        },
        ctrls.len(),
        inside
    ));
    Ok(c)
}

/// ResShaderReflectionStageData (0x60): dictionaries of names and the slot of each one.
fn reflection(d: &[u8], base: usize, r: usize) -> Result<String> {
    let o = base + r;
    let mut dics = Vec::with_capacity(6);
    for k in 0..5 {
        dics.push(resdic(d, base, u64(d, o + k * 8)? as usize)?);
    }
    dics.push(resdic(d, base, u64(d, o + 0x50)? as usize)?);
    let offs = [
        0u32,
        u32(d, o + 0x28)?,
        u32(d, o + 0x2C)?,
        u32(d, o + 0x30)?,
        u32(d, o + 0x34)?,
        u32(d, o + 0x4C)?,
    ];
    let slots = u64(d, o + 0x38)? as usize;
    let wg = [u32(d, o + 0x40)?, u32(d, o + 0x44)?, u32(d, o + 0x48)?];
    let labels = ["in", "out", "sampler", "cbuf", "ssbo", "image"];
    let mut parts = Vec::new();
    for (i, label) in labels.iter().enumerate() {
        let names = &dics[i];
        if names.is_empty() {
            continue;
        }
        let mut items = Vec::with_capacity(names.len());
        for (j, name) in names.iter().enumerate() {
            let slot = s32(d, base + slots + (offs[i] as usize + j) * 4)?;
            items.push(format!("{name}@{slot}"));
        }
        parts.push(format!("{label}[{}]", items.join(", ")));
    }
    if wg.iter().any(|&x| x != 0) {
        parts.push(format!("workgroup ({}, {}, {})", wg[0], wg[1], wg[2]));
    }
    Ok(parts.join(" "))
}

/// FSHA: NW G3d2 ResShaderArchive (.bfsha).
fn parse_fsha(d: &Rc<Vec<u8>>, base: usize, path: &str, reflect: bool) -> Result<Container> {
    let b = d.as_slice();
    if !has_at(b, base, FSHA_MAGIC) {
        return Err(Error::Build(format!("containers: no FSHA at {base:#x}")));
    }
    let ver = u32(b, base + 8)?;
    let size = u32(b, base + 0x1C)? as usize;
    let mut c = Container::new("FSHA", path, base, size);
    let arc = base + u64(b, base + 0x20)? as usize;
    let name = binstr(b, base + u64(b, arc)? as usize)?;
    let models = u64(b, arc + 0x10)? as usize;
    let nmodels = u16(b, arc + 0x40)? as usize;
    c.info.push(format!(
        "archive '{}', version {}.{}.{}, {} shading models",
        name,
        ver >> 16,
        (ver >> 8) & 0xFF,
        ver & 0xFF,
        nmodels
    ));
    for m in 0..nmodels {
        let o = base + models + m * 0x100;
        let mname = binstr(b, base + u64(b, o)? as usize)?;
        let mut dic: Vec<(String, Vec<String>)> = Vec::new();
        for (label, key) in [
            ("static options", 0x10usize),
            ("dynamic options", 0x20),
            ("attributes", 0x30),
            ("samplers", 0x40),
            ("images", 0x50),
            ("uniform blocks", 0x60),
            ("storage buffers", 0x78),
        ] {
            dic.push((
                label.to_string(),
                resdic(b, base, u64(b, o + key)? as usize)?,
            ));
        }
        let progs = u64(b, o + 0x88)? as usize;
        let keys = u64(b, o + 0x90)?;
        let bnsh = u64(b, o + 0xA8)? as usize;
        let nstatic = u16(b, o + 0xE4)?;
        let ndynamic = u16(b, o + 0xE6)?;
        let nprog = u16(b, o + 0xE8)? as usize;
        let key_static = bytes_at(b, o + 0xEA, 1)?[0];
        let key_dynamic = bytes_at(b, o + 0xEB, 1)?[0];
        c.named += nprog;
        c.info.push(format!(
            "model {} '{}': {} programs, {} static + {} dynamic options, key {}+{} words at {:#x}, BNSH at {:#x}",
            m, mname, nprog, nstatic, ndynamic, key_static, key_dynamic, keys, bnsh
        ));
        let dic_text = dic
            .iter()
            .map(|(label, values)| format!("{} {}", values.len(), label))
            .collect::<Vec<_>>()
            .join(", ");
        c.info.push(format!("  {dic_text}"));
        let uniform = {
            let mut value = String::new();
            for (label, values) in &dic {
                if label.as_str() == "uniform blocks" {
                    value = values.join(" ");
                }
            }
            value
        };
        c.info.push(format!("  uniform blocks: {uniform}"));
        let sub = parse_bnsh(d, base + bnsh, &format!("{path}/{mname}"), reflect)?;
        let var_array = u64(b, base + bnsh + u16(b, base + bnsh + 0x16)? as usize + 0x20)? as usize;
        let mut index = Vec::with_capacity(nprog);
        for k in 0..nprog {
            let vptr = u64(b, base + progs + k * 0x40 + 0x20)? as i128;
            let v = vptr - bnsh as i128 - var_array as i128;
            if v % 0x40 != 0 || v / 0x40 < 0 || (v / 0x40) as usize >= sub.programs.len() {
                return Err(Error::Build(format!(
                    "containers: model {mname} program {k} points outside its BNSH"
                )));
            }
            index.push((v / 0x40) as usize);
        }
        let mut sorted = index.clone();
        sorted.sort_unstable();
        let distinct: HashSet<usize> = index.iter().copied().collect();
        c.info.push(format!(
            "  programs -> variations: {} distinct of {}, {}",
            distinct.len(),
            sub.programs.len(),
            if index == sorted {
                "in order"
            } else {
                "not in order"
            }
        ));
        c.children.push(sub);
    }
    Ok(c)
}

/// VFXB: NW Vfx2 effect binary.
fn parse_vfxb(d: &Rc<Vec<u8>>, base: usize, path: &str, reflect: bool) -> Result<Container> {
    let b = d.as_slice();
    if !has_at(b, base, VFXB_MAGIC) {
        return Err(Error::Build(format!("containers: no VFXB at {base:#x}")));
    }
    let size = u32(b, base + 0x1C)? as usize;
    let mut c = Container::new("VFXB", path, base, size);
    let mut names: Vec<String> = Vec::new();
    let mut todo = vec![base + u16(b, base + 0x16)? as usize];
    let mut seen: HashSet<usize> = HashSet::new();
    while let Some(mut s) = todo.pop() {
        while !seen.contains(&s) && s + 0x20 <= base + size && is_alnum4(b, s) {
            seen.insert(s);
            let magic = String::from_utf8_lossy(&b[s..s + 4]).into_owned();
            let child = u32(b, s + 8)?;
            let nxt = u32(b, s + 12)?;
            let data_off = u32(b, s + 20)? as usize;
            names.push(magic.clone());
            if magic == "GRSR" || magic == "GRSN" || magic == "GRSC" {
                let at = s + data_off;
                if has_at(b, at, b"BNSH") {
                    c.children
                        .push(parse_bnsh(d, at, &format!("{path}/{magic}"), reflect)?);
                } else if has_at(b, at, FSHA_MAGIC) {
                    c.children
                        .push(parse_fsha(d, at, &format!("{path}/{magic}"), reflect)?);
                }
            }
            if child != 0xFFFFFFFF {
                todo.push(s + child as usize);
            }
            if nxt == 0xFFFFFFFF {
                break;
            }
            s += nxt as usize;
        }
    }
    let mut counts: Vec<(String, usize)> = Vec::new();
    for name in names {
        let mut found = false;
        for (key, count) in counts.iter_mut() {
            if key.as_str() == name.as_str() {
                *count += 1;
                found = true;
                break;
            }
        }
        if !found {
            counts.push((name, 1));
        }
    }
    counts.sort_by(|a, b| a.0.cmp(&b.0));
    let text = counts
        .iter()
        .map(|(key, n)| format!("{n} {key}"))
        .collect::<Vec<_>>()
        .join(", ");
    c.info.push(format!("sections: {text}"));
    Ok(c)
}

fn is_alnum4(d: &[u8], s: usize) -> bool {
    d.get(s..s + 4)
        .is_some_and(|bytes| bytes.iter().all(|b| b.is_ascii_alphanumeric()))
}

fn bahs_stage(stage: u32) -> String {
    match stage {
        0 => "vertex".to_string(),
        1 => "pixel".to_string(),
        2 => "geometry".to_string(),
        3 => "compute".to_string(),
        other => format!("stage{other}"),
    }
}

/// BAHS: agl ShaderArchive binary (.sharcb), version 9.
fn parse_bahs(d: &Rc<Vec<u8>>, base: usize, path: &str, _reflect: bool) -> Result<Container> {
    let b = d.as_slice();
    if !has_at(b, base, b"BAHS") {
        return Err(Error::Build(format!("containers: no BAHS at {base:#x}")));
    }
    let ver = u32(b, base + 4)?;
    let size = u32(b, base + 8)? as usize;
    let rec_area = u32(b, base + 0x14)? as usize;
    let code_size = u32(b, base + 0x18)? as usize;
    let code_area = u32(b, base + 0x1C)? as usize;
    let mut c = Container::new("BAHS", path, base, size);
    let mut o = base + rec_area;
    while u32(b, o)? == 0 {
        o += 4;
    }
    let area_size = u32(b, o)? as usize;
    let count = u32(b, o + 4)? as usize;
    let end = o + area_size;
    let mut r = o + 8;
    let mut records: Vec<(u32, usize, usize, usize)> = Vec::with_capacity(count);
    for _ in 0..count {
        let rsize = u32(b, r)? as usize;
        let stage = u32(b, r + 4)?;
        let code = u32(b, r + 0x10)? as usize;
        let ctrl_size = u32(b, r + 0x18)? as usize;
        let ctrl_rel = s32(b, r + 0x1C)? as i64;
        let ctrl = r as i64 + 0x10 + ctrl_rel;
        if ctrl < 0 {
            return Err(Error::Build(format!(
                "containers: BAHS control section before the file at {ctrl:#x}"
            )));
        }
        records.push((stage, base + code_area + code, ctrl as usize, ctrl_size));
        r += rsize;
    }
    if r != end {
        return Err(Error::Build(format!(
            "containers: BAHS records end at {r:#x}, expected {end:#x}"
        )));
    }
    let pcount = u32(b, end + 4)? as usize;
    let mut p = end + 8;
    let mut programs: Vec<(String, u32, usize, usize, Vec<String>)> = Vec::with_capacity(pcount);
    for _ in 0..pcount {
        let esize = u32(b, p)? as usize;
        let nlen = u32(b, p + 4)? as usize;
        let mask = u32(b, p + 8)?;
        let first = u32(b, p + 12)? as usize;
        let name = cstr(b, p + 16)?;
        let q = p + 16 + nlen;
        let mut variations = 1usize;
        let mut macros = Vec::new();
        let mut e = q + 8;
        for _ in 0..u32(b, q + 4)? {
            let msize = u32(b, e)? as usize;
            let nvals = u32(b, e + 8)? as usize;
            variations *= nvals;
            macros.push(format!("{}x{}", cstr(b, e + 16)?, nvals));
            e += msize;
        }
        programs.push((name, mask, first, variations, macros));
        p += esize;
    }
    c.named = pcount;
    let distinct_controls: HashSet<usize> = records.iter().map(|record| record.2).collect();
    c.info.push(format!(
        "version {ver}, {count} stage records, {} distinct control sections, code area {code_area:#x} ({code_size:#x} bytes), {pcount} programs",
        distinct_controls.len()
    ));
    for i in 0..programs.len() {
        let (name, mask, first, nvar, macros) = &programs[i];
        let last = if i + 1 < programs.len() {
            programs[i + 1].2
        } else {
            count
        };
        let want: Vec<usize> = (0..8).filter(|b| *mask >> *b & 1 == 1).collect();
        let kinds = want
            .iter()
            .map(|&b| bahs_stage(b as u32))
            .collect::<Vec<_>>()
            .join("+");
        c.info.push(format!(
            "  {name}: {kinds}, records {first}..{}, {nvar} variations ({})",
            last as i64 - 1,
            if macros.is_empty() {
                "no macros".to_string()
            } else {
                macros.join(" ")
            }
        ));
        if last as i64 - *first as i64 != (want.len() * *nvar) as i64 {
            c.info.push(format!(
                "  !! {name}: {} records, expected {}",
                last as i64 - *first as i64,
                want.len() * *nvar
            ));
        }
        for v in 0..*nvar {
            let mut stages = Vec::new();
            for (j, &bit) in want.iter().enumerate() {
                let k = *first + v * want.len() + j;
                if k >= last {
                    break;
                }
                let (stage, code, ctrl, ctrl_size) = records[k];
                let kind = bahs_stage(stage);
                if stage as usize != bit {
                    c.info.push(format!(
                        "  !! record {k}: stage {stage}, program mask says {bit}"
                    ));
                }
                let code_bytes = u32(d.as_slice(), ctrl + 0x704)? as usize;
                stages.push(Stage::new(
                    format!("{path}/{name}/v{v:03}/{kind}"),
                    &kind,
                    code,
                    code_bytes,
                    ctrl,
                    ctrl_size,
                    d,
                )?);
            }
            c.programs.push((format!("{name}/v{v:03}"), stages));
            c.variations += 1;
        }
    }
    let mut blocks: Vec<(usize, usize)> = c
        .programs
        .iter()
        .flat_map(|(_, stages)| stages.iter())
        .map(|s| (s.code_off, s.code_size))
        .collect();
    blocks.sort_unstable();
    blocks.dedup();
    let mut at = base + code_area;
    let mut gaps = 0usize;
    for &(off, n) in &blocks {
        if off != at {
            gaps += 1;
        }
        at = off + n;
    }
    c.info.push(format!(
        "{} distinct code blocks, {}, {} the code area",
        blocks.len(),
        if gaps == 0 {
            "back to back".to_string()
        } else {
            format!("{gaps} gaps")
        },
        if at <= base + code_area + code_size {
            "inside"
        } else {
            "PAST"
        }
    ));
    Ok(c)
}

/// SARC: header 0x14 (u32 data offset at +0xc), SFAT (node count at +0x1a), SFNT names.
fn sarc_files(d: &[u8], base: usize) -> Result<Vec<(String, usize, usize)>> {
    let data = base + u32(d, base + 0xC)? as usize;
    let n = u16(d, base + 0x1A)? as usize;
    let names = base + 0x20 + n * 0x10 + 8;
    let mut out = Vec::with_capacity(n);
    for k in 0..n {
        let node = base + 0x20 + k * 0x10;
        let _hash = u32(d, node)?;
        let attr = u32(d, node + 4)?;
        let start = u32(d, node + 8)? as usize;
        let end = u32(d, node + 12)? as usize;
        let name = if attr >> 24 != 0 {
            cstr(d, names + (attr & 0xFFFF) as usize * 4)?
        } else {
            format!("{k:04}.bin")
        };
        out.push((name, data + start, end.saturating_sub(start)));
    }
    Ok(out)
}

/// The SDK's sample-library shader files: four u32 offsets, then the blocks.
fn parse_sample_pair(d: &Rc<Vec<u8>>, base: usize, size: usize, path: &str) -> Result<Container> {
    let b = d.as_slice();
    let vctrl = u32(b, base)?;
    let fctrl = u32(b, base + 4)?;
    let vcode = u32(b, base + 8)?;
    let fcode = u32(b, base + 12)?;
    let mut c = Container::new("NVNPAIR", path, base, size);
    let mut stages = Vec::new();
    for (kind, ctrl, code, ctrl_end) in [
        ("vertex", vctrl, vcode, fctrl),
        ("pixel", fctrl, fcode, vcode),
    ] {
        let ctrl = ctrl as usize;
        let code_size = u32(b, base + ctrl + 0x704)? as usize;
        stages.push(Stage::new(
            format!("{path}/{kind}"),
            kind,
            base + code as usize,
            code_size,
            base + ctrl,
            (ctrl_end as usize).saturating_sub(ctrl),
            d,
        )?);
    }
    c.programs.push(("program".to_string(), stages));
    c.variations = 1;
    Ok(c)
}

/// Recognise what is at `base` and return a Container (with children), or None.
pub fn open_blob(
    d: &Rc<Vec<u8>>,
    base: usize,
    size: usize,
    path: &str,
    reflect: bool,
) -> Result<Option<Container>> {
    let b = d.as_slice();
    let magic = clamped(b, base, 8);
    if size >= 0x20
        && u32(b, base).ok() == Some(0x10)
        && u32(b, base + 0x10).ok() == Some(CONTROL_MAGIC)
    {
        return Ok(Some(parse_sample_pair(d, base, size, path)?));
    }
    if magic.starts_with(b"Yaz0") {
        // ACNH nests Yaz0 inside SARC (.szs members): decompress into a buffer of its own.
        let end = base.saturating_add(size).min(b.len());
        let start = base.min(b.len());
        let sub = yaz0::decompress(&b[start..end]).map_err(prefix)?;
        let sub = Rc::new(sub);
        return open_blob(&sub, 0, sub.len(), path, reflect);
    }
    if magic.starts_with(b"SARC") {
        let mut c = Container::new("SARC", path, base, size);
        for (name, off, n) in sarc_files(b, base)? {
            if let Some(sub) = open_blob(d, off, n, &format!("{path}/{name}"), reflect)? {
                c.children.push(sub);
            }
        }
        return Ok(if c.children.is_empty() { None } else { Some(c) });
    }
    if magic == FSHA_MAGIC {
        return Ok(Some(parse_fsha(d, base, path, reflect)?));
    }
    if magic == BNSH_MAGIC {
        return Ok(Some(parse_bnsh(d, base, path, reflect)?));
    }
    if magic == VFXB_MAGIC {
        return Ok(Some(parse_vfxb(d, base, path, reflect)?));
    }
    if magic.starts_with(b"BAHS") {
        return Ok(Some(parse_bahs(d, base, path, reflect)?));
    }
    if magic.starts_with(b"YB") || magic.starts_with(b"BY") {
        // BYML: the effect binary is stored as a binary value; find it by magic.
        let mut c = Container::new("BYML", path, base, size);
        let region = clamped(b, base, size);
        let needle = b"VFXB    ";
        let mut i = 0;
        while i + needle.len() <= region.len() {
            if &region[i..i + needle.len()] == needle {
                c.children.push(parse_vfxb(
                    d,
                    base + i,
                    &format!("{path}/VFXB@{i:#x}"),
                    reflect,
                )?);
                i += needle.len();
            } else {
                i += 1;
            }
        }
        return Ok(if c.children.is_empty() { None } else { Some(c) });
    }
    Ok(None)
}

fn prefix(error: Error) -> Error {
    match error {
        Error::Build(message) => Error::Build(format!("containers: {message}")),
        other => other,
    }
}

fn collect_stages<'a>(c: &'a Container, out: &mut Vec<&'a Stage>) {
    for (_, stages) in &c.programs {
        out.extend(stages.iter());
    }
    for sub in &c.children {
        collect_stages(sub, out);
    }
}

/// Every stage of the tree, in `describe` order.
pub fn all_stages(c: &Container) -> Vec<&Stage> {
    let mut out = Vec::new();
    collect_stages(c, &mut out);
    out
}

/// Write the `describe` lines (recursively) to `out`.
pub fn describe(c: &Container, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    out.push_str(&format!(
        "{pad}{} {} @ {:#x} ({:#x} bytes)\n",
        c.kind, c.path, c.off, c.size
    ));
    for line in &c.info {
        out.push_str(&format!("{pad}  {line}\n"));
    }
    if !c.programs.is_empty() {
        let stages: Vec<&Stage> = c
            .programs
            .iter()
            .flat_map(|(_, stages)| stages.iter())
            .collect();
        let mut kinds: Vec<(&str, usize)> = Vec::new();
        for stage in &stages {
            let mut found = false;
            for (kind, count) in kinds.iter_mut() {
                if *kind == stage.kind.as_str() {
                    *count += 1;
                    found = true;
                    break;
                }
            }
            if !found {
                kinds.push((stage.kind.as_str(), 1));
            }
        }
        let kinds_text = kinds
            .iter()
            .map(|(kind, n)| format!("{n} {kind}"))
            .collect::<Vec<_>>()
            .join(", ");
        let code_bytes: usize = stages.iter().map(|stage| stage.code_size).sum();
        let offsets: HashSet<usize> = stages.iter().map(|stage| stage.code_off).collect();
        let hashes: HashSet<&str> = stages.iter().map(|stage| stage.hash.as_str()).collect();
        out.push_str(&format!(
            "{pad}  {} variations, {} with code, stages: {kinds_text}; code {:#x} bytes, {} distinct code blocks, {} distinct by content\n",
            c.programs.len(),
            c.variations,
            code_bytes,
            offsets.len(),
            hashes.len()
        ));
        let bad: Vec<&Stage> = stages
            .iter()
            .copied()
            .filter(|stage| !stage.problems.is_empty())
            .collect();
        if bad.is_empty() {
            out.push_str(&format!("{pad}  layout check: all stages OK\n"));
        } else {
            out.push_str(&format!("{pad}  layout check: {} stages FAIL\n", bad.len()));
            for stage in bad.iter().take(10) {
                out.push_str(&format!(
                    "{pad}    {}: {}\n",
                    stage.id,
                    stage.problems.join(", ")
                ));
            }
        }
    }
    for sub in &c.children {
        describe(sub, depth + 1, out);
    }
}

/// The text `containers.py <file> --list` prints for `data` (named `path`): `describe`, then one
/// line per stage.
pub fn list(data: &[u8], path: &str) -> Result<String> {
    let bytes = if yaz0::is_yaz0(data) {
        yaz0::decompress(data).map_err(prefix)?
    } else {
        data.to_vec()
    };
    let d = Rc::new(bytes);
    let c = open_blob(&d, 0, d.len(), path, false)?.ok_or_else(|| {
        Error::Build(format!(
            "containers: {path}: no shader container recognised"
        ))
    })?;
    let mut out = String::new();
    describe(&c, 0, &mut out);
    for stage in all_stages(&c) {
        out.push_str(&format!(
            "{}\t{}\tcode {:#x}+{:#x}\tctrl {:#x}+{:#x}\t{}\n",
            stage.id,
            stage.kind,
            stage.code_off,
            stage.code_size,
            stage.ctrl_off,
            stage.ctrl_size,
            stage.hash
        ));
    }
    Ok(out)
}

/// `containers.py`'s `safe_name`: runs of characters outside `A-Za-z0-9._-` become one `_`,
/// and leading and trailing `_` are dropped.
fn safe_name(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    let mut underscore = false;
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-' {
            if underscore {
                out.push('_');
                underscore = false;
            }
            out.push(ch);
        } else {
            underscore = true;
        }
    }
    out.trim_matches('_').to_string()
}

/// The first 16 hex digits of the SHA-1 of `bytes`.
fn sha1_16(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    let hex = format!("{:x}", hasher.finalize());
    hex[..16].to_string()
}

/// Strip the `\\?\` verbatim prefix `canonicalize` puts in front of Windows paths, so a path
/// built from an existing ancestor and a literal folder can be compared with one that exists.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest.to_string());
    }
    path
}

/// `os.path.realpath`: resolve symlinks of the part that exists and keep the rest, so a folder
/// that is about to be created compares where it will land.
fn real_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    if let Ok(real) = fs::canonicalize(&absolute) {
        return strip_verbatim(real);
    }
    let mut existing = absolute.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        let Some(parent) = existing.parent() else {
            return absolute;
        };
        if let Some(name) = existing.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(real) = fs::canonicalize(parent) {
            let mut out = strip_verbatim(real);
            for name in tail.iter().rev() {
                if name == "." {
                    continue;
                }
                if name == ".." {
                    out.pop();
                } else {
                    out.push(name);
                }
            }
            return out;
        }
        existing = parent;
    }
}

/// A path as a comparable key: `/` separators, no trailing separator, case-folded on Windows
/// (where the filesystem does not distinguish case).
fn path_key(path: &Path) -> String {
    let mut text = path.to_string_lossy().replace('\\', "/");
    while text.len() > 1 && text.ends_with('/') {
        text.pop();
    }
    if cfg!(windows) {
        text.to_ascii_lowercase()
    } else {
        text
    }
}

/// Game data may go to `private/` or anywhere outside the repository (an install folder), never
/// elsewhere in the repository, where it could end up in a commit.
pub fn output_allowed(repo: &Path, path: &Path) -> bool {
    let real = path_key(&real_path(path));
    let root = path_key(&real_path(repo));
    let private = path_key(&real_path(&repo.join("private")));
    real.starts_with(&format!("{private}/"))
        || !(real == root || real.starts_with(&format!("{root}/")))
}

/// Write every stage's code block and control section, and `manifest.tsv` (one line per stage).
///
/// Default: `<id>.code.bin` / `<id>.ctrl.bin` per stage. With `unique`: `code_<hash>.bin` /
/// `ctrl_<hash>.bin`, each written once (variations share code heavily). The output folder must
/// be under the repository's `private/` or outside the repository. Returns the number of block
/// files written (`manifest.tsv` not counted), as `containers.py`'s `extract` does.
pub fn extract_in(
    repo: &Path,
    data: &[u8],
    path: &str,
    outdir: &Path,
    unique: bool,
) -> Result<usize> {
    if !output_allowed(repo, outdir) {
        return Err(Error::Build(format!(
            "refusing to write game data into the repository outside private/: {}",
            outdir.display()
        )));
    }
    let bytes = if yaz0::is_yaz0(data) {
        yaz0::decompress(data).map_err(prefix)?
    } else {
        data.to_vec()
    };
    let d = Rc::new(bytes);
    let c = open_blob(&d, 0, d.len(), path, false)?.ok_or_else(|| {
        Error::Build(format!(
            "containers: {path}: no shader container recognised"
        ))
    })?;
    write_blocks(&c, outdir, unique)
}

/// [`extract_in`] with the checkout's repository root.
pub fn extract(data: &[u8], path: &str, outdir: &Path, unique: bool) -> Result<usize> {
    extract_in(&crate::prepare::repo_root(), data, path, outdir, unique)
}

fn write_blocks(c: &Container, outdir: &Path, unique: bool) -> Result<usize> {
    let real = real_path(outdir);
    fs::create_dir_all(&real)?;
    let mut manifest = String::from(
        "id\tstage\tcode_off\tcode_size\tctrl_off\tctrl_size\tprogram_start\tprogram_bytes\t\
         const_off\tconst_size\tcode_sha1_16\tcode_file\tctrl_file\n",
    );
    let mut written: HashSet<String> = HashSet::new();
    for stage in all_stages(c) {
        let source = stage.data.as_slice();
        let code = clamped(source, stage.code_off, stage.code_size);
        let ctrl = clamped(source, stage.ctrl_off, stage.ctrl_size);
        let (code_file, ctrl_file) = if unique {
            (
                format!("code_{}.bin", stage.hash),
                format!("ctrl_{}.bin", sha1_16(ctrl)),
            )
        } else {
            let base = safe_name(&stage.id);
            (format!("{base}.code.bin"), format!("{base}.ctrl.bin"))
        };
        for (name, blob) in [(&code_file, code), (&ctrl_file, ctrl)] {
            if written.insert(name.clone()) {
                fs::write(real.join(name), blob)?;
            }
        }
        manifest.push_str(&format!(
            "{}\t{}\t{:#x}\t{:#x}\t{:#x}\t{:#x}\t{:#x}\t{:#x}\t{:#x}\t{:#x}\t{}\t{}\t{}\n",
            stage.id,
            stage.kind,
            stage.code_off,
            stage.code_size,
            stage.ctrl_off,
            stage.ctrl_size,
            stage.start,
            stage.length,
            stage.const_off,
            stage.const_size,
            stage.hash,
            code_file,
            ctrl_file
        ));
    }
    fs::write(real.join("manifest.tsv"), manifest)?;
    Ok(written.len())
}
