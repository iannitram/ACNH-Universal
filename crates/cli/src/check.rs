//! `acnh-universal check --game <folder>`.
//!
//! Inspects an extracted game folder without writing any files so users and scripts can confirm
//! whether the dump structure and title version are supported before running `build`.

use acnh_core::gamefolder;
use acnh_core::{Error, Result};
use std::path::PathBuf;

use crate::options::{scan, Accepts};
use crate::NAME;

/// Parsed flags for `acnh-universal check --game <folder>`.
#[derive(Default)]
pub(crate) struct CheckOptions {
    /// Path to the candidate extracted game folder (`--game`).
    pub(crate) game: Option<PathBuf>,
    /// Emit machine-readable JSON error codes on failure (`--json`).
    pub(crate) json: bool,
    /// Print CLI usage and exit 0 (`--help` / `-h`).
    pub(crate) help: bool,
}

common!(CheckOptions);

/// Parse arguments for `check`, accepting only `--game`, `--json`, and `--help` so unrelated
/// build or launch flags fail fast with exit code 2.
pub(crate) fn parse_check(
    command: &str,
    args: &[String],
) -> std::result::Result<CheckOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: &["--game"],
            bools: &[],
            action: false,
            extra: 0,
        },
    )?;
    Ok(CheckOptions {
        game: raw.value("--game").map(PathBuf::from),
        json: raw.json,
        help: raw.help,
    })
}

/// Validate that `--game` points to a complete, supported game dump via [`gamefolder::check`] and
/// print its canonical root path and detected version.
pub(crate) fn check(options: &CheckOptions) -> Result<i32> {
    let game = options
        .game
        .as_deref()
        .ok_or_else(|| Error::Env("--game <folder> is not set".into()))?;
    let folder = gamefolder::check(game)?;
    println!(
        "{} holds {} version {}",
        folder.root.display(),
        NAME,
        folder.version.name()
    );
    Ok(0)
}
