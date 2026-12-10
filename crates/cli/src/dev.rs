//! The hidden `dev fetch-zig|shader-tool|rust-licenses` commands the CI and release build
//! scripts call instead of standalone shell helpers.

use acnh_core::{Error, Result};
use std::path::{Path, PathBuf};

use crate::options::{scan, Accepts};

/// Parsed flags and positional arguments for `acnh-universal dev <action> ...`.
#[derive(Default)]
pub(crate) struct DevOptions {
    /// Sub-action (`fetch-zig`, `shader-tool`, or `rust-licenses`).
    pub(crate) action: Option<String>,
    /// Positional arguments required by the chosen `dev` sub-action.
    pub(crate) args: Vec<String>,
    /// Include Android cross-compilation sysroot targets when fetching Zig (`--android`).
    pub(crate) android: bool,
    /// Directory of fetched Zig archives whose byte sizes should be verified/printed (`--sizes`).
    pub(crate) sizes: Option<PathBuf>,
    /// Cargo target triple for `rust-licenses` (`--target`, defaults to `aarch64-linux-android`).
    pub(crate) target: Option<String>,
    /// Repeated `--package <name>` filters collected in command-line order for `rust-licenses`.
    pub(crate) packages: Vec<String>,
    /// Emit machine-readable JSON error codes on failure (`--json`).
    pub(crate) json: bool,
    /// Print CLI usage and exit 0 (`--help` / `-h`).
    pub(crate) help: bool,
}

common!(DevOptions);

/// Parse arguments for the internal `dev` subcommand, preserving all repeated `--package` flags
/// and trailing positional paths.
pub(crate) fn parse_dev(command: &str, args: &[String]) -> std::result::Result<DevOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: &["--sizes", "--target", "--package"],
            bools: &["--android"],
            action: true,
            extra: usize::MAX,
        },
    )?;
    Ok(DevOptions {
        android: raw.has("--android"),
        sizes: raw.value("--sizes").map(PathBuf::from),
        target: raw.value("--target"),
        packages: raw
            .values
            .iter()
            .filter(|(flag, _)| flag == "--package")
            .map(|(_, value)| value.clone())
            .collect(),
        action: raw.action,
        args: raw.positionals,
        json: raw.json,
        help: raw.help,
    })
}

/// Show a dev command's message where its user looks: the library returns them, never prints, and
/// `GITHUB_ACTIONS` receives workflow warning annotations only when running in CI.
fn print_dev_note(note: acnh_core::prepare::DevNote) {
    use acnh_core::prepare::DevNote;
    match note {
        DevNote::Line(text) => println!("{text}"),
        DevNote::Warning(text) => println!("WARNING: {text}"),
        DevNote::Annotation(text) => {
            if std::env::var_os("GITHUB_ACTIONS").is_some_and(|value| !value.is_empty()) {
                println!("::warning::{text}");
            }
        }
    }
}

/// Dispatch the hidden `dev` build-tooling subcommands (`fetch-zig`, `shader-tool`, and
/// `rust-licenses`) into `acnh_core::prepare` so release scripts share pinned checksums and error
/// handling with Rust tests.
pub(crate) fn dev_command(options: &DevOptions) -> Result<i32> {
    let usage = "usage: acnh-universal dev fetch-zig <host> <dest> [--android] | fetch-zig --sizes <zig folder> | shader-tool <rid> <dest> | rust-licenses <out> [--target <t>] [--package <p>]...";
    let argument = |index: usize, label: &str| {
        options
            .args
            .get(index)
            .map(String::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| Error::Env(format!("{label} is required\n{usage}")))
    };
    match options.action.as_deref() {
        Some("fetch-zig") => {
            if let Some(root) = options.sizes.as_deref() {
                acnh_core::prepare::dev_fetch_zig_sizes(root)?;
            } else {
                acnh_core::prepare::dev_fetch_zig(
                    argument(0, "<host>")?,
                    Path::new(argument(1, "<dest>")?),
                    options.android,
                )?;
            }
        }
        Some("shader-tool") => {
            acnh_core::prepare::dev_shader_tool(
                argument(0, "<rid>")?,
                Path::new(argument(1, "<dest>")?),
                &mut print_dev_note,
            )?;
        }
        Some("rust-licenses") => {
            let target = options.target.as_deref().unwrap_or("aarch64-linux-android");
            acnh_core::prepare::dev_rust_licenses(
                Path::new(argument(0, "<out>")?),
                target,
                &options.packages,
            )?;
        }
        _ => return Err(Error::Env(usage.into())),
    }
    Ok(0)
}
