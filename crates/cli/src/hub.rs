//! `acnh-universal hub publish|serve|pair|pull|report`.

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

/// `hub publish|serve|pair|pull|report`.
#[derive(Default)]
pub(crate) struct HubOptions {
    pub(crate) action: Option<String>,
    pub(crate) address: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) peer: Option<String>,
    pub(crate) hub: Option<String>,
    pub(crate) prepared: Option<PathBuf>,
    pub(crate) pair: bool,
    pub(crate) with_prepared: bool,
    pub(crate) version: Option<String>,
    pub(crate) commit: Option<String>,
    pub(crate) build_id: Option<String>,
    pub(crate) last_sync: Option<String>,
    pub(crate) free: Option<String>,
    pub(crate) out: Option<PathBuf>,
    pub(crate) target: Option<String>,
    pub(crate) install: Option<PathBuf>,
    pub(crate) json: bool,
    pub(crate) help: bool,
}

common!(HubOptions);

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

pub(crate) fn app_dirs() -> Result<AppDirs> {
    Ok(AppDirs::new(&Vars::from_lookup(Os::current(), |name| {
        std::env::var(name).ok()
    })?))
}

fn required<'a>(value: &'a Option<String>, label: &str) -> Result<&'a str> {
    value
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::Hub(format!("{label} is required")))
}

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

fn target(options: &HubOptions) -> Result<Os> {
    match options.target.as_deref() {
        Some(value) => Os::from_key(value).ok_or_else(|| Error::Hub("invalid target".into())),
        None => Ok(Os::current()),
    }
}

fn code(stdin: &mut dyn BufRead) -> Result<String> {
    use std::io::{self, Write};
    eprint!("Enter the six-digit pairing code: ");
    io::stderr().flush()?;
    let mut code = String::new();
    stdin.read_line(&mut code)?;
    let code = code.trim().to_owned();
    hub::PairingSession::new(&code)?;
    Ok(code)
}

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
                    prepared: options.prepared.clone(),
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
            // The hub makes the six-digit code itself; a new device types it. A code that is
            // used up or has expired is replaced, and the new one is shown here.
            let mut shown = None;
            loop {
                let code = host.status().code;
                if code != shown {
                    if let Some(code) = &code {
                        println!("Pairing code: {code}");
                    }
                    shown = code;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        }
        Some("pair") => {
            let peer = required(&options.peer, "--peer")?;
            hub::pair_hub(addr, &dirs, name, peer, &code(cx.stdin)?, target(options)?)?;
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
