//! Prepared-game cloud download over `save-relay` ranged [`GameSource`] reads and streaming
//! Dropbox HTTP transfers (`#321`, `#339`, `#466`).
//!
//! Desktop cloud installs (`app/src/first_run/cloud_install.rs`) and mobile downloaders fetch
//! `acnh-universal-game/<os>/manifest.json` once, verify expected build IDs and `NX_GAME_ABI`
//! before committing payload files, and stream payload chunks by HTTP `Range` so multi-gigabyte
//! packs (`romfs.pak`, `spirv.pak`) never buffer whole in memory and resume from partial byte
//! offsets on interruption.

use super::{map_err, SaveRelay};
use crate::error::{Error, Result};
use save_relay::gamefiles::GameSource;
use std::path::{Path, PathBuf};

/// [`crate::appgame::DownloadTransport`] adapter backed by a `save-relay` [`GameSource`].
///
/// Fetches `manifest.json` with `MANIFEST_MAX_BYTES` bounds checking and streams file ranges in
/// `save_relay::gamefiles::DEFAULT_CHUNK` slices validated by `save_relay::gamefiles::engine::validate`
/// (rejecting unexpected HTTP `200` full-body responses or mismatched `Content-Range` totals).
pub struct RemoteDownloadTransport<'a> {
    source: &'a dyn GameSource,
    base: String,
}

impl<'a> RemoteDownloadTransport<'a> {
    /// Wrap `source` rooted at remote directory `base` (leading/trailing `/` normalized).
    pub fn new(source: &'a dyn GameSource, base: impl Into<String>) -> Self {
        Self {
            source,
            base: base.into().trim_matches('/').to_owned(),
        }
    }

    fn remote_path(&self, rel: &str) -> String {
        let rel = rel.trim_start_matches('/');
        if self.base.is_empty() {
            rel.to_owned()
        } else {
            format!("{}/{rel}", self.base)
        }
    }
}

impl crate::appgame::DownloadTransport for RemoteDownloadTransport<'_> {
    fn fetch_manifest(&mut self) -> Result<Vec<u8>> {
        let path = self.remote_path("manifest.json");
        self.source
            .read_bounded(&path, save_relay::gamefiles::MANIFEST_MAX_BYTES)
            .map_err(|err| match err {
                save_relay::Error::NotFound(_) => Error::Io(
                    "No prepared game for this platform was found in your cloud folder yet. You can choose a local game folder instead."
                        .into(),
                ),
                other => map_err(other),
            })
    }

    fn fetch_range(
        &mut self,
        path: &str,
        offset: u64,
        total: u64,
        out: &mut dyn std::io::Write,
    ) -> Result<u64> {
        let full = self.remote_path(path);
        // One bounded request per call, never a whole file: save-relay's engine sets the same
        // chunk ceiling and validates HTTP 206 Content-Range integrity.
        let len = save_relay::gamefiles::DEFAULT_CHUNK
            .min(total.saturating_sub(offset))
            .max(1);
        let answer = self.source.fetch(&full, offset, len).map_err(map_err)?;
        let answer =
            save_relay::gamefiles::engine::validate(answer, offset, len, total).map_err(map_err)?;
        out.write_all(&answer.body)?;
        Ok(answer.body.len() as u64)
    }
}

/// Download the prepared game for `os` from `acnh-universal-game/<os>` on `source` into `dest`
/// under `private_dir`.
///
/// Payload bytes arrive in bounded ranges from `source`. `expected_build_ids` and `expected_abi`
/// are supplied by the running binary (never trusted from the remote manifest itself).
pub fn download_game_from_remote(
    source: &dyn GameSource,
    private_dir: &Path,
    dest: &Path,
    free_bytes: u64,
    os: &str,
    expected_build_ids: &[&str],
    expected_abi: &str,
) -> Result<PathBuf> {
    download_game_from_remote_watched(
        source,
        private_dir,
        dest,
        free_bytes,
        os,
        expected_build_ids,
        expected_abi,
        &mut |_, _| true,
    )
}

/// Like [`download_game_from_remote`], reporting `watch(done, total)` bytes as chunks land.
///
/// Returning `false` from `watch` cancels early while preserving staged partial files for resume.
#[allow(clippy::too_many_arguments)]
pub fn download_game_from_remote_watched(
    source: &dyn GameSource,
    private_dir: &Path,
    dest: &Path,
    free_bytes: u64,
    os: &str,
    expected_build_ids: &[&str],
    expected_abi: &str,
    watch: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<PathBuf> {
    let mut transport = crate::appgame::Watched::new(
        RemoteDownloadTransport::new(source, format!("acnh-universal-game/{os}")),
        watch,
    );
    crate::appgame::download(
        private_dir,
        dest,
        free_bytes,
        expected_build_ids,
        expected_abi,
        &mut transport,
    )
}

/// Download the prepared game for `os` from `acnh-universal-game/<os>` using `relay`.
///
/// When compiled with `cloud-stream` and connected to Dropbox, uses [`super::DropboxStreamTransport`]
/// for direct streaming HTTP transfers; otherwise falls back to [`download_game_from_remote`].
pub fn download_game_from_relay(
    relay: &SaveRelay,
    private_dir: &Path,
    dest: &Path,
    free_bytes: u64,
    os: &str,
    expected_build_ids: &[&str],
    expected_abi: &str,
) -> Result<PathBuf> {
    download_game_from_relay_watched(
        relay,
        private_dir,
        dest,
        free_bytes,
        os,
        expected_build_ids,
        expected_abi,
        &mut |_, _| true,
    )
}

/// Like [`download_game_from_relay`], reporting `watch(done, total)` progress and supporting
/// resumable cancellation when `watch` returns `false`.
#[allow(clippy::too_many_arguments)]
pub fn download_game_from_relay_watched(
    relay: &SaveRelay,
    private_dir: &Path,
    dest: &Path,
    free_bytes: u64,
    os: &str,
    expected_build_ids: &[&str],
    expected_abi: &str,
    watch: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<PathBuf> {
    #[cfg(feature = "cloud-stream")]
    if let Some(tokens) = relay.dropbox_tokens() {
        let mut transport = crate::appgame::Watched::new(
            super::DropboxStreamTransport::new(tokens, format!("acnh-universal-game/{os}")),
            watch,
        );
        return crate::appgame::download(
            private_dir,
            dest,
            free_bytes,
            expected_build_ids,
            expected_abi,
            &mut transport,
        );
    }
    let source = relay.game_source().ok_or_else(|| {
        Error::Saves(
            "the save relay was opened without its game-file source; reopen save sync and try again"
                .into(),
        )
    })?;
    download_game_from_remote_watched(
        source,
        private_dir,
        dest,
        free_bytes,
        os,
        expected_build_ids,
        expected_abi,
        watch,
    )
}
