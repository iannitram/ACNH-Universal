//! Shared `save-relay` setup, credential discovery, account inspection, and OAuth sign-in flows.
//!
//! Consolidates the host-environment and account-setup glue previously duplicated across the GUI
//! (`app/src/relay.rs`, `app/src/relay_setup.rs`, `app/src/first_run/cloud_install.rs`) and CLI
//! (`crates/cli/src/sync.rs`) faces:
//!
//! - **Directory & Credential Resolution**: [`core_dirs_from_relay_vars`], [`system_credentials`],
//!   and [`system_dirs_and_credentials`] ensure the launcher and CLI resolve the exact same
//!   `save-relay` config folder and platform credential backend (macOS private login file vs.
//!   Windows Credential Manager / Linux Secret Service).
//! - **Offline Account Summary**: [`configured_account`] inspects `save-relay`'s local
//!   `config.json` without touching the network or unlocking the credential store.
//! - **Connection & Sign-In Lifecycle**: [`open`], [`open_or_off`], [`setup_nextcloud`],
//!   [`start_sign_in_with_mode`], [`finish_sign_in_cancellable`], [`forget`], and
//!   [`plain_setup_error`].

use super::{map_err, SaveRelay};
use crate::error::{Error, Result};
use crate::launch::{Relay, RelayOff};
use save_relay::api::SignInPrompt;
use save_relay::clients::{Client, ClientSet};
use save_relay::creds::{self, CredentialStore, Secret};
use save_relay::gamefiles::GameSource;
use save_relay::http::Transport;
use save_relay::layout::Layout;
use save_relay::local::{Config, LocalStore};
use save_relay::oauth::{self, Pending, PlatformSignIn};
use save_relay::platform::{AppDirs, PathVars};
use save_relay::service::{self, Service};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Error message returned by [`open`] when `config.json` exists (save sync is enabled) but the
/// password or refresh token is missing from the credential store.
///
/// Faces treat this as a blocking error rather than silently falling back to `RelayOff`, preventing
/// local island progress from diverging unannounced.
pub const SIGN_IN_MISSING: &str =
    "the save sync sign-in on this device is missing: sign in again in Settings";

/// Canonical cancellation reason emitted when a user backs out of an interactive sign-in.
pub const CANCELLED: &str = "the sign-in was cancelled";

/// Desktop browser OAuth state held in memory while waiting for the loopback redirect (`#678`).
struct PendingPlatform {
    service: Service,
    config: PathBuf,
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

/// Convert `save-relay`'s [`PathVars`] into the matching [`crate::platform::AppDirs`] for the
/// running OS so both crates agree on user data and configuration roots.
pub fn core_dirs_from_relay_vars(vars: &PathVars) -> crate::platform::AppDirs {
    let core_vars = crate::platform::Vars {
        home: vars.home.clone(),
        data: vars.data.clone(),
        config: vars.config.clone(),
    };
    crate::platform::AppDirs::for_os(crate::platform::Os::current(), &core_vars)
}

/// Open this desktop machine's shared `save-sync` credential store.
///
/// On `macOS`, uses [`super::file_store::FileStore`] (`<data>/save-sync-login.json`) layered over
/// [`save_relay::creds::KeyringStore`] via [`super::file_store::MigratingStore`] (`#431`). On Windows and
/// Linux, uses [`save_relay::creds::KeyringStore`] directly.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn system_credentials(
    dirs: &crate::platform::AppDirs,
) -> Box<dyn CredentialStore + Send + core::marker::Sync> {
    #[cfg(target_os = "macos")]
    {
        let file = super::file_store::FileStore::new(dirs.data.join(super::file_store::LOGIN_FILE));
        Box::new(super::file_store::MigratingStore::new(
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

/// Resolve both `save-relay`'s [`AppDirs`] and `acnh-core`'s [`crate::platform::AppDirs`] together
/// with [`system_credentials`] from the current desktop environment in a single step.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn system_dirs_and_credentials() -> Result<(
    AppDirs,
    crate::platform::AppDirs,
    Box<dyn CredentialStore + Send + core::marker::Sync>,
)> {
    let vars = PathVars::current().map_err(|e| Error::Saves(e.to_string()))?;
    let relay_dirs = AppDirs::from_vars(&vars);
    let core_dirs = core_dirs_from_relay_vars(&vars);
    let creds = system_credentials(&core_dirs);
    Ok((relay_dirs, core_dirs, creds))
}

/// Offline summary of the account currently configured in `save-relay`'s `config.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredAccount {
    /// Parsed `save-relay` backend service, or `None` if `server` is unrecognised.
    pub service: Option<Service>,
    /// Account user name or email recorded at setup time.
    pub user: String,
    /// Raw server identifier (`"gdrive"`, `"dropbox"`, or Nextcloud HTTPS URL).
    pub server: String,
    /// Slugified device name recorded for this machine.
    pub device: String,
}

impl ConfiguredAccount {
    /// Human-readable service name (`"Nextcloud"`, `"Google Drive"`, `"Dropbox"`), falling back
    /// to the raw `server` string if unrecognised.
    pub fn service_label(&self) -> &str {
        match self.service {
            Some(service) => service.label(),
            None => &self.server,
        }
    }

    /// Self-hosted server URL when `service` is [`Service::Nextcloud`], or `None` for hosted OAuth.
    pub fn server_address(&self) -> Option<&str> {
        match self.service {
            Some(Service::Nextcloud) => Some(&self.server),
            _ => None,
        }
    }
}

/// Read the locally configured `save-relay` account from `dirs` without touching the network or
/// credential store. Returns `Ok(None)` when save sync has not been set up or was turned off.
pub fn configured_account(dirs: &AppDirs) -> Result<Option<ConfiguredAccount>> {
    let config = LocalStore::new(dirs.clone())
        .load_config()
        .map_err(map_err)?;
    let Some(config) = config else {
        return Ok(None);
    };
    Ok(Some(ConfiguredAccount {
        service: Service::from_server(&config.server).ok(),
        user: config.user,
        server: config.server,
        device: config.device,
    }))
}

/// Translate an internal setup/sign-in [`Error`] into a safe, user-facing sentence free of raw
/// URLs, local paths, or credential material.
pub fn plain_setup_error(error: &Error) -> String {
    let text = error.to_string();
    if text.contains("refused the user name or app password") {
        "The server did not accept that user name and app password.".into()
    } else if text.contains("unreachable") {
        "Could not reach the server. Check the address and your connection.".into()
    } else if text.contains("credential store") {
        "The system password store could not be used.".into()
    } else if text.contains(CANCELLED) {
        "The sign-in was cancelled.".into()
    } else if let Some((_, rest)) = text.split_once("sign-in failed: ") {
        format!("The sign-in did not finish: {rest}")
    } else {
        "Save sync could not be set up.".into()
    }
}

/// Return [`SaveRelay`] when save sync is configured, or [`RelayOff`] when save sync was never
/// set up. Errors opening an already-configured relay propagate so play never silently skips sync.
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

/// Open the `save-relay` setup in `dirs` using secrets from `creds` and HTTP `transport`.
///
/// - No `config.json` -> `Ok(None)`.
/// - `config.json` present, secret missing -> `Err(Error::Saves(SIGN_IN_MISSING))`.
/// - Attaches the matching [`GameSource`] (`WebDav`, `Drive`, or `Dropbox`) so ranged game
///   downloads share the same authenticated connection.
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

/// Verify and persist a Nextcloud WebDAV save-sync setup, storing `app_password` exclusively in
/// `creds` (never on disk in `config.json`, logs, or error strings) and pruning stale credentials
/// if switching accounts.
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

/// Start a Google Drive or Dropbox OAuth sign-in, choosing desktop loopback vs. SteamOS Game Mode
/// device/code flow from the current process environment.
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

/// Start a Google Drive or Dropbox OAuth sign-in with an explicit `game_mode` flag and bound
/// loopback `redirect_uri` (`#818`).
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

/// Start `save-relay`'s browserless device/code OAuth flow regardless of desktop mode (used in
/// SteamOS Game Mode and on iPad). Stores pending state in `creds` under `pending:<service>`.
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

/// Complete an OAuth sign-in started by [`start_sign_in`] without external cancellation.
pub fn finish_sign_in(
    service: Service,
    dirs: &AppDirs,
    creds: &dyn CredentialStore,
    transport: Arc<dyn Transport>,
    answer: &str,
) -> Result<()> {
    finish_sign_in_cancellable(service, dirs, creds, transport, answer, &|| false)
}

/// [`Transport`] decorator that aborts in-flight device-flow polling as soon as `cancelled()`
/// turns true.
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

/// Complete an OAuth sign-in started by [`start_sign_in_with_mode`] or [`start_code_sign_in`],
/// polling `cancelled` between network requests and 50 ms sleep slices so backing out never writes
/// partial credentials or `config.json`.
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

/// Turn off save sync on this device by deleting all stored credentials for the configured
/// account, clearing any pending loopback sign-in for `dirs.config`, and removing `config.json`.
///
/// Runs best-effort across all steps so a locked or damaged credential store cannot leave
/// `config.json` active on disk, then returns the first error encountered (if any).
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
