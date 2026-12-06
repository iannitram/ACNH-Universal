//! The save-relay adapter (SPEC.md M6, feature `relay`): connects to save-relay's sync
//! engine, implementing `launch::Relay` for Animal Crossing: New Horizons using the
//! manifest from `saves::relay_manifest`. Outcomes from save-relay are mapped to
//! `launch::Sync`.

use crate::error::{Error, Result};
use crate::launch::{Keep, Relay, RelayOff, RelayStatus, Sync};
use crate::savecard::SaveCard;
use save_relay::api::{Action, SignInPrompt, SyncReport};
use save_relay::clients::{Client, ClientSet};
use save_relay::creds::{self, CredentialStore, Secret};
use save_relay::gamefiles::GameSource;
use save_relay::http::Transport;
use save_relay::layout::Layout;
use save_relay::local::{Config, LocalStore};
use save_relay::manifest::Manifest;
use save_relay::oauth::{self, Pending, PlatformSignIn};
use save_relay::platform::AppDirs;
use save_relay::remote::Remote;
use save_relay::service::{self, Service};
use save_relay::sync::{self, Game, Resolve, Session};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// The save-relay adapter implementing `launch::Relay`.
pub struct SaveRelay {
    remote: Arc<dyn Remote>,
    store: LocalStore,
    device: String,
    root: String,
    clock: Option<Arc<dyn Fn() -> u64 + Send + core::marker::Sync>>,
    version: Option<crate::version::Version>,
    service: Service,
    tokens: Option<save_relay::oauth::TokenSource>,
    /// The game-file source opened beside the save-sync remote, so a prepared-game download
    /// fetches its bytes by bounded ranges inside save-relay (#339, #466).
    game_source: Option<Box<dyn GameSource>>,
}

impl SaveRelay {
    /// Create a new `SaveRelay` adapter with the given remote, local store, and device name.
    pub fn new(remote: Arc<dyn Remote>, store: LocalStore, device: impl Into<String>) -> Self {
        Self {
            remote,
            store,
            device: device.into(),
            root: save_relay::cli::DEFAULT_ROOT.to_string(),
            clock: None,
            version: None,
            service: Service::Nextcloud,
            tokens: None,
            game_source: None,
        }
    }

    /// Override the root folder under which game saves are stored on the server.
    pub fn with_root(mut self, root: impl Into<String>) -> Self {
        self.root = root.into();
        self
    }

    /// Record the selected game version on cards produced by this device.
    pub fn with_version(mut self, version: crate::version::Version) -> Self {
        self.version = Some(version);
        self
    }

    /// The underlying `save-relay` remote (Dropbox, Google Drive, or Nextcloud).
    pub fn remote(&self) -> &Arc<dyn Remote> {
        &self.remote
    }

    /// Which backend service this relay is connected to.
    pub fn service(&self) -> Service {
        self.service
    }

    /// The OAuth token source when connected to Dropbox.
    pub fn dropbox_tokens(&self) -> Option<&save_relay::oauth::TokenSource> {
        if self.service == Service::Dropbox {
            self.tokens.as_ref()
        } else {
            None
        }
    }

    fn with_service_tokens(
        mut self,
        service: Service,
        tokens: Option<save_relay::oauth::TokenSource>,
    ) -> Self {
        self.service = service;
        self.tokens = tokens;
        self
    }

    /// Attach the save-relay game-file source for this relay's service: the ranged reads stay
    /// in save-relay (#321, #339, #466).
    pub fn with_game_source(mut self, source: Box<dyn GameSource>) -> Self {
        self.game_source = Some(source);
        self
    }

    /// The game-file source for this relay's service, when one was opened alongside it.
    pub fn game_source(&self) -> Option<&dyn GameSource> {
        self.game_source.as_ref().map(|source| source.as_ref())
    }

    /// Set a custom clock for testing.
    pub fn with_clock(
        mut self,
        clock: impl Fn() -> u64 + Send + core::marker::Sync + 'static,
    ) -> Self {
        self.clock = Some(Arc::new(clock));
        self
    }

    fn now(&self) -> u64 {
        if let Some(clock) = &self.clock {
            clock()
        } else {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        }
    }

    fn parse_manifest(&self) -> Result<Manifest> {
        Manifest::from_json(&crate::saves::relay_manifest())
            .map_err(|e| Error::Saves(e.to_string()))
    }

    fn session<'a>(&'a self, layout: Layout) -> Session<'a> {
        Session {
            remote: &*self.remote,
            layout,
            device: self.device.clone(),
            now: self.now(),
        }
    }
}

impl SaveRelay {
    /// A pull with both knobs: the player's answer to a conflict (`resolve`) and Play anyway on
    /// an island another device holds (`anyway`). After Play anyway a conflict can still come
    /// back, and this settles it.
    pub fn pull_with(&self, save_dir: &Path, resolve: Option<Keep>, anyway: bool) -> Result<Sync> {
        let manifest = self.parse_manifest()?;
        let layout = Layout::new(&self.root).map_err(|e| Error::Saves(e.to_string()))?;
        let session = self.session(layout);
        let game = Game {
            manifest,
            saves_dir: save_dir.to_path_buf(),
        };
        let resolve_sync = map_resolve(resolve);
        let report =
            sync::pull(&session, &game, &self.store, resolve_sync, anyway).map_err(map_err)?;
        // Best effort: the sync is done; the card is the launcher's picture of it, not the island.
        let _ = persist_card(save_dir, &report, self.version);
        Ok(map_sync_with_local(report, save_dir))
    }
}

/// What a checkpoint did with this device's `playing.json` (the "playing here" mark).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remark {
    /// This device is marked as playing again.
    Kept,
    /// Another device holds the mark (it took the island over, say with Play anyway): it is left
    /// as it is.
    Elsewhere { device: String, since: String },
    /// The mark could not be written back (the network, the token): the caller retries later
    /// (`SaveRelay::remark`). The push itself went.
    Failed(String),
    /// The island moved on on the server (another device pushed this revision since this device
    /// last synced): no mark is written, and this device is behind; its next push meets the
    /// newer island as save-relay's push always does (a conflict when both changed), never
    /// overwriting it.
    MovedOn { revision: u64 },
    /// The push did not sync (offline, a conflict), so save-relay left the mark as it was.
    Untouched,
}

/// A checkpoint's outcome: the push's answer, and what became of the mark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpointed {
    pub sync: Sync,
    pub remark: Remark,
    /// True when this push uploaded a new revision; false when there was nothing new to send
    /// (or it did not sync).
    pub pushed: bool,
}

impl SaveRelay {
    /// A push while the game keeps running (the app went to the background): the island goes up
    /// as a quit's push would, but this device stays the one playing. save-relay's push is the
    /// quit's (`Intent::Exit`; save-relay has no checkpoint push): once synced it removes this
    /// device's `playing.json` (only if it is this device's) and ends the play session. A
    /// checkpoint puts both back right after, best effort and in this order: the session start
    /// (so the quit's card counts the whole session), the launcher card, then the mark
    /// (`remark`), which is written only where no mark is or this device's is, never over another
    /// device's. Once the push went, the answer is the push's, whatever the mark: a mark that could
    /// not be written back is `Remark::Failed`, for the caller to retry. A push that did not sync
    /// touched neither, and neither is touched here.
    pub fn checkpoint(&self, save_dir: &Path) -> Result<Checkpointed> {
        let manifest = self.parse_manifest()?;
        let id = manifest.id.clone();
        // An unreadable session is no session: the push must not wait on it.
        let session = self.store.load_session(&id).ok().flatten();
        let layout = Layout::new(&self.root).map_err(|e| Error::Saves(e.to_string()))?;
        let s = self.session(layout);
        let game = Game {
            manifest,
            saves_dir: save_dir.to_path_buf(),
        };
        let report = sync::push(&s, &game, &self.store, None).map_err(map_err)?;
        let synced = matches!(
            report.sync.action,
            Action::Noop | Action::Adopted | Action::Pulled | Action::Pushed
        );
        let pushed = report.sync.action == Action::Pushed;
        let remark = if synced {
            if let Some(session) = &session {
                // Best effort: a session that cannot be saved costs the card its play time only.
                let _ = self.store.save_session(session);
            }
            let since = session.as_ref().map_or(s.now, |session| session.started);
            Some((since, report.sync.revision))
        } else {
            None
        };
        // Best effort too: the card is the launcher's picture of the island, not the island.
        let _ = persist_card(save_dir, &report, self.version);
        let sync = map_sync_with_local(report, save_dir);
        let remark = match remark {
            Some((since, revision)) => self.write_mark(&id, since, revision),
            None => Remark::Untouched,
        };
        Ok(Checkpointed {
            sync,
            remark,
            pushed,
        })
    }

    /// This device's mark written back, as `checkpoint` does: for a later retry after
    /// `Remark::Failed` (the app came back to the front). The session's start and the last synced
    /// revision are read again here.
    pub fn remark(&self) -> Result<Remark> {
        let manifest = self.parse_manifest()?;
        let session = self.store.load_session(&manifest.id).ok().flatten();
        let revision = self
            .store
            .load_last(&manifest.id)
            .ok()
            .flatten()
            .map(|last| last.revision);
        let since = session.map_or(self.now(), |session| session.started);
        Ok(self.write_mark(&manifest.id, since, revision))
    }

    /// `playing.json` for this device, only where there is none (`Precondition::Absent`) or this
    /// device's (`Precondition::Match` on its etag): another device's mark stays, and is named.
    /// Tried twice, reading the mark again each time (another device may write it meanwhile).
    fn write_mark(&self, id: &str, since: u64, revision_read: Option<u64>) -> Remark {
        use save_relay::presence::Mark;
        use save_relay::remote::Precondition;
        let layout = match Layout::new(&self.root) {
            Ok(layout) => layout,
            Err(error) => return Remark::Failed(error.to_string()),
        };
        let path = layout.playing_path(id);
        let mark = Mark {
            format: save_relay::presence::FORMAT,
            device: self.device.clone(),
            since: save_relay::stamp::rfc3339(since),
            revision_read,
        };
        let mut last = String::from("the mark was not written");
        for _ in 0..2 {
            let pre = match self.remote.get(&path) {
                Ok((bytes, etag)) => match Mark::from_json(&String::from_utf8_lossy(&bytes)) {
                    Ok(other) if other.device != self.device => {
                        return Remark::Elsewhere {
                            device: other.device,
                            since: other.since,
                        };
                    }
                    // This device's own, or a broken mark (no mark): replaced, if still that one.
                    _ => Precondition::Match(etag),
                },
                Err(save_relay::Error::NotFound(_)) => {
                    if let Err(error) =
                        save_relay::remote::ensure_dir(&*self.remote, &layout.game_dir(id))
                    {
                        last = error.to_string();
                        continue;
                    }
                    Precondition::Absent
                }
                Err(error) => {
                    last = error.to_string();
                    continue;
                }
            };
            // The island must still be where this device left it: a revision another device
            // pushed meanwhile (it started, played and quit while this game was in the
            // background) means this device is behind, and a mark would claim otherwise.
            match self.server_revision(&layout, id) {
                Ok(Some(server)) => {
                    let ours = self
                        .store
                        .load_last(id)
                        .ok()
                        .flatten()
                        .map(|last| last.revision);
                    if ours != Some(server) {
                        return Remark::MovedOn { revision: server };
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    last = error.to_string();
                    continue;
                }
            }
            match self.remote.put(&path, mark.to_json().as_bytes(), &pre) {
                Ok(_) => return Remark::Kept,
                Err(error) => last = error.to_string(),
            }
        }
        Remark::Failed(last)
    }

    /// The revision `state.json` names now; `None` when the server has none.
    fn server_revision(&self, layout: &Layout, id: &str) -> save_relay::Result<Option<u64>> {
        match self.remote.get(&layout.state_path(id)) {
            Ok((bytes, _)) => {
                save_relay::state::ServerState::from_json(&String::from_utf8_lossy(&bytes))
                    .map(|state| Some(state.revision))
            }
            Err(save_relay::Error::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

impl Relay for SaveRelay {
    fn pull(&self, save_dir: &Path, resolve: Option<Keep>) -> Result<Sync> {
        self.pull_with(save_dir, resolve, false)
    }

    fn push(&self, save_dir: &Path, resolve: Option<Keep>) -> Result<Sync> {
        let manifest = self.parse_manifest()?;
        let layout = Layout::new(&self.root).map_err(|e| Error::Saves(e.to_string()))?;
        let session = self.session(layout);
        let game = Game {
            manifest,
            saves_dir: save_dir.to_path_buf(),
        };
        let resolve_sync = map_resolve(resolve);
        let report = sync::push(&session, &game, &self.store, resolve_sync).map_err(map_err)?;
        // Best effort: the sync is done; the card is the launcher's picture of it, not the island.
        let _ = persist_card(save_dir, &report, self.version);
        Ok(map_sync_with_local(report, save_dir))
    }
    fn pull_anyway(&self, save_dir: &Path, resolve: Option<Keep>) -> Result<Sync> {
        self.pull_with(save_dir, resolve, true)
    }

    fn status(&self, save_dir: &Path) -> Result<RelayStatus> {
        use save_relay::plan::Decision;
        let game = Game {
            manifest: self.parse_manifest()?,
            saves_dir: save_dir.to_path_buf(),
        };
        let session = self.session(Layout::new(&self.root).map_err(map_err)?);
        let status = sync::status(&session, &game, &self.store).map_err(map_err)?;
        Ok(match status.would {
            Decision::Noop | Decision::Adopt => RelayStatus::Ready,
            Decision::Push => RelayStatus::LocalNewer,
            Decision::Pull => {
                let card = current_card(&session, &game.manifest.id, status.server.as_ref());
                RelayStatus::RelayNewer(make_card(card.as_ref(), status.server.as_ref()))
            }
            Decision::Conflict => {
                let card = current_card(&session, &game.manifest.id, status.server.as_ref());
                let mut local = make_card(None, status.local.as_ref());
                restore_local_card_details(&mut local, status.local.as_ref(), save_dir);
                RelayStatus::Conflict {
                    server: make_card(card.as_ref(), status.server.as_ref()),
                    local,
                }
            }
            Decision::Offline => RelayStatus::Unavailable,
            Decision::Held => {
                let held = status.held.ok_or_else(|| {
                    Error::Saves("the relay did not identify the device holding the island".into())
                })?;
                RelayStatus::Held {
                    device: held.device,
                    since: held.since,
                }
            }
        })
    }
}

fn current_card(
    session: &Session<'_>,
    game: &str,
    side: Option<&save_relay::api::Side>,
) -> Option<save_relay::card::Card> {
    let side = side?;
    let history = sync::history(session, game).ok()?;
    history
        .entries
        .into_iter()
        .find(|entry| entry.current && entry.device == side.device && entry.time == side.time)?
        .card
}

fn map_resolve(keep: Option<Keep>) -> Option<Resolve> {
    keep.map(|k| match k {
        Keep::Server => Resolve::KeepServer,
        Keep::Local => Resolve::KeepLocal,
    })
}

fn map_err(err: save_relay::Error) -> Error {
    match err {
        save_relay::Error::Io(msg) => Error::Io(msg),
        save_relay::Error::AuthFailed => Error::RelaySignIn,
        other => Error::Saves(other.to_string()),
    }
}

/// A browser sign-in waiting for the app's redirect (desktop and Mac; Game Mode's code flow
/// waits in the credential store instead). It is held in the process, so it names the save-relay
/// config folder it was started for: only a finish or a `forget` for that folder touches it (#678).
struct PendingPlatform {
    service: Service,
    config: std::path::PathBuf,
    sign_in: PlatformSignIn,
    device: String,
    root: String,
}

static PLATFORM_SIGN_IN: Mutex<Option<PendingPlatform>> = Mutex::new(None);

fn platform_lock() -> Result<std::sync::MutexGuard<'static, Option<PendingPlatform>>> {
    PLATFORM_SIGN_IN
        .lock()
        .map_err(|_| Error::Saves("the save sync sign-in is unavailable".into()))
}

/// [`crate::appgame::DownloadTransport`] over a save-relay [`GameSource`]: the manifest is read
/// once, and payload bytes come back in bounded ranges from save-relay's own HTTP range
/// handling, so a multi-GB file is never held whole in memory and a resume continues at its
/// offset. ACNH does not write a ranged read of its own (#321, #339, #466).
pub struct RemoteDownloadTransport<'a> {
    source: &'a dyn GameSource,
    base: String,
}

impl<'a> RemoteDownloadTransport<'a> {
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
        // chunk ceiling. The engine's own validator rejects a 200, a bad Content-Range or a
        // different total so this path obeys the same range contract as its own run.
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
/// The bytes come by range from the `save-relay` game-file source (never through a whole-file
/// read). `expected_build_ids` and `expected_abi` are what this app requires; the manifest is
/// fetched once, inside [`crate::appgame::download`], and checked against them (an empty string
/// skips that check).
pub fn download_game_from_remote(
    source: &dyn GameSource,
    private_dir: &Path,
    dest: &Path,
    free_bytes: u64,
    os: &str,
    expected_build_ids: &[&str],
    expected_abi: &str,
) -> Result<std::path::PathBuf> {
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

/// [`download_game_from_remote`] reporting `watch(done, total)` bytes as they arrive; `watch`
/// returning `false` cancels (the partial files stay for a resume).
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
) -> Result<std::path::PathBuf> {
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

/// Download the prepared game for `os` from `acnh-universal-game/<os>` using streaming Dropbox
/// HTTP transfers when connected to Dropbox (so large packs like `romfs.pak` never buffer in RAM),
/// or [`download_game_from_remote`] otherwise. `expected_build_ids` and `expected_abi` come from
/// the caller, never from the manifest being checked.
pub fn download_game_from_relay(
    relay: &SaveRelay,
    private_dir: &Path,
    dest: &Path,
    free_bytes: u64,
    os: &str,
    expected_build_ids: &[&str],
    expected_abi: &str,
) -> Result<std::path::PathBuf> {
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

/// [`download_game_from_relay`] reporting `watch(done, total)` bytes as they arrive; `watch`
/// returning `false` cancels (the partial files stay for a resume).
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
) -> Result<std::path::PathBuf> {
    #[cfg(feature = "cloud-stream")]
    if let Some(tokens) = relay.dropbox_tokens() {
        let mut transport = crate::appgame::Watched::new(
            DropboxStreamTransport::new(tokens, format!("acnh-universal-game/{os}")),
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

#[cfg(feature = "cloud-stream")]
mod cloud_stream;

pub mod file_store;
pub mod loopback;

/// This machine's save-sync credential store, the one the launcher and the CLI share. On macOS
/// the login lives in one `0600` file (`file_store::LOGIN_FILE` under `AppDirs::data`), with a
/// one-time move out of the login keychain (#431); elsewhere the login keychain (Windows
/// Credential Manager, Linux Secret Service) stays.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn system_credentials(
    dirs: &crate::platform::AppDirs,
) -> Box<dyn CredentialStore + Send + core::marker::Sync> {
    #[cfg(target_os = "macos")]
    {
        let file = file_store::FileStore::new(dirs.data.join(file_store::LOGIN_FILE));
        Box::new(file_store::MigratingStore::new(
            file,
            save_relay::creds::KeyringStore::new(),
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = dirs;
        Box::new(save_relay::creds::KeyringStore::new())
    }
}

#[cfg(feature = "cloud-stream")]
pub use cloud_stream::{collect_linux_cloud_files, upload_game_to_dropbox, DropboxStreamTransport};

/// What `open` answers when save sync is set up on this device but its sign-in (the password or
/// token in the credential store) is gone, as after an update of an ad-hoc signed Mac app or a
/// cleared keychain. Play must not fall back to "save sync is off" then: the island would drift
/// from the relay's.
pub const SIGN_IN_MISSING: &str =
    "the save sync sign-in on this device is missing: sign in again in Settings";

/// The relay the launcher plays with, for the app and the command line alike: the adapter
/// `open` finds, or `RelayOff` when save sync was never set up or was turned off. An error
/// opening a set-up relay is returned, never turned into "off": play must not fall back to no
/// sync.
pub fn open_or_off(
    dirs: &AppDirs,
    creds: &dyn CredentialStore,
    transport: Arc<dyn Transport>,
) -> Result<Box<dyn Relay>> {
    Ok(match open(dirs, creds, transport)? {
        Some(relay) => Box::new(relay),
        None => Box::new(RelayOff),
    })
}

/// Open the save-relay machine setup this app shares with the `save-relay` CLI: its config
/// through its `LocalStore`, and its app password or stored tokens through `creds`. No config
/// (save sync never set up, or turned off) is `Ok(None)`. A config whose secret is gone is
/// `Error::Saves(SIGN_IN_MISSING)`. A credential store that cannot be reached is a plain error.
pub fn open(
    dirs: &AppDirs,
    creds: &dyn CredentialStore,
    transport: Arc<dyn Transport>,
) -> Result<Option<SaveRelay>> {
    let store = LocalStore::new(dirs.clone());
    let config = match store.load_config().map_err(map_err)? {
        Some(config) => config,
        None => return Ok(None),
    };
    if config.format != save_relay::local::FORMAT {
        return Err(Error::Saves(format!(
            "save sync config format {} is not {}",
            config.format,
            save_relay::local::FORMAT
        )));
    }
    let service = Service::from_server(&config.server).map_err(map_err)?;

    if !service.uses_oauth() {
        let (config, password) = match save_relay::cli::connection(&store, creds) {
            Ok(connection) => connection,
            Err(save_relay::Error::NotSetUp) => return Err(Error::Saves(SIGN_IN_MISSING.into())),
            Err(error) => return Err(map_err(error)),
        };
        let url = save_relay::webdav::files_url(&config.server, &config.user).map_err(map_err)?;
        let game_source: Box<dyn GameSource> = Box::new(save_relay::webdav::WebDav::new(
            &url,
            &config.user,
            password.clone(),
            transport.clone(),
        ));
        let remote =
            save_relay::cli::connect_with(&config.server, &config.user, password, transport)
                .map_err(map_err)?;
        return Ok(Some(
            SaveRelay::new(Arc::from(remote), store, config.device)
                .with_root(config.root)
                .with_game_source(game_source),
        ));
    }

    let opened = match service::open_with(
        &config,
        creds,
        transport.clone(),
        save_relay::stamp::now,
        &ClientSet::shipped(),
    ) {
        Ok(opened) => opened,
        Err(save_relay::Error::NotSetUp) => return Err(Error::Saves(SIGN_IN_MISSING.into())),
        Err(error) => return Err(map_err(error)),
    };
    let tokens = opened.tokens.clone().ok_or_else(|| {
        Error::Saves("the save sync sign-in on this device has no token to read game files".into())
    })?;
    let game_source: Box<dyn GameSource> = match service {
        Service::Gdrive => Box::new(save_relay::gdrive::Drive::new(
            tokens,
            transport,
            save_relay::stamp::now,
        )),
        Service::Dropbox => Box::new(save_relay::dropbox::Dropbox::new(tokens, transport)),
        Service::Nextcloud => unreachable!("Nextcloud is opened above"),
    };
    Ok(Some(
        SaveRelay::new(Arc::from(opened.remote), store, config.device)
            .with_root(config.root)
            .with_service_tokens(service, opened.tokens)
            .with_game_source(game_source),
    ))
}

/// Set this machine up for a Nextcloud server: check that it answers, then write save-relay's
/// config and file the app password in `creds` only. The password is never written to a file,
/// a log line or an error message.
pub fn setup_nextcloud(
    server: &str,
    user: &str,
    app_password: &str,
    device: &str,
    dirs: &AppDirs,
    creds: &dyn CredentialStore,
    transport: Arc<dyn Transport>,
) -> Result<()> {
    let password = Secret::new(app_password);
    let account = creds::account(server, user).map_err(map_err)?;
    let layout = Layout::new(save_relay::cli::DEFAULT_ROOT).map_err(map_err)?;
    let device = save_relay::layout::device_slug(device);
    let remote = save_relay::cli::connect_with(server, user, password.clone(), transport)
        .map_err(map_err)?;
    remote.list("").map_err(map_err)?;
    save_relay::remote::ensure_dir(&*remote, layout.root()).map_err(map_err)?;

    let store = LocalStore::new(dirs.clone());
    if let Some(old) = store.load_config().map_err(map_err)? {
        if old.server != server || old.user != user {
            for stale in service::credential_accounts(&old).map_err(map_err)? {
                creds.delete(&stale).map_err(map_err)?;
            }
        }
    }
    creds.set(&account, &password).map_err(map_err)?;
    let config = Config {
        format: save_relay::local::FORMAT,
        server: server.to_string(),
        user: user.to_string(),
        root: layout.root().to_string(),
        device,
    };
    store.save_config(&config).map_err(map_err)?;
    Ok(())
}

/// Start a Google Drive or Dropbox sign-in in the shape the launcher's page can draw: the
/// browser flow on a desktop, or save-relay's code flow in Game Mode (`oauth::in_game_mode`,
/// read from this process's environment). Nothing is set up until `finish_sign_in` succeeds.
/// `redirect_uri` is the loopback address the browser comes back to, from the port the caller
/// actually bound (`loopback::Loopback::redirect_uri`: 53710, or 28710 when that is busy); the
/// code flow ignores it.
pub fn start_sign_in(
    service: Service,
    dirs: &AppDirs,
    creds: &dyn CredentialStore,
    transport: Arc<dyn Transport>,
    redirect_uri: &str,
) -> Result<SignInPrompt> {
    let game_mode = oauth::in_game_mode(&|name| std::env::var(name).ok());
    start_sign_in_with_mode(service, dirs, creds, transport, game_mode, redirect_uri)
}

/// `start_sign_in` with Game Mode decided by the caller, so a caller that already looked (the
/// CLI, through its injected environment) starts the flow it then finishes. The waiting
/// sign-in keeps `redirect_uri`, so the code exchange sends the same one (#818).
pub fn start_sign_in_with_mode(
    service: Service,
    dirs: &AppDirs,
    creds: &dyn CredentialStore,
    transport: Arc<dyn Transport>,
    game_mode: bool,
    redirect_uri: &str,
) -> Result<SignInPrompt> {
    if !service.uses_oauth() {
        return Err(Error::Saves(
            "Nextcloud is set up with an app password, not a sign-in".into(),
        ));
    }
    let provider = oauth::provider(service)
        .ok_or_else(|| Error::Saves("this service has no sign-in".into()))?;
    let clients = ClientSet::shipped();
    let store = LocalStore::new(dirs.clone());
    let now = save_relay::stamp::now();

    if game_mode {
        return start_code_sign_in(service, creds, transport);
    }

    let client = platform_client(service, &clients);
    let sign_in =
        oauth::start_platform_sign_in(provider, client, redirect_uri, now).map_err(map_err)?;
    let (device, root) = setup_identity(&store)?;
    let prompt = SignInPrompt {
        service: service.key().to_string(),
        url: sign_in.url.clone(),
        code: None,
        expires_at: save_relay::stamp::rfc3339(sign_in.expires_at),
        message: format!(
            "Open this page in your browser and sign in to {}. When the browser returns to the app, the sign-in finishes.",
            service.label()
        ),
    };
    *platform_lock()? = Some(PendingPlatform {
        service,
        config: dirs.config.clone(),
        sign_in,
        device,
        root,
    });
    Ok(prompt)
}

/// Start save-relay's code flow for Dropbox or Google Drive whatever the environment: the person
/// opens the page in a browser (the iPad: Safari) and types the code Dropbox shows into
/// `finish_sign_in`. The pending sign-in is kept in `creds` until then.
pub fn start_code_sign_in(
    service: Service,
    creds: &dyn CredentialStore,
    transport: Arc<dyn Transport>,
) -> Result<SignInPrompt> {
    if !service.uses_oauth() {
        return Err(Error::Saves(
            "Nextcloud is set up with an app password, not a sign-in".into(),
        ));
    }
    let provider = oauth::provider(service)
        .ok_or_else(|| Error::Saves("this service has no sign-in".into()))?;
    let client = code_client(service, &ClientSet::shipped());
    let pending = oauth::start_code(provider, client, &*transport, save_relay::stamp::now())
        .map_err(map_err)?;
    creds
        .set(&service::pending_account(service), &pending.to_secret())
        .map_err(map_err)?;
    Ok(code_prompt(service, &pending))
}

/// Finish the sign-in `start_sign_in` began. `answer` is the app's redirect URL on a desktop,
/// or the code Dropbox shows in Game Mode (ignored for Google's device flow). The refresh token
/// goes to `creds` only, and the config is written before this returns.
pub fn finish_sign_in(
    service: Service,
    dirs: &AppDirs,
    creds: &dyn CredentialStore,
    transport: Arc<dyn Transport>,
    answer: &str,
) -> Result<()> {
    finish_sign_in_cancellable(service, dirs, creds, transport, answer, &|| false)
}

/// A transport that stops answering once the person backed out, so a device-flow poll that keeps
/// getting `authorization_pending` ends at its next request.
struct Cancelling<'a> {
    inner: &'a dyn Transport,
    cancelled: &'a dyn Fn() -> bool,
}

impl Transport for Cancelling<'_> {
    fn send(
        &self,
        request: &save_relay::http::Request,
    ) -> save_relay::Result<save_relay::http::Response> {
        if (self.cancelled)() {
            return Err(save_relay::Error::SignInFailed(CANCELLED.into()));
        }
        self.inner.send(request)
    }
}

/// What a sign-in that was backed out of says.
pub const CANCELLED: &str = "the sign-in was cancelled";

/// `finish_sign_in`, ending early when `cancelled` turns true: the device-flow poll sleeps in
/// short slices and checks it, every request checks it, and it is checked again before
/// anything is written. A cancelled sign-in writes no config and no token, and deletes only its
/// own pending code secret.
pub fn finish_sign_in_cancellable(
    service: Service,
    dirs: &AppDirs,
    creds: &dyn CredentialStore,
    transport: Arc<dyn Transport>,
    answer: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    if !service.uses_oauth() {
        return Err(Error::Saves(
            "Nextcloud is set up with an app password, not a sign-in".into(),
        ));
    }
    let provider = oauth::provider(service)
        .ok_or_else(|| Error::Saves("this service has no sign-in".into()))?;
    let clients = ClientSet::shipped();
    let store = LocalStore::new(dirs.clone());
    let clock = save_relay::stamp::now;

    if let Some(pending) = take_platform_sign_in(service, dirs)? {
        let client = platform_client(service, &clients);
        if cancelled() {
            return Err(Error::Saves(format!("sign-in failed: {CANCELLED}")));
        }
        let tokens = match oauth::finish_platform_sign_in(
            provider,
            client,
            &pending.sign_in,
            answer,
            &*transport,
            clock,
        ) {
            Ok(tokens) => tokens,
            Err(error) => {
                if matches!(
                    error,
                    save_relay::Error::Unreachable(_) | save_relay::Error::Server(_)
                ) {
                    *platform_lock()? = Some(pending);
                }
                return Err(map_err(error));
            }
        };
        if cancelled() {
            return Err(Error::Saves(format!("sign-in failed: {CANCELLED}")));
        }
        return finish_setup(
            service,
            tokens,
            client,
            "desktop",
            &pending.device,
            &pending.root,
            dirs,
            creds,
            transport,
        );
    }

    let account = service::pending_account(service);
    let secret = creds
        .get(&account)
        .map_err(map_err)?
        .ok_or_else(|| Error::Saves("no save sync sign-in is waiting: start it first".into()))?;
    let pending = Pending::from_secret(&secret).map_err(map_err)?;
    if pending.service != service {
        return Err(Error::Saves(
            "the waiting save sync sign-in is for another service: start it again".into(),
        ));
    }
    let typed = if service == Service::Dropbox {
        Some(answer)
    } else {
        None
    };
    let client = code_client(service, &clients);
    let guarded = Cancelling {
        inner: &*transport,
        cancelled,
    };
    let finished = oauth::finish_code_with_sleep(
        provider,
        client,
        &pending,
        typed,
        &guarded,
        clock,
        &|secs| {
            // Short slices, so backing out is noticed within a moment.
            let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
            while std::time::Instant::now() < until && !cancelled() {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        },
    );
    if matches!(
        finished,
        Ok(_) | Err(save_relay::Error::ReauthNeeded(_) | save_relay::Error::SignInFailed(_))
    ) {
        creds.delete(&account).map_err(map_err)?;
    }
    let tokens = finished.map_err(map_err)?;
    if cancelled() {
        return Err(Error::Saves(format!("sign-in failed: {CANCELLED}")));
    }
    let kind = if service == Service::Gdrive {
        "device"
    } else {
        ""
    };
    let (device, root) = setup_identity(&store)?;
    finish_setup(
        service, tokens, client, kind, &device, &root, dirs, creds, transport,
    )
}

/// Remove save-relay's config and every secret this machine stored for it: Settings' "Turn off
/// save sync". A machine that was never set up is `Ok(())`. Best effort: every secret is tried
/// and the config file is removed even when a secret could not be deleted (an unreadable
/// credential store must not keep save sync on), and the first failure is returned after.
pub fn forget(dirs: &AppDirs, creds: &dyn CredentialStore) -> Result<()> {
    let store = LocalStore::new(dirs.clone());
    let mut first: Option<Error> = None;
    match store.load_config() {
        Ok(Some(config)) => match service::credential_accounts(&config) {
            Ok(accounts) => {
                for account in accounts {
                    if let Err(error) = creds.delete(&account) {
                        first.get_or_insert(map_err(error));
                    }
                }
            }
            Err(error) => {
                first.get_or_insert(map_err(error));
            }
        },
        Ok(None) => {}
        Err(error) => {
            first.get_or_insert(map_err(error));
        }
    }
    if let Ok(mut pending) = platform_lock() {
        if pending
            .as_ref()
            .is_some_and(|waiting| waiting.config == dirs.config)
        {
            *pending = None;
        }
    }
    match std::fs::remove_file(dirs.config.join("config.json")) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            first.get_or_insert(Error::Io(error.to_string()));
        }
    }
    match first {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn take_platform_sign_in(service: Service, dirs: &AppDirs) -> Result<Option<PendingPlatform>> {
    let mut pending = platform_lock()?;
    if pending
        .as_ref()
        .is_some_and(|waiting| waiting.service == service && waiting.config == dirs.config)
    {
        Ok(pending.take())
    } else {
        Ok(None)
    }
}

fn platform_client(service: Service, clients: &ClientSet) -> Client {
    match service {
        Service::Gdrive => clients.google_desktop,
        Service::Dropbox => clients.dropbox,
        Service::Nextcloud => clients.dropbox,
    }
}

fn code_client(service: Service, clients: &ClientSet) -> Client {
    match service {
        Service::Gdrive => clients.google_device,
        Service::Dropbox => clients.dropbox,
        Service::Nextcloud => clients.dropbox,
    }
}

fn code_prompt(service: Service, pending: &Pending) -> SignInPrompt {
    let message = match (service, &pending.user_code) {
        (Service::Gdrive, Some(code)) => format!(
            "On a phone or computer, open {} and enter {code}. Then finish the sign-in here.",
            pending.url
        ),
        _ => format!(
            "On a phone or computer, open {} and sign in to Dropbox. Then type the code Dropbox shows here.",
            pending.url
        ),
    };
    SignInPrompt {
        service: service.key().to_string(),
        url: pending.url.clone(),
        code: pending.user_code.clone(),
        expires_at: save_relay::stamp::rfc3339(pending.expires_at),
        message,
    }
}

fn setup_identity(store: &LocalStore) -> Result<(String, String)> {
    if let Some(config) = store.load_config().map_err(map_err)? {
        return Ok((config.device, config.root));
    }
    Ok((
        save_relay::layout::device_slug(&crate::machine::machine_name()),
        save_relay::cli::DEFAULT_ROOT.to_string(),
    ))
}

#[allow(clippy::too_many_arguments)]
fn finish_setup(
    service: Service,
    tokens: oauth::Tokens,
    client: Client,
    kind: &str,
    device: &str,
    root: &str,
    dirs: &AppDirs,
    creds: &dyn CredentialStore,
    transport: Arc<dyn Transport>,
) -> Result<()> {
    let store = LocalStore::new(dirs.clone());
    save_relay::cli::finish_platform_setup(
        service,
        tokens,
        client,
        kind,
        Some(device),
        root,
        creds,
        &store,
        transport,
        save_relay::stamp::now,
    )
    .map_err(map_err)?;
    Ok(())
}

/// Map save-relay's `SyncReport` outcome to `launch::Sync`.
fn make_card(
    card: Option<&save_relay::card::Card>,
    side: Option<&save_relay::api::Side>,
) -> SaveCard {
    let device = card
        .map(|c| c.device.clone())
        .or_else(|| side.map(|s| s.device.clone()))
        .unwrap_or_default();
    let time = card
        .map(|c| c.time.as_str())
        .or_else(|| side.map(|s| s.time.as_str()))
        .unwrap_or("");
    SaveCard {
        saved_unix: save_relay::stamp::parse_rfc3339(time).unwrap_or(0),
        device,
        play_seconds: card.and_then(|c| c.playtime_secs).unwrap_or(0),
        version: String::new(),
        picture: Default::default(),
    }
}

fn persist_card(
    save_dir: &Path,
    report: &SyncReport,
    version: Option<crate::version::Version>,
) -> Result<()> {
    if matches!(
        report.sync.action,
        Action::Pulled | Action::Pushed | Action::Adopted
    ) {
        if let Some(card) = &report.server_card {
            let old = crate::savecard::read_card(save_dir, Path::new("")).ok();
            let version = version
                .map(|v| v.name().to_string())
                .or_else(|| old.map(|c| c.version))
                .unwrap_or_default();
            let modified_ns = std::fs::metadata(save_dir.join("main.dat"))?
                .modified()?
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let content = format!(
                "device {}\nplay {}\nversion {}\nsaved {}\nfile_modified_ns {}\n",
                card.device.replace(['\r', '\n'], " "),
                card.playtime_secs.unwrap_or(0),
                version,
                save_relay::stamp::parse_rfc3339(&card.time).unwrap_or(0),
                modified_ns
            );
            let parent = save_dir.parent().unwrap_or_else(|| Path::new("."));
            crate::platform::atomic_write(&parent.join("launcher-card.txt"), content.as_bytes())?;
        }
    }
    Ok(())
}

fn restore_local_card_details(
    local: &mut SaveCard,
    side: Option<&save_relay::api::Side>,
    save_dir: &Path,
) {
    let side_time = side.and_then(|s| save_relay::stamp::parse_rfc3339(&s.time));
    let file_time = std::fs::metadata(save_dir.join("main.dat"))
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    if file_time.is_some() && file_time == side_time && local.play_seconds == 0 {
        if let Ok(saved) = crate::savecard::read_card(save_dir, Path::new("")) {
            if saved.device == local.device {
                local.play_seconds = saved.play_seconds;
                local.version = saved.version;
            }
        }
    }
}

fn map_sync_with_local(report: SyncReport, save_dir: &Path) -> Sync {
    let side = report.sync.local.clone();
    let mut result = map_sync(report);
    if let Sync::Conflict { local, .. } = &mut result {
        restore_local_card_details(local, side.as_ref(), save_dir);
    }
    result
}

/// Map save-relay's report without losing either side or its backup.
pub fn map_sync(report: SyncReport) -> Sync {
    match report.sync.action {
        Action::Noop | Action::Adopted | Action::Pulled | Action::Pushed => {
            match report.sync.backup {
                Some(backup) => Sync::Resolved {
                    message: report.sync.message,
                    backup,
                },
                None => Sync::Done(report.sync.message),
            }
        }
        Action::Offline | Action::Deferred => Sync::Offline,
        Action::Conflict => Sync::Conflict {
            server: make_card(report.server_card.as_ref(), report.sync.server.as_ref()),
            local: make_card(report.local_card.as_ref(), report.sync.local.as_ref()),
            backup: report.sync.backup,
        },
        Action::Held => {
            let held = report.held.unwrap_or(HeldFallback::held());
            Sync::Held {
                device: held.device,
                since: held.since,
            }
        }
    }
}
struct HeldFallback;
impl HeldFallback {
    fn held() -> save_relay::api::Held {
        save_relay::api::Held {
            device: String::new(),
            since: String::new(),
        }
    }
}
