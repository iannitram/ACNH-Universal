//! `cloud-upload` and `manifest`, which index and upload prepared game bundles for cloud-first
//! installation (`FirstRunVm` / Android Dropbox setup).

use acnh_core::{Error, Result};
use std::path::PathBuf;

use crate::options::{scan, Accepts};
use crate::Context;

/// Parsed flags for `cloud-upload --os <os> --install <folder> --prepared <folder> --build-id <id> --abi <abi>`.
#[derive(Default)]
pub(crate) struct CloudUploadOptions {
    /// Target operating system slug (`--os`, currently `linux`).
    pub(crate) os: Option<String>,
    /// Installed player directory holding the compiled executable and runtime assets (`--install`).
    pub(crate) install: Option<PathBuf>,
    /// Prepared game data directory holding `analysis/main.bin`, `romfs.pak`, and shaders (`--prepared`).
    pub(crate) prepared: Option<PathBuf>,
    /// Build identifier recorded in the uploaded `manifest.json` (`--build-id`).
    pub(crate) build_id: Option<String>,
    /// ABI version string recorded in `manifest.json` so downloaders reject incompatible bundles (`--abi`).
    pub(crate) abi: Option<String>,
    /// Emit machine-readable JSON error codes on failure (`--json`).
    pub(crate) json: bool,
    /// Print CLI usage and exit 0 (`--help` / `-h`).
    pub(crate) help: bool,
}

/// Parsed flags for `manifest --out <game folder> --build-id <id> --abi <abi>`.
#[derive(Default)]
pub(crate) struct ManifestOptions {
    /// Staged game directory to scan and write `manifest.json` into (`--out`).
    pub(crate) out: Option<PathBuf>,
    /// Optional build commit/tag identifier stored in `manifest.json` (`--build-id`).
    pub(crate) build_id: Option<String>,
    /// Optional ABI compatibility marker stored in `manifest.json` (`--abi`).
    pub(crate) abi: Option<String>,
    /// Emit machine-readable JSON error codes on failure (`--json`).
    pub(crate) json: bool,
    /// Print CLI usage and exit 0 (`--help` / `-h`).
    pub(crate) help: bool,
}

common!(CloudUploadOptions, ManifestOptions);

/// Parse flags for `cloud-upload` on desktop hosts (mobile targets only consume cloud bundles and
/// never upload them).
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn parse_cloud_upload(
    command: &str,
    args: &[String],
) -> std::result::Result<CloudUploadOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: &["--os", "--install", "--prepared", "--build-id", "--abi"],
            bools: &[],
            action: false,
            extra: 0,
        },
    )?;
    Ok(CloudUploadOptions {
        os: raw.value("--os"),
        install: raw.value("--install").map(PathBuf::from),
        prepared: raw.value("--prepared").map(PathBuf::from),
        build_id: raw.value("--build-id"),
        abi: raw.value("--abi"),
        json: raw.json,
        help: raw.help,
    })
}

/// Parse flags for `manifest`, accepting `--out`, `--build-id`, and `--abi`.
pub(crate) fn parse_manifest(
    command: &str,
    args: &[String],
) -> std::result::Result<ManifestOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: &["--out", "--build-id", "--abi"],
            bools: &[],
            action: false,
            extra: 0,
        },
    )?;
    Ok(ManifestOptions {
        out: raw.value("--out").map(PathBuf::from),
        build_id: raw.value("--build-id"),
        abi: raw.value("--abi"),
        json: raw.json,
        help: raw.help,
    })
}

/// Execute `manifest`: scan every file under `--out` to compute its relative path, byte length,
/// and SHA-256 digest, then write `manifest.json` as the single authoritative writer for cloud
/// and local staging scripts.
pub(crate) fn manifest_command(options: &ManifestOptions, cx: &mut Context<'_>) -> Result<i32> {
    let folder = options
        .out
        .as_deref()
        .ok_or_else(|| Error::Env("--out <game folder> is required".into()))?;
    let manifest = acnh_core::appgame::Manifest::scan(
        folder,
        options.build_id.as_deref().unwrap_or(""),
        options.abi.as_deref().unwrap_or(""),
    )?;
    manifest.write_to(folder)?;
    let total_bytes: u64 = manifest.files.iter().map(|f| f.size).sum();
    let _ = writeln!(
        cx.out,
        "{} files, {total_bytes} bytes",
        manifest.files.len()
    );
    Ok(0)
}

/// Execute `cloud-upload`: collect the compiled Linux player (`--install`) and prepared game
/// assets (`--prepared`), upload changed files and `manifest.json` to Dropbox under
/// `/acnh-universal-game/<os>/` using the configured `save-relay` account, and stream progress to
/// `cx.err` so `cx.out` carries only the final summary line.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn cloud_upload(options: &CloudUploadOptions, cx: &mut Context<'_>) -> Result<i32> {
    let os = options.os.as_deref().unwrap_or("linux");
    if os != "linux" {
        return Err(Error::Unsupported(format!(
            "cloud-upload currently supports --os linux only (got {os})"
        )));
    }
    let install = options
        .install
        .as_deref()
        .ok_or_else(|| Error::Env("--install <folder> is required".into()))?;
    let prepared = options
        .prepared
        .as_deref()
        .ok_or_else(|| Error::Env("--prepared <folder> is required".into()))?;
    let sr_dirs = cx.sync.dirs()?;
    let relay = acnh_core::relay::open(
        &sr_dirs,
        cx.sync.creds,
        std::sync::Arc::clone(&cx.sync.transport),
    )?
    .ok_or_else(|| {
        Error::Saves("save sync is not set up (run sync sign-in dropbox first)".into())
    })?;
    let files = acnh_core::relay::collect_linux_cloud_files(install, prepared)?;
    let err = &mut *cx.err;
    let manifest = acnh_core::relay::upload_game_to_dropbox(
        &relay,
        os,
        &files,
        options.build_id.as_deref().unwrap_or(""),
        options.abi.as_deref().unwrap_or(""),
        &mut |msg| {
            let _ = writeln!(err, "{msg}");
        },
    )?;
    let total_bytes: u64 = manifest.files.iter().map(|f| f.size).sum();
    let _ = writeln!(
        cx.out,
        "Uploaded {} files ({:.2} GB) to /acnh-universal-game/{os}/",
        manifest.files.len(),
        total_bytes as f64 / 1_000_000_000.0
    );
    Ok(0)
}
