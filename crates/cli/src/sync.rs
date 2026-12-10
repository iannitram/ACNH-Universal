//! `acnh-universal sync`: set save sync up, check it and turn it off, over `acnh_core::relay`.
//! The app password reaches the credential store only: it is read from standard input, never
//! taken from an argument, and never printed or written to a file.

use crate::{Context, Options};
use acnh_core::launch::RelayStatus;
use acnh_core::relay;
use acnh_core::relay::loopback::{self, Loopback};
use acnh_core::saves;
use acnh_core::{Error, Result};
use save_relay::creds::CredentialStore;
use save_relay::http::Transport;
use save_relay::local::LocalStore;
use save_relay::oauth;
use save_relay::platform::{AppDirs, PathVars};
use save_relay::service::Service;
use std::io::{BufRead, Write};
use std::sync::Arc;

/// What `sync` and `play` need from this machine: save-relay's folders, its credential store,
/// the network and the browser. The real ones are `SyncEnv::real`; a test passes fakes.
pub struct SyncEnv<'a> {
    /// save-relay's config and data folders (shared with its own CLI), or why they are unknown.
    pub dirs: std::result::Result<AppDirs, String>,
    pub creds: &'a dyn CredentialStore,
    pub transport: Arc<dyn Transport>,
    /// The desktop sign-in: listens on the loopback address first, hands its redirect URI to
    /// the [`StartSignIn`] (which starts the sign-in and gives the page to open), opens that
    /// page and waits for the browser to come back: gives the redirect (`/?code=..&state=..`,
    /// with or without the `http://127.0.0.1:<port>` in front).
    pub redirect: &'a dyn Fn(&mut StartSignIn<'_>, &mut dyn Write) -> Result<String>,
}

/// Starts a desktop sign-in for the given redirect URI and gives the page the browser opens.
pub type StartSignIn<'s> = dyn FnMut(&str) -> Result<String> + 's;

impl<'a> SyncEnv<'a> {
    /// Unwrap `save-relay` config/data directories or map missing environment variables into [`Error::Saves`].
    pub(crate) fn dirs(&self) -> Result<AppDirs> {
        self.dirs.clone().map_err(|reason| {
            Error::Saves(format!("no folder for the save sync settings: {reason}"))
        })
    }

    /// The real machine: the system credential store, the network and the system browser.
    pub fn real(creds: &'a dyn CredentialStore) -> SyncEnv<'a> {
        SyncEnv {
            dirs: PathVars::current()
                .map(|vars| AppDirs::from_vars(&vars))
                .map_err(|error| error.to_string()),
            creds,
            transport: Arc::new(save_relay::http::UreqTransport::new()),
            redirect: &browser_redirect,
        }
    }
}

/// The system credential store, as `real` needs it: the same chooser the launcher uses, so the
/// login file on macOS agrees between the two.
pub fn real_credentials() -> Box<dyn CredentialStore + Send + Sync> {
    let vars = acnh_core::platform::Vars::from_lookup(acnh_core::platform::Os::current(), |name| {
        std::env::var(name).ok()
    });
    match vars {
        Ok(vars) => {
            let dirs = acnh_core::platform::AppDirs::new(&vars);
            acnh_core::relay::system_credentials(&dirs)
        }
        Err(_) => Box::new(save_relay::creds::KeyringStore::new()),
    }
}

pub(crate) fn command(options: &Options, cx: &mut Context<'_>) -> Result<i32> {
    match options.hub_action.as_deref() {
        Some("setup") => setup(options, cx),
        Some("sign-in") => sign_in(options, cx),
        Some("status") => status(cx),
        Some("off") => off(cx),
        Some("push") => push(options, cx),
        _ => Err(Error::Config(
            "usage: sync setup --server <url> --user <name> | sign-in gdrive|dropbox | status | off"
                .into(),
        )),
    }
}

/// Read one trimmed line from `stdin` so secrets (Nextcloud app passwords and OAuth paste codes)
/// never appear in process `argv`.
fn first_line(stdin: &mut dyn BufRead) -> Result<String> {
    let mut line = String::new();
    stdin.read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

/// `sync setup --server <url> --user <name> [--device <name>]`: read the Nextcloud app password
/// from standard input, verify credentials against the server, and persist the relay account.
fn setup(options: &Options, cx: &mut Context<'_>) -> Result<i32> {
    let server = crate::required_text(&options.server, "--server")?;
    let user = crate::required_text(&options.user, "--user")?;
    let password = first_line(cx.stdin)?;
    if password.is_empty() {
        return Err(Error::Saves(
            "give the app password on standard input (one line)".into(),
        ));
    }
    let device = options
        .device
        .clone()
        .unwrap_or_else(acnh_core::machine::machine_name);
    let dirs = cx.sync.dirs()?;
    relay::setup_nextcloud(
        server,
        user,
        &password,
        &device,
        &dirs,
        cx.sync.creds,
        cx.sync.transport.clone(),
    )?;
    writeln!(cx.out, "save sync is on: {user} at {server}")?;
    Ok(0)
}

/// Map the CLI `sync sign-in` provider argument (`gdrive` or `dropbox`) to [`Service`].
fn service_named(name: Option<&str>) -> Result<Service> {
    match name {
        Some("gdrive") => Ok(Service::Gdrive),
        Some("dropbox") => Ok(Service::Dropbox),
        _ => Err(Error::Config("sync sign-in takes gdrive or dropbox".into())),
    }
}

/// `sync sign-in gdrive|dropbox`: complete OAuth sign-in via either Game Mode's browserless
/// device/code prompt or desktop's local loopback redirect listener (`53710`, falling back to `28710`).
fn sign_in(options: &Options, cx: &mut Context<'_>) -> Result<i32> {
    let service = service_named(options.sync_arg.as_deref())?;
    let dirs = cx.sync.dirs()?;
    let (creds, transport) = (cx.sync.creds, cx.sync.transport.clone());
    // Game Mode has no browser to count on: the code and the URL, then a wait. Decided once,
    // from the injected environment, so the start and the finish take the same flow.
    let game_mode = oauth::in_game_mode(cx.var);
    if game_mode {
        let prompt = relay::start_sign_in_with_mode(
            service,
            &dirs,
            creds,
            transport.clone(),
            game_mode,
            "",
        )?;
        writeln!(cx.out, "{}", prompt.message)?;
        writeln!(cx.out, "page: {}", prompt.url)?;
        if let Some(code) = &prompt.code {
            writeln!(cx.out, "code: {code}")?;
        }
        let answer = if service == Service::Dropbox {
            write!(cx.out, "Code from Dropbox: ")?;
            cx.out.flush()?;
            first_line(cx.stdin)?
        } else {
            String::new()
        };
        relay::finish_sign_in(service, &dirs, creds, transport, &answer)?;
    } else {
        // Listen first, so the sign-in names the port actually bound (53710, else 28710).
        let mut start = |redirect_uri: &str| -> Result<String> {
            let prompt = relay::start_sign_in_with_mode(
                service,
                &dirs,
                creds,
                transport.clone(),
                game_mode,
                redirect_uri,
            )?;
            Ok(prompt.url)
        };
        let target = (cx.sync.redirect)(&mut start, cx.out)?;
        relay::finish_sign_in(service, &dirs, creds, transport, &target)?;
    }
    writeln!(cx.out, "save sync is on: {}", service.label())?;
    Ok(0)
}

fn status(cx: &mut Context<'_>) -> Result<i32> {
    let dirs = cx.sync.dirs()?;
    let config = LocalStore::new(dirs.clone())
        .load_config()
        .map_err(|error| Error::Saves(error.to_string()))?;
    let Some(config) = config else {
        writeln!(cx.out, "save sync is off")?;
        return Ok(0);
    };
    let service = Service::from_server(&config.server)
        .map(|service| service.label().to_owned())
        .unwrap_or_else(|_| config.server.clone());
    writeln!(
        cx.out,
        "save sync is on: {service}, {} (this device: {})",
        config.user, config.device
    )?;
    let missing = Error::Saves(relay::SIGN_IN_MISSING.into());
    let opened = match relay::open(&dirs, cx.sync.creds, cx.sync.transport.clone()) {
        Ok(Some(opened)) => opened,
        Ok(None) => return Ok(0),
        Err(error) if error == missing => {
            writeln!(
                cx.out,
                "the sign-in is missing: run sync setup or sync sign-in again"
            )?;
            return Ok(0);
        }
        Err(error) => return Err(error),
    };
    let vars = acnh_core::platform::Vars::from_lookup(cx.os, cx.var)?;
    let save_dir = saves::save_dir(&acnh_core::platform::AppDirs::new(&vars).data_root());
    let status = acnh_core::launch::Relay::status(&opened, &save_dir)?;
    if matches!(status, RelayStatus::Unavailable) {
        writeln!(cx.out, "the relay cannot be reached")?;
        return Ok(5);
    }
    let line = match status {
        RelayStatus::Unavailable => "the relay cannot be reached",
        RelayStatus::Conflict { .. } => "the island changed here and on the relay",
        RelayStatus::Held { .. } => "the island is open on another device",
        RelayStatus::RelayNewer(_) => "the relay has a newer island",
        RelayStatus::LocalNewer => "the island here is newer",
        RelayStatus::Ready | RelayStatus::Off => "the island is in step",
    };
    writeln!(cx.out, "{line}")?;
    Ok(0)
}

/// `sync push [--keep relay|here]`: send the island here once, as after a `play` whose push
/// conflicted (exit 6). `--keep relay` backs the island here up before the relay's replaces it.
fn push(options: &Options, cx: &mut Context<'_>) -> Result<i32> {
    use crate::{Guard, Stop};
    use acnh_core::launch::Relay;
    let vars = acnh_core::platform::Vars::from_lookup(cx.os, cx.var)?;
    let root = acnh_core::platform::AppDirs::for_os(cx.os, &vars).data_root();
    let (save_dir, backups) = (saves::save_dir(&root), saves::backups_dir(&root));
    let opened;
    let relay: &dyn Relay = match cx.relay {
        crate::RelaySource::Fixed(relay) => relay,
        crate::RelaySource::Open => {
            opened = crate::open_relay(cx)?;
            &*opened
        }
    };
    let guard = Guard {
        inner: relay,
        keep: options.keep,
        answer_push: true,
        anyway: false,
        backups: &backups,
        stopped: std::cell::RefCell::new(None),
    };
    match guard.push(&save_dir, None) {
        Ok(acnh_core::launch::Sync::Offline) => {
            Ok(crate::fail(options, cx, &Error::RelayUnreachable, 5))
        }
        Ok(sync) => {
            crate::report_sync(cx.out, "push", &sync)?;
            Ok(0)
        }
        Err(error) => match guard.stopped.take() {
            Some(Stop::Conflict { server, local, .. }) => {
                if !options.json {
                    writeln!(cx.out, "Both have a newer island. Nothing was sent.")?;
                    crate::print_card(cx.out, "relay", &server)?;
                    crate::print_card(cx.out, "here", &local)?;
                    writeln!(cx.out, "Run sync push with --keep relay or --keep here.")?;
                }
                let error = Error::Saves("the island changed here and on the relay".into());
                Ok(crate::fail(options, cx, &error, 6))
            }
            _ => Err(error),
        },
    }
}

/// `sync off`: clear local `save-relay` configuration and remove stored credentials while leaving
/// local and cloud island save files untouched.
fn off(cx: &mut Context<'_>) -> Result<i32> {
    relay::forget(&cx.sync.dirs()?, cx.sync.creds)?;
    writeln!(cx.out, "save sync is off")?;
    Ok(0)
}

/// The desktop sign-in: listen on the loopback address the sign-in comes back to (53710, or
/// 28710 when that is busy: the ones save-relay's registrations allow), start the sign-in for
/// it, open the page in the browser and wait.
fn browser_redirect(start: &mut StartSignIn<'_>, out: &mut dyn Write) -> Result<String> {
    browser_redirect_on(&loopback::PORTS, start, out)
}

/// `browser_redirect` trying `ports` in order: tests hold ports of their own. When every one
/// is busy, the error names them all and nothing is started.
pub fn browser_redirect_on(
    ports: &[u16],
    start: &mut StartSignIn<'_>,
    out: &mut dyn Write,
) -> Result<String> {
    let listener = Loopback::bind_first(ports)?;
    let url = start(&listener.redirect_uri())?;
    if oauth::open_browser(&url).is_err() {
        writeln!(out, "Open this page in your browser: {url}")?;
    } else {
        writeln!(out, "Finish signing in in your browser.")?;
    }
    let reply = loopback::Reply {
        page: "<!DOCTYPE html><html><body><p>You can close this page and go back to ACNH Universal.</p></body></html>",
        retry_accept_errors: false,
    };
    let target = listener.wait(loopback::DEFAULT_WAIT, &|| false, reply)?;
    Ok(listener.redirect_url(&target))
}
