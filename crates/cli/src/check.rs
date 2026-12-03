//! `acnh-universal check --game <folder>`.

use acnh_core::gamefolder;
use acnh_core::{Error, Result};
use std::path::PathBuf;

use crate::options::{scan, Accepts};
use crate::NAME;

/// `check --game <folder>`.
#[derive(Default)]
pub(crate) struct CheckOptions {
    pub(crate) game: Option<PathBuf>,
    pub(crate) json: bool,
    pub(crate) help: bool,
}

common!(CheckOptions);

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
