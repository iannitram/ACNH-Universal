//! Switch `NSO0` binary loader, LZ4 segment unpacker, and `MOD0` dynamic-linking parser.
//!
//! # Purpose & Why It Exists
//! Nintendo Switch executables (`exefs/main`, `exefs/sdk`, `exefs/subsdk0`) are packaged in the
//! **`NSO0`** container format rather than raw ELF files. An `NSO0` file packs three memory
//! segments—`.text` (executable AArch64 code), `.rodata` (constants and jump tables), and `.data`
//! (initialized globals)—each optionally compressed with raw LZ4 blocks, and strips the traditional
//! ELF section header table completely.
//!
//! Instead of ELF headers, Switch modules embed a **`MOD0`** structure (typically near the start of
//! `.text`, pointed to by a 32-bit offset at module byte `+0x04`). `MOD0` stores signed 32-bit
//! relative offsets locating:
//! - `.bss` zero-initialized memory bounds,
//! - `.eh_frame_hdr` DWARF unwind index (consumed by [`crate::ehframe`]), and
//! - `.dynamic`, the standard ELF `Elf64_Dyn` tag-value array, which in turn leads to `.dynsym`,
//!   `.dynstr`, `DT_RELA` / `DT_JMPREL` explicit relocations, `DT_RELR` bitmap-compressed relative
//!   relocations (introduced in newer Nintendo SDKs such as SDK 20.5 used by ACNH 3.0.2+), and
//!   `DT_INIT_ARRAY` / `DT_FINI_ARRAY` static constructors/destructors.
//!
//! All addresses produced by this module are **module-relative** (linked at base `0`); at runtime,
//! `acnh_runtime::loader` adds `NX_BASE + module_offset` when mapping the compiled module into the
//! 39-bit guest virtual address space.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::Path;

// ---- Standard ELF64 `.dynamic` tag constants (`d_tag`) ----

/// End-of-array sentinel in `.dynamic`.
pub const DT_NULL: i64 = 0;
/// String-table offset of a needed shared library name.
pub const DT_NEEDED: i64 = 1;
/// Total byte size of the PLT relocation table (`DT_JMPREL`).
pub const DT_PLTRELSZ: i64 = 2;
/// Address of the PLT/GOT table.
pub const DT_PLTGOT: i64 = 3;
/// Address of the SysV symbol hash table.
pub const DT_HASH: i64 = 4;
/// Address of the dynamic string table (`.dynstr`).
pub const DT_STRTAB: i64 = 5;
/// Address of the dynamic symbol table (`.dynsym`).
pub const DT_SYMTAB: i64 = 6;
/// Address of the `Elf64_Rela` relocation table.
pub const DT_RELA: i64 = 7;
/// Total byte size of the `DT_RELA` relocation table.
pub const DT_RELASZ: i64 = 8;
/// Byte size of a single `Elf64_Rela` entry (24 bytes).
pub const DT_RELAENT: i64 = 9;
/// Total byte size of `.dynstr`.
pub const DT_STRSZ: i64 = 10;
/// Byte size of a single `Elf64_Sym` entry (24 bytes).
pub const DT_SYMENT: i64 = 11;
/// Legacy single init function address.
pub const DT_INIT: i64 = 12;
/// Legacy single fini function address.
pub const DT_FINI: i64 = 13;
/// Address of an addend-less `Elf64_Rel` table.
pub const DT_REL: i64 = 17;
/// Address of PLT relocations (`R_AARCH64_JUMP_SLOT`).
pub const DT_JMPREL: i64 = 23;
/// Address of the C++ global constructor pointer array (`.init_array`).
pub const DT_INIT_ARRAY: i64 = 25;
/// Address of the C++ global destructor pointer array (`.fini_array`).
pub const DT_FINI_ARRAY: i64 = 26;
/// Total byte size of `.init_array`.
pub const DT_INIT_ARRAYSZ: i64 = 27;
/// Total byte size of `.fini_array`.
pub const DT_FINI_ARRAYSZ: i64 = 28;
/// Address of the GNU symbol hash table.
pub const DT_GNU_HASH: i64 = 0x6FFFFEF5;
/// Total byte size of the `DT_RELR` compressed relative relocation table.
pub const DT_RELRSZ: i64 = 35;
/// Address of the `DT_RELR` compressed relative relocation table.
pub const DT_RELR: i64 = 36;
/// Byte size of a single `DT_RELR` word (8 bytes).
pub const DT_RELRENT: i64 = 37;

// ---- AArch64 ELF relocation type codes ----

/// Direct 64-bit symbol + addend pointer relocation (`S + A`).
pub const R_AARCH64_ABS64: u32 = 257;
/// Global Offset Table (`GOT`) data slot relocation.
pub const R_AARCH64_GLOB_DAT: u32 = 1025;
/// Procedure Linkage Table (`PLT`) lazy/eager jump-slot relocation.
pub const R_AARCH64_JUMP_SLOT: u32 = 1026;
/// Base-relative pointer fixup (`Base + A`), used heavily for vtables and global pointers.
pub const R_AARCH64_RELATIVE: u32 = 1027;

// ---- ELF symbol constants ----

/// `STT_FUNC`: symbol refers to executable code.
pub const STT_FUNC: u8 = 2;
/// `SHN_UNDEF`: symbol is undefined in this module and must be resolved from another module or HLE.
pub const SHN_UNDEF: u16 = 0;

/// Errors returned while unpacking an `NSO0` container or parsing its `MOD0` / DWARF tables.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Host filesystem read failure.
    Io(String),
    /// Missing `NSO0` magic header.
    NotAnNso(String),
    /// Missing or out-of-bounds `MOD0` dynamic header inside the unpacked image.
    Mod0NotFound,
    /// LZ4 segment decompression failure or suspicious compression ratio.
    Decompress(String),
    /// Truncated header, out-of-bounds segment offset, or malformed unwind table.
    Malformed(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io error: {e}"),
            Error::NotAnNso(msg) => write!(f, "not an NSO: {msg}"),
            Error::Mod0NotFound => write!(f, "MOD0 not found"),
            Error::Decompress(msg) => write!(f, "decompression failed: {msg}"),
            Error::Malformed(msg) => write!(f, "malformed NSO: {msg}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e.to_string())
    }
}

/// One entry from the module's `.dynsym` dynamic symbol table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    /// Mangled C++ or C identifier read from `.dynstr` (e.g. `_ZN2nn2fs8ReadFileE...`).
    pub name: String,
    /// Module-relative virtual address (`0` for imported symbols).
    pub value: u64,
    /// Symbol size in bytes as recorded by the linker (`0` when unknown).
    pub size: u64,
    /// ELF symbol type (`st_info & 0x0F`, e.g. [`STT_FUNC`]).
    pub r#type: u8,
    /// ELF symbol binding (`st_info >> 4`: local, global, or weak).
    pub bind: u8,
    /// Section header index ([`SHN_UNDEF`] when imported from `sdk` or HLE).
    pub shndx: u16,
}

impl Symbol {
    /// Returns `true` if this symbol is an external import (`shndx == SHN_UNDEF`) rather than
    /// defined inside this NSO module.
    pub fn imported(&self) -> bool {
        self.shndx == SHN_UNDEF
    }
}

/// Normalized dynamic relocation entry produced from `DT_RELA`, `DT_JMPREL`, or `DT_RELR`.
///
/// Converting compact `DT_RELR` bitmap entries into explicit [`R_AARCH64_RELATIVE`] records at load
/// time lets downstream analysis (`analyse.rs`) and code generation (`driver.rs` `table.cpp`)
/// treat every relocation uniformly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reloc {
    /// Module-relative offset of the 64-bit word to patch at load time.
    pub offset: u64,
    /// AArch64 relocation kind (`R_AARCH64_*`).
    pub r#type: u32,
    /// Index into [`Module::symbols`] (`0` for symbol-less `R_AARCH64_RELATIVE` fixups).
    pub sym: u32,
    /// Signed constant addend (`A` in `S + A` or `Base + A`).
    pub addend: i64,
}

/// Unpacked in-memory representation of a Switch NSO module ready for static analysis and emission.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Module {
    /// Logical module identifier (`"main"`, `"sdk"`, `"subsdk0"`), used to prefix C++ symbol names.
    pub name: String,
    /// Flat unpacked byte image spanning `[0, data_end)` in module-relative memory order.
    pub image: Vec<u8>,
    /// `(offset, byte_len)` of the executable `.text` segment.
    pub text: (u64, u64),
    /// `(offset, byte_len)` of the read-only `.rodata` segment.
    pub ro: (u64, u64),
    /// `(offset, byte_len)` of the writable initialized `.data` segment.
    pub data: (u64, u64),
    /// `(offset, byte_len)` of the zero-initialized `.bss` region (not stored in `image`).
    pub bss: (u64, u64),
    /// Parsed `.dynsym` entries in symbol-index order.
    pub symbols: Vec<Symbol>,
    /// Unified list of dynamic relocations (`DT_RELA` + `DT_JMPREL` + expanded `DT_RELR`).
    pub relocs: Vec<Reloc>,
    /// First occurrence of each `d_tag -> d_val` pair in `.dynamic`.
    pub dynamic: BTreeMap<i64, u64>,
    /// Module-relative function pointers from `.init_array` (static C++ constructors).
    pub init_array: Vec<u64>,
    /// Module-relative function pointers from `.fini_array` (static C++ destructors).
    pub fini_array: Vec<u64>,
    /// `(offset, byte_len)` of `.eh_frame_hdr` discovered from `MOD0`.
    pub eh_frame_hdr: (u64, u64),
}

impl Module {
    /// Reads a little-endian `u32` at module-relative `addr`, returning `0` if out of bounds.
    pub fn u32(&self, addr: u64) -> u32 {
        read_u32_at(&self.image, addr)
    }

    /// Reads a little-endian `u64` at module-relative `addr`, returning `0` if out of bounds.
    pub fn u64(&self, addr: u64) -> u64 {
        read_u64_at(&self.image, addr)
    }

    /// Returns `true` when `addr` lies within the executable `.text` segment `[text.0, text.0 + text.1)`.
    pub fn in_text(&self, addr: u64) -> bool {
        self.text.0 <= addr && addr < self.text.0.saturating_add(self.text.1)
    }

    /// Returns `true` when `addr` is a valid byte offset inside the unpacked `image` buffer.
    pub fn in_image(&self, addr: u64) -> bool {
        addr < self.image.len() as u64
    }

    /// Reads a NUL-terminated UTF-8 (lossy) C string starting at `addr` inside `image`.
    pub fn cstr(&self, addr: u64) -> String {
        let a = addr as usize;
        if a >= self.image.len() {
            return String::new();
        }
        let end = match self.image[a..].iter().position(|&b| b == 0) {
            Some(pos) => a + pos,
            None => self.image.len(),
        };
        String::from_utf8_lossy(&self.image[a..end]).into_owned()
    }

    /// Maps GOT slot offsets to imported symbol names; convenience wrapper over [`plt_imports`].
    pub fn plt_imports(&self) -> BTreeMap<u64, String> {
        plt_imports(self)
    }
}

/// Decompresses a single raw LZ4 block of known `uncompressed_size` (the format used by NSO0
/// segments when flags bits `0..=2` are set).
///
/// # Security / Allocation Guard
/// Because `lz4_flex::block::decompress` pre-allocates `uncompressed_size` bytes immediately, a
/// corrupted or hostile header claiming gigabytes for a tiny input slice could trigger an OOM crash.
/// Since valid LZ4 blocks cannot expand by more than ~255×, claims exceeding `input.len() * 255`
/// are rejected upfront.
pub fn decompress_lz4_block(input: &[u8], uncompressed_size: usize) -> Result<Vec<u8>, Error> {
    if uncompressed_size > input.len().saturating_mul(255) {
        return Err(Error::Decompress(
            "uncompressed size exceeds what the input can expand to".into(),
        ));
    }
    let output = lz4_flex::block::decompress(input, uncompressed_size)
        .map_err(|e| Error::Decompress(e.to_string()))?;
    if output.len() != uncompressed_size {
        return Err(Error::Decompress(format!(
            "decompressed size mismatch: got {} bytes, expected {uncompressed_size}",
            output.len()
        )));
    }
    Ok(output)
}

/// Reads a little-endian `u32` from `buf` at `offset`, returning `0` if fewer than 4 bytes remain.
fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    if offset.saturating_add(4) <= buf.len() {
        u32::from_le_bytes([
            buf[offset],
            buf[offset + 1],
            buf[offset + 2],
            buf[offset + 3],
        ])
    } else {
        0
    }
}

/// Reads a little-endian `u32` at a `u64` module address inside `image`, returning `0` out of bounds.
fn read_u32_at(image: &[u8], addr: u64) -> u32 {
    usize::try_from(addr)
        .ok()
        .map_or(0, |off| read_u32_le(image, off))
}

/// Reads a little-endian `u64` at a `u64` module address inside `image`, returning `0` out of bounds.
fn read_u64_at(image: &[u8], addr: u64) -> u64 {
    let Ok(a) = usize::try_from(addr) else {
        return 0;
    };
    if a.saturating_add(8) <= image.len() {
        u64::from_le_bytes([
            image[a],
            image[a + 1],
            image[a + 2],
            image[a + 3],
            image[a + 4],
            image[a + 5],
            image[a + 6],
            image[a + 7],
        ])
    } else {
        0
    }
}

/// Hard upper bound (`1 GiB`) on the unpacked flat memory image of a single NSO module.
///
/// Real Switch modules (`main`, `sdk`, `subsdk0`) are tens of megabytes; capping the image prevents
/// crafted segment headers from driving multi-gigabyte allocations.
pub const MAX_IMAGE_SIZE: usize = 1 << 30;

/// Unpacks an in-memory `NSO0` file (`raw`), lays out `.text`, `.rodata`, and `.data` at their
/// target module offsets, and parses its embedded `MOD0` dynamic metadata.
pub fn load_bytes(raw: &[u8], name: Option<&str>) -> Result<Module, Error> {
    if raw.len() < 0x6C {
        return Err(Error::Malformed("NSO file too short for header".into()));
    }
    if &raw[..4] != b"NSO0" {
        return Err(Error::NotAnNso("missing NSO0 magic".into()));
    }

    // NSO0 header layout:
    // - 0x0C: flags bitmask (bits 0, 1, 2 enable LZ4 compression for text, rodata, data)
    // - 0x10, 0x20, 0x30: three 16-byte segment descriptors (file_off, mem_off, decompressed_size)
    // - 0x3C: bss_size (often refined later by MOD0)
    // - 0x60, 0x64, 0x68: compressed file byte lengths for each of the three segments
    let flags = read_u32_le(raw, 0x0C);
    let mut segs = Vec::with_capacity(3);

    for i in 0..3 {
        let seg_hdr = 0x10 + i * 0x10;
        let file_off = read_u32_le(raw, seg_hdr) as usize;
        let mem_off = read_u32_le(raw, seg_hdr + 4) as usize;
        let size = read_u32_le(raw, seg_hdr + 8) as usize;
        let comp = read_u32_le(raw, 0x60 + i * 4) as usize;

        if file_off.checked_add(comp).is_none_or(|end| end > raw.len()) {
            return Err(Error::Malformed(format!(
                "segment {i} extends beyond file bounds (offset {file_off:#x}, comp {comp:#x}, file len {:#x})",
                raw.len()
            )));
        }

        if mem_off > MAX_IMAGE_SIZE || size > MAX_IMAGE_SIZE {
            return Err(Error::Malformed(format!(
                "segment {i} is too large (memory offset {mem_off:#x}, size {size:#x})"
            )));
        }

        let compressed_blob = &raw[file_off..file_off + comp];
        let blob = if flags & (1 << i) != 0 {
            decompress_lz4_block(compressed_blob, size)?
        } else {
            compressed_blob.to_vec()
        };
        if mem_off.saturating_add(blob.len()) > MAX_IMAGE_SIZE {
            return Err(Error::Malformed(format!(
                "segment {i} ends beyond the {MAX_IMAGE_SIZE:#x} byte image limit"
            )));
        }
        segs.push((mem_off, blob));
    }

    let bss_size = read_u32_le(raw, 0x3C) as u64;
    let data_end = segs[2].0.saturating_add(segs[2].1.len());

    let mut total_size = data_end;
    for (off, blob) in &segs {
        total_size = total_size.max(off.saturating_add(blob.len()));
    }

    let mut image = vec![0u8; total_size];
    for (off, blob) in &segs {
        image[*off..*off + blob.len()].copy_from_slice(blob);
    }

    let mut m = Module {
        name: name.unwrap_or("").to_string(),
        image,
        text: (segs[0].0 as u64, segs[0].1.len() as u64),
        ro: (segs[1].0 as u64, segs[1].1.len() as u64),
        data: (segs[2].0 as u64, segs[2].1.len() as u64),
        bss: (data_end as u64, bss_size),
        symbols: Vec::new(),
        relocs: Vec::new(),
        dynamic: BTreeMap::new(),
        init_array: Vec::new(),
        fini_array: Vec::new(),
        eh_frame_hdr: (0, 0),
    };

    parse_mod0(&mut m)?;
    Ok(m)
}

/// Reads an `NSO0` file from `path` and unpacks it with an optional logical module `name`.
pub fn load(path: impl AsRef<Path>, name: Option<&str>) -> Result<Module, Error> {
    let p = path.as_ref();
    let raw = std::fs::read(p)?;
    let default_name = p.to_string_lossy();
    load_bytes(&raw, Some(name.unwrap_or(&default_name)))
}

/// Convenience wrapper around [`load`] using the file path as the module's display name.
pub fn load_file(path: impl AsRef<Path>) -> Result<Module, Error> {
    load(path, None)
}

/// Parses the `.dynamic` (`Elf64_Dyn`) tag-value table starting at `dyn_off` until [`DT_NULL`],
/// keeping the first value seen for each tag.
fn parse_dynamic_table(image: &[u8], dyn_off: u64) -> BTreeMap<i64, u64> {
    let mut dyn_map = BTreeMap::new();
    let Ok(mut addr) = usize::try_from(dyn_off) else {
        return dyn_map;
    };
    while addr.saturating_add(16) <= image.len() {
        let tag = read_u64_at(image, addr as u64) as i64;
        let val = read_u64_at(image, (addr + 8) as u64);
        addr += 16;
        if tag == DT_NULL {
            break;
        }
        dyn_map.entry(tag).or_insert(val);
    }
    dyn_map
}

/// Parses `.dynsym` (`Elf64_Sym` records) between `DT_SYMTAB` and `DT_STRTAB` into `m.symbols`.
///
/// ELF dynamic sections omit an explicit symbol count tag, so Switch linkers place `.dynstr`
/// immediately after `.dynsym` (`count = (strtab - symtab) / syment`). To defend against malformed
/// headers where `DT_STRTAB` points far past the image, iteration stops immediately once `sym_addr`
/// reaches `m.image.len()`.
fn parse_dynsym_table(m: &mut Module) {
    let (Some(&strtab), Some(&symtab)) = (m.dynamic.get(&DT_STRTAB), m.dynamic.get(&DT_SYMTAB))
    else {
        return;
    };
    let syment = m.dynamic.get(&DT_SYMENT).copied().unwrap_or(24);
    if syment == 0 || strtab < symtab {
        return;
    }
    let nsyms = (strtab - symtab) / syment;
    for i in 0..nsyms {
        let Some(sym_addr) = i
            .checked_mul(syment)
            .and_then(|o| o.checked_add(symtab))
            .and_then(|a| usize::try_from(a).ok())
        else {
            break;
        };
        if sym_addr.saturating_add(24) > m.image.len() {
            break;
        }
        let st_name = read_u32_le(&m.image, sym_addr);
        let st_info = m.image[sym_addr + 4];
        let st_shndx = u16::from_le_bytes([m.image[sym_addr + 6], m.image[sym_addr + 7]]);
        let st_value = read_u64_at(&m.image, (sym_addr + 8) as u64);
        let st_size = read_u64_at(&m.image, (sym_addr + 16) as u64);

        let name = m.cstr(strtab.saturating_add(u64::from(st_name)));
        m.symbols.push(Symbol {
            name,
            value: st_value,
            size: st_size,
            r#type: st_info & 0x0F,
            bind: st_info >> 4,
            shndx: st_shndx,
        });
    }
}

/// Appends standard 24-byte `Elf64_Rela` records (`offset`, `r_info`, `r_addend`) from
/// `[start, start + size)` into `relocs`.
fn parse_rela_slice(image: &[u8], start: u64, size: u64, relocs: &mut Vec<Reloc>) {
    let mut a = start as usize;
    let end_a = start.saturating_add(size) as usize;
    while a.saturating_add(24) <= end_a && a.saturating_add(24) <= image.len() {
        let off = read_u64_at(image, a as u64);
        let info = read_u64_at(image, (a + 8) as u64);
        let addend = read_u64_at(image, (a + 16) as u64) as i64;
        relocs.push(Reloc {
            offset: off,
            r#type: (info & 0xFFFF_FFFF) as u32,
            sym: (info >> 32) as u32,
            addend,
        });
        a += 24;
    }
}

/// Expands compact `DT_RELR` relative relocation words from `[start, start + size)` into explicit
/// [`R_AARCH64_RELATIVE`] records.
///
/// # How `DT_RELR` Encoding Works
/// Each 64-bit word `e` in `.relr.dyn` is either:
/// - **Even (`e & 1 == 0`)**: an explicit 8-byte-aligned address to relocate, setting the cursor
///   `where_addr = e + 8`; or
/// - **Odd (`e & 1 == 1`)**: a 63-bit bitmap covering the next 63 consecutive 8-byte words starting
///   at `where_addr` (bit `k` in `1..64` relocates `where_addr + (k - 1) * 8`), advancing
///   `where_addr` by `63 * 8`.
///
/// Unlike `Elf64_Rela`, `DT_RELR` stores implicit addends in the target 64-bit memory slot itself,
/// so `read_u64_at(image, off)` recovers the addend directly from the unpacked segment image.
fn parse_relr_slice(image: &[u8], start: u64, size: u64, relocs: &mut Vec<Reloc>) {
    let mut a = start as usize;
    let end_a = start.saturating_add(size) as usize;
    let mut where_addr: u64 = 0;
    while a.saturating_add(8) <= end_a && a.saturating_add(8) <= image.len() {
        let e = read_u64_at(image, a as u64);
        if e & 1 == 0 {
            relocs.push(Reloc {
                offset: e,
                r#type: R_AARCH64_RELATIVE,
                sym: 0,
                addend: read_u64_at(image, e) as i64,
            });
            where_addr = e.wrapping_add(8);
        } else {
            for k in 1..64 {
                if (e >> k) & 1 == 1 {
                    let off = where_addr.wrapping_add((k - 1) * 8);
                    relocs.push(Reloc {
                        offset: off,
                        r#type: R_AARCH64_RELATIVE,
                        sym: 0,
                        addend: read_u64_at(image, off) as i64,
                    });
                }
            }
            where_addr = where_addr.wrapping_add(63 * 8);
        }
        a += 8;
    }
}

/// Reads an array of 64-bit function pointers (such as `.init_array` or `.fini_array`), preferring
/// the `R_AARCH64_RELATIVE` relocation addend when `DT_RELA` left zeroes in the raw data image.
fn parse_relocated_ptr_array(
    image: &[u8],
    start: u64,
    size: u64,
    rel_at: &HashMap<u64, &Reloc>,
) -> Vec<u64> {
    let mut out = Vec::new();
    let mut a = start as usize;
    let end_a = start.saturating_add(size) as usize;
    while a.saturating_add(8) <= end_a && a.saturating_add(8) <= image.len() {
        let addr_u64 = a as u64;
        let val = match rel_at.get(&addr_u64) {
            Some(r) if r.r#type == R_AARCH64_RELATIVE => r.addend as u64,
            _ => read_u64_at(image, addr_u64),
        };
        out.push(val);
        a += 8;
    }
    out
}

/// Locates and parses the Switch `MOD0` header inside `m.image`, populating `bss`, `eh_frame_hdr`,
/// `dynamic`, `symbols`, `relocs`, `init_array`, and `fini_array`.
pub fn parse_mod0(m: &mut Module) -> Result<(), Error> {
    // Switch crt0 convention: byte +0x04 of `.text` holds the 32-bit module-relative offset of MOD0.
    let mod0 = m.u32(4) as usize;
    if mod0.saturating_add(24) > m.image.len() || &m.image[mod0..mod0 + 4] != b"MOD0" {
        return Err(Error::Mod0NotFound);
    }

    let read_mod0_rel = |offset: usize| -> u64 {
        let delta = i64::from(read_u32_le(&m.image, offset) as i32);
        (mod0 as i64).saturating_add(delta) as u64
    };

    let dyn_off = read_mod0_rel(mod0 + 4);
    let bss_start = read_mod0_rel(mod0 + 8);
    let bss_end = read_mod0_rel(mod0 + 12);
    let eh_start = read_mod0_rel(mod0 + 16);
    let eh_end = read_mod0_rel(mod0 + 20);

    m.bss = (bss_start, bss_end.saturating_sub(bss_start));
    m.eh_frame_hdr = (eh_start, eh_end.saturating_sub(eh_start));
    m.dynamic = parse_dynamic_table(&m.image, dyn_off);

    parse_dynsym_table(m);

    if let (Some(&rela), Some(&relasz)) = (m.dynamic.get(&DT_RELA), m.dynamic.get(&DT_RELASZ)) {
        parse_rela_slice(&m.image, rela, relasz, &mut m.relocs);
    }
    if let (Some(&jmprel), Some(&pltrelsz)) =
        (m.dynamic.get(&DT_JMPREL), m.dynamic.get(&DT_PLTRELSZ))
    {
        parse_rela_slice(&m.image, jmprel, pltrelsz, &mut m.relocs);
    }
    if let (Some(&relr_off), Some(&relrsz)) = (m.dynamic.get(&DT_RELR), m.dynamic.get(&DT_RELRSZ)) {
        parse_relr_slice(&m.image, relr_off, relrsz, &mut m.relocs);
    }

    let rel_at: HashMap<u64, &Reloc> = m.relocs.iter().map(|r| (r.offset, r)).collect();

    if let (Some(&init_arr), Some(&init_arr_sz)) = (
        m.dynamic.get(&DT_INIT_ARRAY),
        m.dynamic.get(&DT_INIT_ARRAYSZ),
    ) {
        m.init_array = parse_relocated_ptr_array(&m.image, init_arr, init_arr_sz, &rel_at);
    }
    if let (Some(&fini_arr), Some(&fini_arr_sz)) = (
        m.dynamic.get(&DT_FINI_ARRAY),
        m.dynamic.get(&DT_FINI_ARRAYSZ),
    ) {
        m.fini_array = parse_relocated_ptr_array(&m.image, fini_arr, fini_arr_sz, &rel_at);
    }

    Ok(())
}

/// Builds a map from GOT/pointer slot offset (`r.offset`) to the external symbol name imported
/// through that slot.
///
/// [`crate::analyse`] uses this map to recognize 4-instruction PLT trampolines (`ADRP x16` +
/// `LDR x17, [x16, #off]` + `ADD` + `BR x17`) so calls to `setjmp` or `nn::*` HLE symbols can be
/// identified by name at compile time.
pub fn plt_imports(m: &Module) -> BTreeMap<u64, String> {
    let mut out = BTreeMap::new();
    for r in &m.relocs {
        if matches!(
            r.r#type,
            R_AARCH64_JUMP_SLOT | R_AARCH64_GLOB_DAT | R_AARCH64_ABS64
        ) && r.sym != 0
        {
            if let Some(s) = m.symbols.get(r.sym as usize) {
                if s.imported() {
                    out.insert(r.offset, s.name.clone());
                }
            }
        }
    }
    out
}
