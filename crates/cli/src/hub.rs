//! `acnh-universal hub publish|serve|pair|pull|report`.
//!
//! Exposes LAN and tailnet build-hub hosting, six-digit mutual pairing, resumable bundle/prepared-game
//! pulls, and fleet health reporting over `acnh_core::hub` for headless hosts and scripts.

use acnh_core::bundle;
use acnh_core::fleet;
use acnh_core::hub;
use acnh_core::platform::{AppDirs, Os, Vars};
use acnh_core::{Error, Result};
use std::io::BufRead;
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;

use crate::options::{scan, Accepts};
use crate::Context;

/// Parsed flags for `acnh-universal hub publish|serve|pair|pull|report`.
#[derive(Default)]
pub(crate) struct HubOptions {
    /// Sub-action (`publish`, `serve`, `pair`, `pull`, or `report`).
    pub(crate) action: Option<String>,
    /// Bind or remote hub socket address (`--address <ip:port>`), restricted to home-LAN/tailnet.
    pub(crate) address: Option<String>,
    /// Local device or hub display name (`--name`).
    pub(crate) name: Option<String>,
    /// Expected hub name when pairing, pulling, or reporting as a client (`--peer`).
    pub(crate) peer: Option<String>,
    /// Hub hardware role key for `serve` (`--hub`, e.g. `strix-halo`, `desktop`, `mac`).
    pub(crate) hub: Option<String>,
    /// Explicit prepared-game directory to serve (`serve --prepared`) or pull into (`pull --prepared`).
    pub(crate) prepared: Option<PathBuf>,
    /// Arm interactive six-digit device pairing while serving (`serve --pair`).
    pub(crate) pair: bool,
    /// Pull both the player bundle and the prepared desktop game (`pull --with-prepared`).
    pub(crate) with_prepared: bool,
    /// Game version string for `publish` or `report` (`--version`).
    pub(crate) version: Option<String>,
    /// Source commit identifier recorded by `publish` (`--commit`, defaults to `"local"`).
    pub(crate) commit: Option<String>,
    /// Installed build identifier sent in `report` (`--build-id`).
    pub(crate) build_id: Option<String>,
    /// Unix timestamp (seconds) of the last save sync sent in `report` (`--last-sync`).
    pub(crate) last_sync: Option<String>,
    /// Free disk bytes reported to the hub's fleet table (`--free`).
    pub(crate) free: Option<String>,
    /// Published builds directory for `publish` and `serve` (`--out`).
    pub(crate) out: Option<PathBuf>,
    /// Target OS key (`--target`, defaults to the current host OS).
    pub(crate) target: Option<String>,
    /// Source player install directory for `publish` (`--install`).
    pub(crate) install: Option<PathBuf>,
    /// Emit machine-readable JSON error codes on failure (`--json`).
    pub(crate) json: bool,
    /// Print CLI usage and exit 0 (`--help` / `-h`).
    pub(crate) help: bool,
}

common!(HubOptions);

/// Parse arguments for the `hub` subcommand family (`publish`, `serve`, `pair`, `pull`, `report`).
pub(crate) fn parse_hub(command: &str, args: &[String]) -> std::result::Result<HubOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: &[
                "--address",
                "--name",
                "--peer",
                "--hub",
                "--prepared",
                "--version",
                "--commit",
                "--build-id",
                "--last-sync",
                "--free",
                "--out",
                "--target",
                "--install",
            ],
            bools: &["--pair", "--with-prepared"],
            action: true,
            extra: 0,
        },
    )?;
    Ok(HubOptions {
        address: raw.value("--address"),
        name: raw.value("--name"),
        peer: raw.value("--peer"),
        hub: raw.value("--hub"),
        prepared: raw.value("--prepared").map(PathBuf::from),
        pair: raw.has("--pair"),
        with_prepared: raw.has("--with-prepared"),
        version: raw.value("--version"),
        commit: raw.value("--commit"),
        build_id: raw.value("--build-id"),
        last_sync: raw.value("--last-sync"),
        free: raw.value("--free"),
        out: raw.value("--out").map(PathBuf::from),
        target: raw.value("--target"),
        install: raw.value("--install").map(PathBuf::from),
        action: raw.action,
        json: raw.json,
        help: raw.help,
    })
}

/// Resolve the current host's `AppDirs` from process environment variables.
pub(crate) fn app_dirs() -> Result<AppDirs> {
    Ok(AppDirs::new(&Vars::from_lookup(Os::current(), |name| {
        std::env::var(name).ok()
    })?))
}

/// Require a non-empty `hub` flag value, returning [`Error::Hub`] naming `label` when absent.
fn required<'a>(value: &'a Option<String>, label: &str) -> Result<&'a str> {
    value
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::Hub(format!("{label} is required")))
}

/// Parse `--address` and enforce that hub traffic stays on a private home network, loopback, or
/// tailnet interface with a non-zero port.
fn address(options: &HubOptions) -> Result<SocketAddr> {
    let address: SocketAddr = required(&options.address, "--address")?
        .parse()
        .map_err(|_| Error::Hub("invalid address".into()))?;
    if !hub::is_home_network(address.ip()) || address.port() == 0 {
        return Err(Error::Hub(
            "address is outside the home network or has no port".into(),
        ));
    }
    Ok(address)
}

/// Resolve `--target <os>` when provided, defaulting to the host operating system.
fn target(options: &HubOptions) -> Result<Os> {
    match options.target.as_deref() {
        Some(value) => Os::from_key(value).ok_or_else(|| Error::Hub("invalid target".into())),
        None => Ok(Os::current()),
    }
}

/// Asks `question (y/n) ` on `out` until a line of `stdin` says yes or no. The end of the input
/// is a no: nothing pairs without a person's yes.
pub(crate) fn ask_yes_no(
    stdin: &mut dyn BufRead,
    out: &mut dyn std::io::Write,
    question: &str,
) -> Result<bool> {
    loop {
        write!(out, "{question} (y/n) ")?;
        out.flush()?;
        let mut line = String::new();
        if stdin.read_line(&mut line)? == 0 {
            writeln!(out)?;
            return Ok(false);
        }
        match line.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => {}
        }
    }
}

/// `hub pair`'s side of numeric comparison: shows the digits and asks whether the hub shows
/// the same.
fn confirm_digits(
    stdin: &mut dyn BufRead,
    out: &mut dyn std::io::Write,
    digits: &str,
) -> Result<bool> {
    writeln!(out, "Check that the hub shows {digits}")?;
    ask_yes_no(stdin, out, "Do the codes match on the hub?")
}

/// `hub serve --pair`'s side: a device waits with its digits, and the owner's y/n goes back to
/// the hub through `answer`. Returns the owner's answer.
pub(crate) fn answer_waiting(
    waiting: &hub::WaitingDevice,
    stdin: &mut dyn BufRead,
    out: &mut dyn std::io::Write,
    answer: &dyn Fn(u64, bool) -> bool,
) -> Result<bool> {
    writeln!(out, "{} wants to pair: {}", waiting.device, waiting.digits)?;
    let yes = ask_yes_no(
        stdin,
        out,
        &format!("Do the codes match on {}?", waiting.device),
    )?;
    if !answer(waiting.id, yes) {
        writeln!(out, "{} stopped waiting", waiting.device)?;
    } else if yes {
        writeln!(out, "Paired with {} once it confirms too", waiting.device)?;
    } else {
        writeln!(out, "Refused {}", waiting.device)?;
    }
    Ok(yes)
}

/// Package an installed player directory into a signed/hashed hub bundle under `--out` so `hub serve`
/// can distribute it to paired devices, warning when `mods.speedfix` mismatches bundled assets.
fn hub_publish(options: &HubOptions) -> Result<i32> {
    let builds = options
        .out
        .as_deref()
        .ok_or_else(|| Error::Hub("--out is required".into()))?;
    let install = match &options.install {
        Some(install) => install.clone(),
        None => app_dirs()?.install(),
    };
    let target = target(options)?;
    // SpeedFix as the build was made with it: `mods.speedfix` in the data root's config.ini.
    let config = match std::fs::read_to_string(app_dirs()?.data_root().join("config.ini")) {
        Ok(text) => acnh_core::config::Config::parse(&text)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
        Err(e) => return Err(e.into()),
    };
    let speedfix = acnh_core::prepare::FanMods::for_target(&config, target).speedfix;
    if let Some(warning) = hub::check_bundled_mods(&install, target, speedfix)? {
        eprintln!("Warning: {warning}");
    }
    let published = hub::publish_build(
        builds,
        &install,
        target,
        required(&options.version, "--version")?,
        options.commit.as_deref().unwrap_or("local"),
    )?;
    println!(
        "Published build {} ({} files)",
        published.build_id,
        published.files.len()
    );
    Ok(0)
}

/// The prepared data `hub serve` shares: `--prepared <data>` when given, else this device's own
/// prepared folder (`prepare::prepared_folder`, where `build` and the launcher's Prepare make
/// it, as the launcher's Share this build does, #834) when it holds a game and the hub's role
/// serves prepared data for this device's own target (not the Mac's, and never a Linux game
/// from a Windows role or the other way round).
fn serve_prepared_folder(
    given: Option<PathBuf>,
    role: acnh_core::recipe::Hub,
    os: Os,
    dirs: &AppDirs,
) -> Result<Option<PathBuf>> {
    if given.is_some()
        || role == acnh_core::recipe::Hub::Mac
        || !acnh_core::recipe::serves(role).contains(&os)
    {
        return Ok(given);
    }
    acnh_core::prepare::adopt_old_build_folder(os, dirs)?;
    let folder = acnh_core::prepare::prepared_folder(os, dirs);
    Ok(folder.join("analysis/main.bin").is_file().then_some(folder))
}

/// Dispatch `hub publish|serve|pair|pull|report`:
/// - `publish` writes a distributable player bundle without opening sockets;
/// - `serve` binds LAN (and optional tailnet) listeners, announces via mDNS/UDP, and prompts on
///   `cx.stdin` for 6-digit pairing confirmations when `--pair` is set;
/// - `pair` runs client-side 6-digit numeric comparison against a named hub;
/// - `pull` resumes chunked player and optional `--with-prepared` game downloads and reports the
///   installed build back to the hub's fleet table;
/// - `report` pushes an explicit [`fleet::DeviceRecord`] heartbeat to a paired hub.
pub(crate) fn hub_command(options: &HubOptions, cx: &mut Context<'_>) -> Result<i32> {
    if options.action.as_deref() == Some("publish") {
        return hub_publish(options);
    }
    let dirs = app_dirs()?;
    let name = required(&options.name, "--name")?;
    let addr = address(options)?;
    match options.action.as_deref() {
        Some("serve") => {
            let role = acnh_core::recipe::hub_by_key(required(&options.hub, "--hub")?)?;
            if options.prepared.is_some() && role == acnh_core::recipe::Hub::Mac {
                return Err(Error::Hub(
                    "prepared data requires the Strix Halo or desktop hub".into(),
                ));
            }
            let builds = options
                .out
                .as_deref()
                .ok_or_else(|| Error::Hub("--out is required".into()))?;
            let prepared =
                serve_prepared_folder(options.prepared.clone(), role, Os::current(), &dirs)?;
            if let (None, Some(folder)) = (&options.prepared, &prepared) {
                println!("Sharing the prepared game in {}", folder.display());
            }
            let mut listeners = vec![TcpListener::bind(addr)?];
            // Also serve the owner's tailnet at the same port when this device has one.
            let tailnet = hub::pick_listen_addresses(None, hub::local_tailnet_address())
                .into_iter()
                .next()
                .filter(|tailnet| *tailnet != addr.ip());
            if let Some(tailnet) = tailnet {
                if let Ok(listener) = TcpListener::bind((tailnet, addr.port())) {
                    listeners.push(listener);
                }
            }
            let host = hub::HubHost::start(
                dirs,
                listeners,
                hub::HostConfig {
                    name: name.to_owned(),
                    role,
                    builds: builds.to_owned(),
                    prepared,
                    pair: options.pair,
                    announce: true,
                    on_request: Some(std::sync::Arc::new(
                        |record: &acnh_core::hub::RequestRecord| {
                            // A closed stdout must not panic the hub's request thread.
                            use std::io::Write;
                            let _ = writeln!(std::io::stdout(), "{record}");
                        },
                    )),
                },
            )?;
            for address in host.addresses() {
                println!("Hub listening on {address}");
            }
            println!(
                "Hub listening; pairing {}",
                if options.pair { "armed" } else { "off" }
            );
            // A device that asks to pair waits here with its six digits, which its own screen
            // shows too; the owner answers each one (numeric comparison, #822).
            let mut asked = None;
            loop {
                if let Some(waiting) = host.status().waiting {
                    if asked != Some(waiting.id) {
                        asked = Some(waiting.id);
                        answer_waiting(&waiting, cx.stdin, &mut std::io::stdout(), &|id, yes| {
                            host.answer_pairing(id, yes)
                        })?;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        }
        Some("pair") => {
            let peer = required(&options.peer, "--peer")?;
            let mut asked = Ok(false);
            let result = hub::pair_hub(addr, &dirs, name, peer, target(options)?, &mut |digits| {
                asked = confirm_digits(cx.stdin, &mut std::io::stdout(), digits);
                matches!(asked, Ok(true))
            });
            asked?;
            result?;
            println!("Paired with hub");
            Ok(0)
        }
        Some("pull") => {
            let peer = required(&options.peer, "--peer")?;
            let target = target(options)?;
            if options.with_prepared && !matches!(target, Os::Linux | Os::Windows) {
                return Err(Error::Hub(
                    "--with-prepared is for Linux and Windows pulls".into(),
                ));
            }
            if let Some(root) = &options.prepared {
                hub::pull_hub_prepared(addr, &dirs, name, peer, target, root)?;
                println!("Prepared data installed");
            } else {
                if options.out.is_some() {
                    return Err(Error::Hub("--out is not used for pulls".into()));
                }
                // The same staging folder every time: a pull that was cut continues from the
                // chunks it already has. A successful install moves the folder away.
                let staged = hub::resume_dir(&dirs)?;
                let bundle = hub::pull_hub(addr, &dirs, name, peer, target, &staged)?;
                bundle::install(&bundle, &staged, &dirs.install())?;
                hub::report_hub_build(addr, &dirs, name, peer, &bundle)
                    .map_err(|_| Error::Hub("build installed, but fleet report failed".into()))?;
                println!("Build installed");
                if options.with_prepared {
                    // The player is in place; the prepared game goes beside it.
                    hub::pull_hub_prepared_desktop(
                        addr,
                        &dirs,
                        name,
                        peer,
                        target,
                        u64::MAX,
                        &|| false,
                    )?;
                    println!("Prepared data installed");
                }
            }
            Ok(0)
        }
        Some("report") => {
            let peer = required(&options.peer, "--peer")?;
            let parse = |value: &Option<String>, label: &str| -> Result<u64> {
                required(value, label)?
                    .parse()
                    .map_err(|_| Error::Hub(format!("invalid {label}")))
            };
            let record = fleet::DeviceRecord {
                device: name.into(),
                os: target(options)?,
                version: required(&options.version, "--version")?.into(),
                build_id: required(&options.build_id, "--build-id")?.into(),
                last_sync_unix: parse(&options.last_sync, "--last-sync")?,
                free_bytes: parse(&options.free, "--free")?,
            };
            hub::report_hub(addr, &dirs, peer, &record)?;
            println!("Fleet report sent");
            Ok(0)
        }
        _ => Err(Error::Hub("usage: hub serve|pair|pull|report".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// `hub serve` without `--prepared` shares the game `build` made here, from the same
    /// prepared folder the launcher's Share this build uses (#834).
    #[test]
    fn hub_serve_shares_the_prepared_folder_by_default() {
        use acnh_core::recipe::Hub;
        for (os, role, other) in [
            (Os::Linux, Hub::StrixHalo, Hub::Desktop),
            (Os::Windows, Hub::Desktop, Hub::StrixHalo),
        ] {
            let root = tempfile::tempdir().unwrap();
            let dirs = AppDirs {
                config: root.path().join("config/acnh-universal"),
                data: root.path().join("data/acnh-universal"),
            };
            assert_eq!(serve_prepared_folder(None, role, os, &dirs).unwrap(), None);

            // What `build` made before #834, in the old folder, is moved and shared.
            let old = dirs.data_root().join("prepared");
            std::fs::create_dir_all(old.join("analysis")).unwrap();
            std::fs::write(old.join("analysis/main.bin"), b"synthetic").unwrap();
            let folder = acnh_core::prepare::prepared_folder(os, &dirs);
            assert_eq!(
                serve_prepared_folder(None, role, os, &dirs).unwrap(),
                Some(folder.clone()),
                "{os:?}"
            );
            // A role that does not serve this device's own target shares none of it.
            assert_eq!(
                serve_prepared_folder(None, other, os, &dirs).unwrap(),
                None,
                "{os:?}"
            );
            // `--prepared` still wins; the Mac hub serves none.
            let given = root.path().join("given");
            assert_eq!(
                serve_prepared_folder(Some(given.clone()), role, os, &dirs).unwrap(),
                Some(given)
            );
            assert_eq!(
                serve_prepared_folder(None, Hub::Mac, Os::Mac, &dirs).unwrap(),
                None
            );
        }
    }

    #[test]
    fn hub_pair_shows_the_digits_and_takes_y_or_n() {
        for (input, expected) in [
            ("y\n", true),
            ("Yes\n", true),
            ("n\n", false),
            ("maybe\nno\n", false),
            ("", false),
        ] {
            let mut stdin = input.as_bytes();
            let mut out = Vec::new();
            assert_eq!(
                confirm_digits(&mut stdin, &mut out, "012345").unwrap(),
                expected,
                "{input:?}"
            );
            let out = String::from_utf8(out).unwrap();
            assert!(
                out.starts_with("Check that the hub shows 012345\n"),
                "{out}"
            );
            assert!(
                out.contains("Do the codes match on the hub? (y/n) "),
                "{out}"
            );
        }
    }

    #[test]
    fn an_unclear_answer_is_asked_again() {
        let mut stdin = "maybe\ny\n".as_bytes();
        let mut out = Vec::new();
        assert!(ask_yes_no(&mut stdin, &mut out, "Match?").unwrap());
        assert_eq!(
            String::from_utf8(out)
                .unwrap()
                .matches("Match? (y/n) ")
                .count(),
            2
        );
    }

    #[test]
    fn hub_serve_asks_about_each_waiting_device_and_passes_the_answer_on() {
        let waiting = hub::WaitingDevice {
            id: 7,
            device: "deck".into(),
            digits: "004213".into(),
        };
        for (input, expected) in [("y\n", true), ("n\n", false)] {
            let answered = RefCell::new(None);
            let mut stdin = input.as_bytes();
            let mut out = Vec::new();
            let yes = answer_waiting(&waiting, &mut stdin, &mut out, &|id, yes| {
                *answered.borrow_mut() = Some((id, yes));
                true
            })
            .unwrap();
            assert_eq!(yes, expected);
            assert_eq!(*answered.borrow(), Some((7, expected)));
            let out = String::from_utf8(out).unwrap();
            assert!(out.starts_with("deck wants to pair: 004213\n"), "{out}");
            assert!(out.contains("Do the codes match on deck? (y/n) "), "{out}");
        }
        // A device that stopped waiting before the answer is told so.
        let mut stdin = "y\n".as_bytes();
        let mut out = Vec::new();
        answer_waiting(&waiting, &mut stdin, &mut out, &|_, _| false).unwrap();
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("deck stopped waiting"));
    }
}
