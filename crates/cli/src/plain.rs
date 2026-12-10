//! `steam-add` and `fleet`, the commands with no options but `--json` and `--help`, and the
//! parser for `help` and unknown commands.

use acnh_core::fleet;
use acnh_core::hub;
use acnh_core::platform::{AppDirs, Os, Vars};
use acnh_core::steam;
use acnh_core::Result;
use std::path::PathBuf;

use crate::hub::app_dirs;
use crate::options::{scan, Accepts, BOOL_FLAGS, VALUE_FLAGS};
use crate::NAME;

/// Commands that take no options but `--json` and `--help` (`steam-add`, `fleet`, `help`).
#[derive(Default)]
pub(crate) struct PlainOptions {
    /// Emit machine-readable JSON error codes on failure (`--json`).
    pub(crate) json: bool,
    /// Print CLI usage and exit 0 (`--help` / `-h`).
    pub(crate) help: bool,
}

common!(PlainOptions);

/// Parse arguments for parameterless subcommands (`steam-add`, `fleet`), rejecting any non-global
/// flags or positional tokens.
pub(crate) fn parse_plain(
    command: &str,
    args: &[String],
) -> std::result::Result<PlainOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: &[],
            bools: &[],
            action: false,
            extra: 0,
        },
    )?;
    Ok(PlainOptions {
        json: raw.json,
        help: raw.help,
    })
}

/// `help` and unknown commands keep the old open parser: `--keep` values and missing flag values
/// are still checked first, while the unknown command name is reported with exit code 2 afterward.
pub(crate) fn parse_other(
    command: &str,
    args: &[String],
) -> std::result::Result<PlainOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: VALUE_FLAGS,
            bools: BOOL_FLAGS,
            action: false,
            extra: 0,
        },
    )?;
    Ok(PlainOptions {
        json: raw.json,
        help: raw.help,
    })
}

/// Execute `acnh-universal steam-add`: register the sibling `acnh-app` launcher executable (or
/// enclosing `APPIMAGE`) as a non-Steam shortcut named `"Animal Crossing: New Horizons"` with
/// grid artwork, refusing to overwrite `shortcuts.vdf` while Steam is running.
pub(crate) fn steam_add(_options: &PlainOptions) -> Result<i32> {
    let os = Os::current();
    let vars = Vars::from_lookup(os, |name| std::env::var(name).ok())?;
    let exe = std::env::current_exe()?.with_file_name(if cfg!(windows) {
        "acnh-app.exe"
    } else {
        "acnh-app"
    });
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    // The same artwork the app writes: the game folder's icon when it has one (the folder the
    // launcher was set up with), else the project's own.
    let dirs = AppDirs::new(&vars);
    let game_folder = std::fs::read_to_string(dirs.config.join("launcher.ini"))
        .ok()
        .and_then(|text| acnh_core::config::Config::parse(&text).ok())
        .and_then(|config| config.get("game_folder").map(PathBuf::from));
    let written = steam::add_launcher(
        &vars,
        &dirs,
        &exe,
        appimage.as_deref(),
        NAME,
        game_folder.as_deref(),
        &steam::steam_running,
    )?;
    let paths = written
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    println!("added {NAME} to Steam ({paths})");
    Ok(0)
}

/// Execute `acnh-universal fleet`: print one human-readable status line per paired device recorded
/// in this hub's fleet registry, or `"Only this device so far"` when no peers have reported yet.
pub(crate) fn fleet_command(_options: &PlainOptions) -> Result<i32> {
    let records = hub::read_fleet(&app_dirs()?)?;
    if records.is_empty() {
        println!("Only this device so far");
    }
    for record in records {
        println!("{}", fleet::to_line(&record)?);
    }
    Ok(0)
}
