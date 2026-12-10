//! `acnh-universal build --game <folder> [--target <os>] [--out <folder>]`.
//!
//! Validates a local game dump and runs the full `acnh_core::prepare` recompilation and packaging
//! pipeline from the command line, writing into the launcher's shared prepared folder by default
//! so `play`, the desktop launcher, and `hub serve` immediately discover the output.

use acnh_core::gamefolder;
use acnh_core::platform::{AppDirs, Os, Vars};
use acnh_core::prepare;
use acnh_core::{Error, Result};
use std::path::PathBuf;

use crate::options::{scan, Accepts};

/// Parsed flags for `acnh-universal build --game <folder> [--target <os>] [--out <folder>]`.
#[derive(Default)]
pub(crate) struct BuildOptions {
    /// Path to the user-supplied extracted game folder (`--game`).
    pub(crate) game: Option<PathBuf>,
    /// Optional target OS key (`linux`, `windows`, `mac`, `ios`, or `android`); defaults to host.
    pub(crate) target: Option<String>,
    /// Optional output directory override (`--out`); defaults to [`default_build_out`].
    pub(crate) out: Option<PathBuf>,
    /// Emit machine-readable JSON error codes on failure (`--json`).
    pub(crate) json: bool,
    /// Print CLI usage and exit 0 (`--help` / `-h`).
    pub(crate) help: bool,
}

common!(BuildOptions);

/// Parse arguments for the `build` subcommand, rejecting flags belonging to other subcommands so
/// typos never silently fall back to default paths.
pub(crate) fn parse_build(
    command: &str,
    args: &[String],
) -> std::result::Result<BuildOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: &["--game", "--target", "--out"],
            bools: &[],
            action: false,
            extra: 0,
        },
    )?;
    Ok(BuildOptions {
        game: raw.value("--game").map(PathBuf::from),
        target: raw.value("--target"),
        out: raw.value("--out").map(PathBuf::from),
        json: raw.json,
        help: raw.help,
    })
}

/// Execute `acnh-universal build`: verify `--game`, run every `acnh_core::prepare` stage for the
/// requested target OS, assemble the self-contained local player when targeting the host, and
/// record `game_folder` in `launcher.ini` so subsequent rebuilds know where the dump lives.
pub(crate) fn build(options: &BuildOptions) -> Result<i32> {
    let game = options
        .game
        .as_deref()
        .ok_or_else(|| Error::Env("--game <folder> is not set".into()))?;
    let target = match options.target.as_deref() {
        Some(key) => Os::from_key(key).ok_or_else(|| {
            Error::Unsupported(format!(
                "unknown target {key}: linux, windows, mac, ios or android"
            ))
        })?,
        None => Os::current(),
    };
    let vars = Vars::from_lookup(Os::current(), |name| std::env::var(name).ok())?;
    // Every build holds the recompiled game: by default it is made in the launcher's prepared
    // folder (not at a path baked in at compile time), where Share this build finds it (#834).
    // Prepare's pre-flight refuses any folder inside a git work tree, `--out` or default, for
    // every target (SPEC M14).
    let dirs = AppDirs::new(&vars);
    let out = match options.out.clone() {
        Some(out) => out,
        None => {
            prepare::adopt_old_build_folder(Os::current(), &dirs)?;
            default_build_out(Os::current(), &vars)
        }
    };
    let request = prepare::local_request(
        &dirs,
        &vars.home,
        gamefolder::check(game)?,
        target,
        out,
        true,
    )?;
    let (out, warnings) =
        prepare::prepare_with_warnings(&request, &mut |stage| println!("== {}", stage.key()))?;
    for warning in warnings {
        eprintln!("warning: {warning}");
    }
    println!("built {} for {}", out.display(), target.key());
    if target == Os::Mac {
        println!(
            "The first open of the new app can take a few minutes with no window while macOS checks it; later opens are quick."
        );
    }
    // The bare player becomes a self-contained one in the install folder (on the Mac, the
    // one contained app, already in Dropbox), as the launcher's own build does.
    let launcher = prepare::read_settings(&dirs.config.join("launcher.ini"))?;
    let (player, warnings) =
        prepare::finish_local_build(&dirs, &vars.home, &launcher, target, &out)?;
    for warning in warnings {
        eprintln!("warning: {warning}");
    }
    if let Some(player) = player {
        println!("assembled {}", player.display());
    }
    prepare::save_game_folder(&dirs, &request.game.root)?;
    Ok(0)
}

/// Where `build` makes its output without `--out`: the launcher's prepared folder
/// (`prepare::prepared_folder`), the one the launcher's Prepare, Share this build and
/// `hub serve` use too (#834).
pub(crate) fn default_build_out(os: Os, vars: &Vars) -> PathBuf {
    prepare::prepared_folder(os, &AppDirs::for_os(os, vars))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `build`'s default is the launcher's prepared folder for a contained install on each
    /// OS, so the launcher's hub finds what `build` made (#834).
    #[test]
    fn the_default_build_folder_is_the_launcher_s_prepared_folder_on_each_os() {
        for os in [Os::Linux, Os::Windows, Os::Mac] {
            let vars = Vars::from_lookup(os, |name| match name {
                "HOME" | "USERPROFILE" => Some("/home/player".to_owned()),
                "LOCALAPPDATA" | "APPDATA" => Some("/home/player/AppData".to_owned()),
                _ => None,
            })
            .unwrap();
            let dirs = AppDirs::for_os(os, &vars);
            assert_eq!(
                default_build_out(os, &vars),
                prepare::prepared_folder(os, &dirs),
                "{os:?}"
            );
        }
    }

    #[test]
    fn the_default_build_folder_is_under_the_launcher_s_data() {
        let vars = Vars::from_lookup(Os::current(), |name| match name {
            "HOME" | "USERPROFILE" => Some("/home/player".to_owned()),
            "LOCALAPPDATA" | "APPDATA" => Some("/home/player/AppData".to_owned()),
            _ => None,
        })
        .unwrap();
        let out = default_build_out(Os::current(), &vars);
        assert!(
            out.starts_with(AppDirs::for_os(Os::current(), &vars).data),
            "{out:?}"
        );
        assert!(!out.starts_with(env!("CARGO_MANIFEST_DIR")));
    }
}
