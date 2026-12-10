//! Cloud save-sync and prepared-game transfer adapter (`SPEC.md` M6, Cargo feature `relay`).
//!
//! Bridges `save-relay`'s remote storage engine (Nextcloud WebDAV, Google Drive, and Dropbox) to
//! [`crate::launch::Relay`] for *Animal Crossing: New Horizons* using the island manifest from
//! [`crate::saves::relay_manifest`].
//!
//! # Submodules
//!
//! - [`SaveRelay`] (this file): Pull, push, background checkpointing with ETag-guarded
//!   `playing.json` lease renewal ([`Remark`], [`Checkpointed`]), and local `launcher-card.txt`
//!   metadata persistence.
//! - `setup` (re-exported here): Shared credential discovery ([`system_credentials`],
//!   [`system_dirs_and_credentials`]), offline account inspection ([`configured_account`]),
//!   Nextcloud setup, OAuth desktop/code sign-in flows, and [`forget`].
//! - `download` (re-exported here): Ranged HTTP [`RemoteDownloadTransport`] and prepared-game
//!   cloud download helpers ([`download_game_from_relay_watched`]).
//! - [`file_store`]: Crash-safe `0600` JSON credential store shared by macOS desktop (`#431`)
//!   and the Android runtime (`#81`).
//! - [`loopback`]: Non-blocking `127.0.0.1` HTTP OAuth redirect listener (`53710` / `28710`).

use crate::error::{Error, Result};
use crate::launch::{Keep, Relay, RelayStatus, Sync};
use crate::savecard::SaveCard;
use save_relay::api::{Action, SyncReport};
use save_relay::gamefiles::GameSource;
use save_relay::layout::Layout;
use save_relay::local::LocalStore;
use save_relay::manifest::Manifest;
use save_relay::remote::Remote;
use save_relay::service::Service;
use save_relay::sync::{self, Game, Resolve, Session};
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(feature = "cloud-stream")]
mod cloud_stream;
mod download;
pub mod file_store;
pub mod loopback;
mod setup;

#[cfg(feature = "cloud-stream")]
pub use cloud_stream::{collect_linux_cloud_files, upload_game_to_dropbox, DropboxStreamTransport};
pub use download::{
    download_game_from_relay, download_game_from_relay_watched, download_game_from_remote,
    download_game_from_remote_watched, RemoteDownloadTransport,
};
pub use setup::{
    configured_account, core_dirs_from_relay_vars, finish_sign_in, finish_sign_in_cancellable,
    forget, open, open_or_off, plain_setup_error, setup_nextcloud, start_code_sign_in,
    start_sign_in, start_sign_in_with_mode, ConfiguredAccount, CANCELLED, SIGN_IN_MISSING,
};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub use setup::{system_credentials, system_dirs_and_credentials};

/// Active `save-relay` adapter implementing [`crate::launch::Relay`].
pub struct SaveRelay {
    remote: Arc<dyn Remote>,
    store: LocalStore,
    device: String,
    root: String,
    clock: Option<Arc<dyn Fn() -> u64 + Send + core::marker::Sync>>,
    version: Option<crate::version::Version>,
    service: Service,
    tokens: Option<save_relay::oauth::TokenSource>,
    /// Ranged game-file reader opened alongside `remote` so cloud installs stream chunks inside
    /// `save-relay` without buffering multi-GB `.pak` files (`#339`, `#466`).
    game_source: Option<Box<dyn GameSource>>,
}

impl SaveRelay {
    /// Construct a `SaveRelay` adapter with `remote`, local state `store`, and `device` name.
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

    /// Override the remote root directory under which island saves are stored.
    pub fn with_root(mut self, root: impl Into<String>) -> Self {
        self.root = root.into();
        self
    }

    /// Stamp `version` onto local save cards written after pull/push operations.
    pub fn with_version(mut self, version: crate::version::Version) -> Self {
        self.version = Some(version);
        self
    }

    /// Underlying `save-relay` [`Remote`] backend (Dropbox, Google Drive, or Nextcloud).
    pub fn remote(&self) -> &Arc<dyn Remote> {
        &self.remote
    }

    /// Cloud service enum associated with this relay instance.
    pub fn service(&self) -> Service {
        self.service
    }

    /// OAuth token source when connected to [`Service::Dropbox`], used by streaming downloads.
    pub fn dropbox_tokens(&self) -> Option<&save_relay::oauth::TokenSource> {
        if self.service == Service::Dropbox {
            self.tokens.as_ref()
        } else {
            None
        }
    }

    pub(crate) fn with_service_tokens(
        mut self,
        service: Service,
        tokens: Option<save_relay::oauth::TokenSource>,
    ) -> Self {
        self.service = service;
        self.tokens = tokens;
        self
    }

    /// Attach a `save-relay` [`GameSource`] for ranged prepared-game downloads (`#321`, `#339`).
    pub fn with_game_source(mut self, source: Box<dyn GameSource>) -> Self {
        self.game_source = Some(source);
        self
    }

    /// Borrow the attached [`GameSource`], if opened alongside this relay.
    pub fn game_source(&self) -> Option<&dyn GameSource> {
        self.game_source.as_ref().map(|source| source.as_ref())
    }

    /// Inject a deterministic Unix-timestamp clock (in seconds) for tests.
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
    /// Pull with explicit conflict resolution (`resolve`) and lease override (`anyway`).
    ///
    /// When `anyway` is `true` ("Play anyway" on an island marked open by another device),
    /// `save-relay` bypasses the remote `playing.json` lock while still surfacing true data
    /// conflicts if both devices modified save files independently.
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

/// Outcome of renewing this device's `playing.json` active-session lease after a background
/// [`SaveRelay::checkpoint`] or foreground [`SaveRelay::remark`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remark {
    /// `playing.json` now records this device as actively playing.
    Kept,
    /// Another device claimed `playing.json` (e.g. via "Play anyway"); its lease was left intact.
    Elsewhere { device: String, since: String },
    /// Lease write failed transiently (network/token); caller should retry via [`SaveRelay::remark`].
    Failed(String),
    /// Remote `state.json` advanced past our last synced revision while backgrounded; no lease was
    /// written so the next push will cleanly detect any conflict rather than overwriting.
    MovedOn { revision: u64 },
    /// The push itself did not sync (offline or conflict), so `playing.json` was left untouched.
    Untouched,
}

/// Combined result of a mid-session background [`SaveRelay::checkpoint`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpointed {
    pub sync: Sync,
    pub remark: Remark,
    /// `true` when a new revision was uploaded; `false` on no-op or unsynced outcome.
    pub pushed: bool,
}

impl SaveRelay {
    /// Upload current island progress when the app moves to the background while keeping this
    /// device's active-play session alive.
    ///
    /// Because `save-relay`'s `sync::push` models game exit (clearing `playing.json` and closing
    /// the local play-time session), `checkpoint` snapshots the session start timestamp beforehand,
    /// runs `sync::push`, restores the session start + `launcher-card.txt`, and conditionally
    /// re-acquires `playing.json` via ETag preconditions (`write_mark`).
    pub fn checkpoint(&self, save_dir: &Path) -> Result<Checkpointed> {
        let manifest = self.parse_manifest()?;
        let id = manifest.id.clone();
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
                let _ = self.store.save_session(session);
            }
            let since = session.as_ref().map_or(s.now, |session| session.started);
            Some((since, report.sync.revision))
        } else {
            None
        };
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

    /// Retry writing this device's `playing.json` lease after an earlier [`Remark::Failed`] when
    /// returning to the foreground.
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

    /// Conditionally write `playing.json` using `Precondition::Absent` or `Precondition::Match(etag)`
    /// (up to 2 attempts) so another device's active lease or newer `state.json` revision is never
    /// clobbered.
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

pub(crate) fn map_err(err: save_relay::Error) -> Error {
    match err {
        save_relay::Error::Io(msg) => Error::Io(msg),
        save_relay::Error::AuthFailed => Error::RelaySignIn,
        other => Error::Saves(other.to_string()),
    }
}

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

/// Convert `save-relay`'s [`SyncReport`] into [`crate::launch::Sync`], preserving conflict cards,
/// backup paths, and active-device lease holders.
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
