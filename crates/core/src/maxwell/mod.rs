//! Nintendo Switch Maxwell GPU & ExeFS binary container parsers (`SPEC.md` M13).
//!
//! Pure-Rust readers replacing the legacy Python `tools/maxwell/` asset inspection scripts during
//! `Prepare`:
//!
//! - [`containers`]: Recursive shader-container parser supporting `BNSH`, `FSHA`, `VFXB`, `BAHS`,
//!   nested `SARC` archives, and `Yaz0`-compressed members, extracting compiled Maxwell shader
//!   stages (`0x12345678` graphics / `0x12345679` compute code headers + `0x98761234` NVN control
//!   sections) and SHA-1 shader identifiers.
//! - [`exefs`]: ExeFS partition directory table parser (`main`, `rtld`, `sdk`, `subsdk*`).
//! - [`model`]: `BFRES` 3D model and submesh metadata reader.
//! - [`yaz0`]: Big-endian `Yaz0` sliding-window LZ77 decompression codec.

pub mod containers;
pub mod exefs;
pub mod model;
pub mod yaz0;
