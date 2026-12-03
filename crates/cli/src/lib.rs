//! The `acnh-universal` commands: the launcher without its window. The Steam shortcut in Game Mode runs
//! `acnh-universal play` (SPEC.md M2, M6); the other commands do what the app's pages do.
//!
//! ```text
//! acnh-universal check  --game <folder>
//! acnh-universal build  --game <folder> [--target <os>] [--out <folder>]
//! acnh-universal play   [--profile <id>] [--keep relay|here] [--anyway]
//! acnh-universal sync   setup --server <url> --user <name> | sign-in gdrive|dropbox | status | off
//!                       | push [--keep relay|here]
//! acnh-universal steam-add
//! acnh-universal hub    serve|pair|pull|report
//! acnh-universal fleet
//! acnh-universal cloud-upload --os <os> --install <folder> --prepared <folder> --build-id <id> --abi <abi>
//! acnh-universal manifest --out <game folder> --build-id <id> --abi <abi>
//! acnh-universal playlog --part <a|b|c|d> --day <n> --place <text> --result ok|fail [--fps <n>] [--note <text>] [--out <file>]
//! acnh-universal help | --help
//! ```
//!
//! Every command prints a plain message. A runtime error exits 1; with `--json` it prints
//! `{"code":"<Error::code>"}` instead. An unknown command exits 2 with the usage; `--help` exits 0.
//!
//! `play` never answers a save conflict on its own: a conflict exits 3 (unless `--keep relay`
//! or `--keep here` was given), a held island exits 4 (unless `--anyway`), and save sync that
//! is set up but cannot be reached exits 5. None of the three starts the game. A push that
//! conflicts after the game ran exits 6, whatever `--keep` says (settle it with
//! `sync push --keep relay|here`); a push that finds the relay unreachable after the game ran
//! exits 5 (the island stays here). `sync status` exits 5 when the relay cannot be reached. A game that quits with a non-zero code makes `play`
//! exit 1 and print that code, so its own code never looks like one of these.

#![forbid(unsafe_code)]

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod sync;

use acnh_core::assemble;
use acnh_core::bundle;
use acnh_core::config::Config;
use acnh_core::fleet;
use acnh_core::gamefolder;
use acnh_core::hub;
#[cfg(any(target_os = "android", target_os = "ios"))]
use acnh_core::launch::RelayOff;
use acnh_core::launch::{self, Game, Keep, Player, Relay, Sync};
use acnh_core::platform::{AppDirs, Os, Vars};
use acnh_core::prepare;
use acnh_core::profile;
use acnh_core::savecard;
use acnh_core::saves;
use acnh_core::steam;
use acnh_core::{Error, Result};
use std::cell::{Cell, RefCell};
use std::fs::OpenOptions;
use std::io::{BufRead, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use crate::sync::SyncEnv;

const USAGE: &str = "usage: acnh-universal check|build|play|sync|steam-add|hub|fleet|cloud-upload|manifest|playlog\n\
play [--profile <id>] [--keep relay|here] [--anyway]\n\
playlog --part <a|b|c|d> --day <n> --place <text> --result ok|fail [--fps <n>] [--note <text>] [--out <file>]\n\
sync setup --server <url> --user <name> [--device <name>] (app password on standard input)\n\
sync sign-in gdrive|dropbox | sync status | sync off | sync push [--keep relay|here]\n\
cloud-upload --os linux --install <folder> --prepared <folder> --build-id <id> --abi <abi>\n\
manifest --out <game folder> --build-id <id> --abi <abi> (writes manifest.json: every file's path, size and SHA-256)\n\
exit codes: play 3 conflict, 4 held, 5 relay unreachable, 6 push conflict after the game ran; the game's own failure is 1\n\
hub publish --out <builds> --version <game version> [--target <os>] [--install <folder>] [--commit <id>]\n\
hub serve --address <ip:port> --name <hub> --hub <role> --out <builds> [--pair] [--prepared <data>; Linux and Windows data in <data>/linux and <data>/windows] (--pair shows a generated six-digit code)\n\
hub pair --address <ip:port> --name <device> --peer <hub> [--target <os>]\n\
hub pull --address <ip:port> --name <device> --peer <hub> [--target <os>] [--prepared <private-data-root> | --with-prepared (Linux, Windows: also install the prepared game)]\n\
hub report --address <ip:port> --name <device> --peer <hub> --target <os> --version <version> --build-id <id> --last-sync <seconds> --free <bytes>";
const NAME: &str = "Animal Crossing: New Horizons";

/// What `fail` needs of every command's own options.
trait Common {
    fn json(&self) -> bool;
}

macro_rules! common {
    ($($type:ty),* $(,)?) => {
        $(impl Common for $type {
            fn json(&self) -> bool {
                self.json
            }
        })*
    };
}

/// `check --game <folder>`.
#[derive(Default)]
struct CheckOptions {
    game: Option<PathBuf>,
    json: bool,
    help: bool,
}

/// `build --game <folder> [--target <os>] [--out <folder>]`.
#[derive(Default)]
struct BuildOptions {
    game: Option<PathBuf>,
    target: Option<String>,
    out: Option<PathBuf>,
    json: bool,
    help: bool,
}

/// `play [--profile <id>] [--keep relay|here] [--anyway]`.
#[derive(Default)]
struct PlayOptions {
    profile: Option<String>,
    keep: Option<Keep>,
    anyway: bool,
    json: bool,
    help: bool,
}

/// `sync setup|sign-in|status|off|push`; `sync.rs` reads these fields.
#[derive(Default)]
pub(crate) struct SyncOptions {
    hub_action: Option<String>,
    sync_arg: Option<String>,
    server: Option<String>,
    user: Option<String>,
    device: Option<String>,
    keep: Option<Keep>,
    json: bool,
    help: bool,
}

/// The name `sync.rs` knows the `sync` command's options by.
pub(crate) type Options = SyncOptions;

/// Commands that take no options but `--json` and `--help`.
#[derive(Default)]
struct PlainOptions {
    json: bool,
    help: bool,
}

/// `hub publish|serve|pair|pull|report`.
#[derive(Default)]
struct HubOptions {
    action: Option<String>,
    address: Option<String>,
    name: Option<String>,
    peer: Option<String>,
    hub: Option<String>,
    prepared: Option<PathBuf>,
    pair: bool,
    with_prepared: bool,
    version: Option<String>,
    commit: Option<String>,
    build_id: Option<String>,
    last_sync: Option<String>,
    free: Option<String>,
    out: Option<PathBuf>,
    target: Option<String>,
    install: Option<PathBuf>,
    json: bool,
    help: bool,
}

/// The hidden `dev fetch-zig|shader-tool|rust-licenses`.
#[derive(Default)]
struct DevOptions {
    action: Option<String>,
    args: Vec<String>,
    android: bool,
    sizes: Option<PathBuf>,
    target: Option<String>,
    packages: Vec<String>,
    json: bool,
    help: bool,
}

/// `cloud-upload --os <os> --install <folder> --prepared <folder> --build-id <id> --abi <abi>`.
#[derive(Default)]
struct CloudUploadOptions {
    os: Option<String>,
    install: Option<PathBuf>,
    prepared: Option<PathBuf>,
    build_id: Option<String>,
    abi: Option<String>,
    json: bool,
    help: bool,
}

/// `manifest --out <game folder> --build-id <id> --abi <abi>`.
#[derive(Default)]
struct ManifestOptions {
    out: Option<PathBuf>,
    build_id: Option<String>,
    abi: Option<String>,
    json: bool,
    help: bool,
}

/// `playlog --part <a|b|c|d> --day <n> --place <text> --result ok|fail [--fps <n>] [--note <text>]
/// [--out <file>]`.
#[derive(Default)]
struct PlaylogOptions {
    part: Option<String>,
    day: Option<String>,
    place: Option<String>,
    result: Option<String>,
    fps: Option<String>,
    note: Option<String>,
    out: Option<PathBuf>,
    json: bool,
    help: bool,
}

common!(
    CheckOptions,
    BuildOptions,
    PlayOptions,
    SyncOptions,
    PlainOptions,
    HubOptions,
    DevOptions,
    CloudUploadOptions,
    ManifestOptions,
    PlaylogOptions,
);

/// Every flag a command may know, so one given to the wrong command can be named.
const VALUE_FLAGS: &[&str] = &[
    "--game",
    "--target",
    "--out",
    "--profile",
    "--address",
    "--name",
    "--peer",
    "--hub",
    "--prepared",
    "--version",
    "--commit",
    "--build-id",
    "--abi",
    "--last-sync",
    "--free",
    "--keep",
    "--server",
    "--user",
    "--device",
    "--os",
    "--install",
    "--package",
    "--sizes",
    "--part",
    "--day",
    "--place",
    "--result",
    "--fps",
    "--note",
];
const BOOL_FLAGS: &[&str] = &["--anyway", "--pair", "--with-prepared", "--android"];

/// What one command accepts: its flags, whether it takes an action, and how many more
/// positionals follow it.
struct Accepts<'a> {
    values: &'a [&'a str],
    bools: &'a [&'a str],
    action: bool,
    extra: usize,
}

/// The flags and positionals found, before they are put into a command's own struct.
#[derive(Default)]
struct Raw {
    json: bool,
    help: bool,
    action: Option<String>,
    positionals: Vec<String>,
    values: Vec<(String, String)>,
    bools: Vec<String>,
}

impl Raw {
    /// The last value given to `flag`, as the flat `set_value` took the last one.
    fn value(&self, flag: &str) -> Option<String> {
        self.values
            .iter()
            .rev()
            .find(|(name, _)| name == flag)
            .map(|(_, value)| value.clone())
    }

    fn has(&self, flag: &str) -> bool {
        self.bools.iter().any(|name| name == flag)
    }
}

fn scan(command: &str, args: &[String], accepts: Accepts<'_>) -> std::result::Result<Raw, String> {
    let mut raw = Raw::default();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if !arg.starts_with('-') {
            if accepts.action && raw.action.is_none() {
                raw.action = Some(arg.clone());
                index += 1;
                continue;
            }
            if raw.positionals.len() < accepts.extra {
                raw.positionals.push(arg.clone());
                index += 1;
                continue;
            }
            return Err(format!("unknown option {arg}\n{USAGE}"));
        }

        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_owned())),
            None => (arg.as_str(), None),
        };
        if flag == "--json" {
            if inline.is_some() {
                return Err(format!("unknown option {arg}\n{USAGE}"));
            }
            raw.json = true;
            index += 1;
            continue;
        }
        if flag == "--help" || flag == "-h" {
            if inline.is_some() {
                return Err(format!("unknown option {arg}\n{USAGE}"));
            }
            raw.help = true;
            index += 1;
            continue;
        }
        if accepts.bools.contains(&flag) {
            if inline.is_some() {
                return Err(format!("unknown option {arg}\n{USAGE}"));
            }
            raw.bools.push(flag.to_owned());
            index += 1;
            continue;
        }
        if accepts.values.contains(&flag) {
            let value = match inline {
                Some(value) => {
                    index += 1;
                    value
                }
                None => {
                    let value = args
                        .get(index + 1)
                        .ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))?
                        .clone();
                    index += 2;
                    value
                }
            };
            if flag == "--keep" && !matches!(value.as_str(), "relay" | "here") {
                return Err(format!(
                    "--keep takes relay or here
{USAGE}"
                ));
            }
            raw.values.push((flag.to_owned(), value));
            continue;
        }
        if VALUE_FLAGS.contains(&flag) || BOOL_FLAGS.contains(&flag) {
            return Err(format!("{command} does not take {flag}\n{USAGE}"));
        }
        return Err(format!("unknown option {arg}\n{USAGE}"));
    }
    Ok(raw)
}

fn keep(raw: &Raw) -> std::result::Result<Option<Keep>, String> {
    let mut chosen = None;
    for (flag, value) in &raw.values {
        if flag == "--keep" {
            chosen = Some(match value.as_str() {
                "relay" => Keep::Server,
                "here" => Keep::Local,
                _ => return Err(format!("--keep takes relay or here\n{USAGE}")),
            });
        }
    }
    Ok(chosen)
}

fn parse_check(command: &str, args: &[String]) -> std::result::Result<CheckOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: &["--game"],
            bools: &[],
            action: false,
            extra: 0,
        },
    )?;
    Ok(CheckOptions {
        game: raw.value("--game").map(PathBuf::from),
        json: raw.json,
        help: raw.help,
    })
}

fn parse_build(command: &str, args: &[String]) -> std::result::Result<BuildOptions, String> {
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

fn parse_play(command: &str, args: &[String]) -> std::result::Result<PlayOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: &["--profile", "--keep"],
            bools: &["--anyway"],
            action: false,
            extra: 0,
        },
    )?;
    Ok(PlayOptions {
        profile: raw.value("--profile"),
        keep: keep(&raw)?,
        anyway: raw.has("--anyway"),
        json: raw.json,
        help: raw.help,
    })
}

fn parse_sync(command: &str, args: &[String]) -> std::result::Result<SyncOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: &["--server", "--user", "--device", "--keep"],
            bools: &[],
            action: true,
            extra: 1,
        },
    )?;
    Ok(SyncOptions {
        server: raw.value("--server"),
        user: raw.value("--user"),
        device: raw.value("--device"),
        keep: keep(&raw)?,
        hub_action: raw.action,
        sync_arg: raw.positionals.into_iter().next(),
        json: raw.json,
        help: raw.help,
    })
}

fn parse_plain(command: &str, args: &[String]) -> std::result::Result<PlainOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: &[],
            bools: &[],
            action: false,
            extra: 0,
        },
    )?;
    Ok(PlainOptions {
        json: raw.json,
        help: raw.help,
    })
}

fn parse_hub(command: &str, args: &[String]) -> std::result::Result<HubOptions, String> {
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

fn parse_dev(command: &str, args: &[String]) -> std::result::Result<DevOptions, String> {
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

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn parse_cloud_upload(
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

fn parse_manifest(command: &str, args: &[String]) -> std::result::Result<ManifestOptions, String> {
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

fn parse_playlog(command: &str, args: &[String]) -> std::result::Result<PlaylogOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: &[
                "--part", "--day", "--place", "--result", "--fps", "--note", "--out",
            ],
            bools: &[],
            action: false,
            extra: 0,
        },
    )?;
    Ok(PlaylogOptions {
        part: raw.value("--part"),
        day: raw.value("--day"),
        place: raw.value("--place"),
        result: raw.value("--result"),
        fps: raw.value("--fps"),
        note: raw.value("--note"),
        out: raw.value("--out").map(PathBuf::from),
        json: raw.json,
        help: raw.help,
    })
}

/// `help` and unknown commands keep the old open parser: the command is reported after.
fn parse_other(command: &str, args: &[String]) -> std::result::Result<PlainOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: VALUE_FLAGS,
            bools: BOOL_FLAGS,
            action: false,
            extra: 0,
        },
    )?;
    Ok(PlainOptions {
        json: raw.json,
        help: raw.help,
    })
}

/// The options one command line asked for, in that command's own struct.
enum Command {
    Check(CheckOptions),
    Build(BuildOptions),
    Play(PlayOptions),
    Sync(SyncOptions),
    SteamAdd(PlainOptions),
    Hub(Box<HubOptions>),
    Fleet(PlainOptions),
    Dev(DevOptions),
    Manifest(ManifestOptions),
    Playlog(PlaylogOptions),
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    CloudUpload(CloudUploadOptions),
    Unknown(PlainOptions),
}

impl Command {
    fn help(&self) -> bool {
        match self {
            Command::Check(o) => o.help,
            Command::Build(o) => o.help,
            Command::Play(o) => o.help,
            Command::Sync(o) => o.help,
            Command::SteamAdd(o) => o.help,
            Command::Hub(o) => o.help,
            Command::Fleet(o) => o.help,
            Command::Dev(o) => o.help,
            Command::Manifest(o) => o.help,
            Command::Playlog(o) => o.help,
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            Command::CloudUpload(o) => o.help,
            Command::Unknown(o) => o.help,
        }
    }
}

struct Line {
    command: String,
    options: Command,
}

fn dispatch(command: &str, args: &[String]) -> std::result::Result<Command, String> {
    Ok(match command {
        "check" => Command::Check(parse_check(command, args)?),
        "build" => Command::Build(parse_build(command, args)?),
        "play" => Command::Play(parse_play(command, args)?),
        "sync" => Command::Sync(parse_sync(command, args)?),
        "steam-add" => Command::SteamAdd(parse_plain(command, args)?),
        "hub" => Command::Hub(Box::new(parse_hub(command, args)?)),
        "fleet" => Command::Fleet(parse_plain(command, args)?),
        "dev" => Command::Dev(parse_dev(command, args)?),
        "manifest" => Command::Manifest(parse_manifest(command, args)?),
        "playlog" => Command::Playlog(parse_playlog(command, args)?),
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        "cloud-upload" => Command::CloudUpload(parse_cloud_upload(command, args)?),
        _ => Command::Unknown(parse_other(command, args)?),
    })
}

fn parse(args: &[String]) -> std::result::Result<Line, String> {
    // `--json` and `--help` may come before the command, as they always could.
    let mut prefix = Vec::new();
    let mut command = String::new();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        match arg.as_str() {
            "--json" | "--help" | "-h" => {
                prefix.push(arg.clone());
                index += 1;
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown option {arg}\n{USAGE}"));
            }
            _ => {
                command = arg.clone();
                index += 1;
                break;
            }
        }
    }
    if command.is_empty() {
        if prefix.iter().any(|flag| flag == "--help" || flag == "-h") {
            return Ok(Line {
                command,
                options: Command::Unknown(PlainOptions {
                    json: prefix.iter().any(|flag| flag == "--json"),
                    help: true,
                }),
            });
        }
        return Err(USAGE.to_owned());
    }
    let mut rest = prefix;
    rest.extend_from_slice(&args[index..]);
    let options = dispatch(&command, &rest)?;
    Ok(Line { command, options })
}

/// Where `play` gets its relay: the save-relay setup on this machine (`Open`), or one the
/// caller built (`Fixed`, for tests).
#[derive(Clone, Copy)]
pub enum RelaySource<'a> {
    Open,
    Fixed(&'a dyn Relay),
}

/// What the commands run against: the machine's folders, the game, the relay and the streams.
pub struct Context<'a> {
    pub os: Os,
    pub var: &'a dyn Fn(&str) -> Option<String>,
    /// The player; `None` starts the one installed beside the launcher.
    pub game: Option<&'a dyn Game>,
    pub relay: RelaySource<'a>,
    pub stdin: &'a mut dyn BufRead,
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    /// Save sync's folders, credential store and network (desktop builds only).
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub sync: SyncEnv<'a>,
}

/// Run one command line against this machine and return the exit code.
pub fn run_process(args: Vec<String>) -> i32 {
    let var = |name: &str| std::env::var(name).ok();
    let stdin = std::io::stdin();
    let (mut stdin, mut out, mut err) = (stdin.lock(), std::io::stdout(), std::io::stderr());
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let creds = sync::real_credentials();
    let mut cx = Context {
        os: Os::current(),
        var: &var,
        game: None,
        relay: RelaySource::Open,
        stdin: &mut stdin,
        out: &mut out,
        err: &mut err,
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        sync: SyncEnv::real(&creds),
    };
    run(args, &mut cx)
}

/// Run one command line: the exit code, with its messages on `cx.out` and `cx.err`.
pub fn run(args: Vec<String>, cx: &mut Context<'_>) -> i32 {
    let line = match parse(&args) {
        Ok(line) => line,
        Err(usage) => {
            println!("{usage}");
            return 2;
        }
    };
    if line.options.help() || line.command == "help" {
        println!("{USAGE}");
        return 0;
    }

    match line.options {
        Command::Check(options) => {
            if options.game.is_none() {
                println!("--game <folder> is needed\n{USAGE}");
                return 2;
            }
            outcome(check(&options), &options, cx)
        }
        Command::Build(options) => {
            if options.game.is_none() {
                println!("--game <folder> is needed\n{USAGE}");
                return 2;
            }
            outcome(build(&options), &options, cx)
        }
        Command::Play(options) => outcome(play(&options, cx), &options, cx),
        Command::Sync(options) => {
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            {
                outcome(sync::command(&options, cx), &options, cx)
            }
            #[cfg(any(target_os = "android", target_os = "ios"))]
            {
                let _ = options;
                println!("{USAGE}");
                2
            }
        }
        Command::SteamAdd(options) => outcome(steam_add(&options), &options, cx),
        Command::Hub(options) => {
            let options = *options;
            outcome(hub_command(&options, cx), &options, cx)
        }
        Command::Fleet(options) => outcome(fleet_command(&options), &options, cx),
        Command::Dev(options) => outcome(dev_command(&options), &options, cx),
        Command::Manifest(options) => outcome(manifest_command(&options, cx), &options, cx),
        Command::Playlog(options) => outcome(playlog_command(&options, cx), &options, cx),
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        Command::CloudUpload(options) => outcome(cloud_upload(&options, cx), &options, cx),
        Command::Unknown(_) => {
            println!("{USAGE}");
            2
        }
    }
}

/// A command's result, with a failure printed the way that command's `--json` asks.
fn outcome<O: Common>(result: Result<i32>, options: &O, cx: &mut Context<'_>) -> i32 {
    match result {
        Ok(code) => code,
        Err(error) => fail(options, cx, &error, 1),
    }
}

/// Print `error` (its `code()` with `--json`) and give `exit`.
pub(crate) fn fail<O: Common>(options: &O, cx: &mut Context<'_>, error: &Error, exit: i32) -> i32 {
    let _ = if options.json() {
        writeln!(cx.out, "{{\"code\":\"{}\"}}", error.code())
    } else {
        writeln!(cx.err, "{error}")
    };
    exit
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn required_text<'a>(value: &'a Option<String>, label: &str) -> Result<&'a str> {
    value
        .as_deref()
        .filter(|text| !text.is_empty())
        .ok_or_else(|| Error::Config(format!("{label} is required")))
}

fn check(options: &CheckOptions) -> Result<i32> {
    let game = options
        .game
        .as_deref()
        .ok_or_else(|| Error::Env("--game <folder> is not set".into()))?;
    let folder = gamefolder::check(game)?;
    println!(
        "{} holds {} version {}",
        folder.root.display(),
        NAME,
        folder.version.name()
    );
    Ok(0)
}

fn build(options: &BuildOptions) -> Result<i32> {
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
    // Every build holds the recompiled game: by default it is made in the data root's
    // `prepared/` folder, never in a git work tree (nor at a path baked in at compile time).
    let out = options
        .out
        .clone()
        .unwrap_or_else(|| default_build_out(Os::current(), &vars));
    let dirs = AppDirs::new(&vars);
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
    if let Some(player) = prepare::finish_local_build(&dirs, &vars.home, &launcher, target, &out)? {
        println!("assembled {}", player.display());
    }
    prepare::save_game_folder(&dirs, &request.game.root)?;
    Ok(0)
}

/// Where `build` makes its output without `--out`: the data root's `prepared/` folder.
fn default_build_out(os: Os, vars: &Vars) -> PathBuf {
    AppDirs::for_os(os, vars).data_root().join("prepared")
}

/// The game folder `play` hands the player: the one `build` made (`default_build_out`), or
/// the local prepare the app saved, when it holds `analysis/main.bin`. A packed
/// `<folder>/game` keeps winning, as `player_env`'s order says.
fn play_game_root(os: Os, vars: &Vars, dirs: &AppDirs, launcher: &Path) -> Option<PathBuf> {
    if acnh_core::player_env::packed_game(os, launcher).is_some() {
        return None;
    }
    [
        default_build_out(os, vars),
        prepare::prepared_folder(os, dirs),
    ]
    .into_iter()
    .find(|folder| folder.join("analysis/main.bin").is_file())
}

/// The environment `play` starts the player with (`acnh_core::player_env`'s builder).
pub fn play_env(os: Os, vars: &Vars, launcher: &Path) -> Result<Vec<(String, String)>> {
    let dirs = AppDirs::for_os(os, vars);
    let game_root = play_game_root(os, vars, &dirs, launcher);
    acnh_core::player_env::player_env(os, &dirs, launcher, game_root)
}

fn play(options: &PlayOptions, cx: &mut Context<'_>) -> Result<i32> {
    let os = cx.os;
    let vars = Vars::from_lookup(os, cx.var)?;
    let dirs = AppDirs::for_os(os, &vars);
    let root = dirs.data_root();
    // Puts right an install a kill interrupted (the island may still sit in `install.old`).
    bundle::recover_install(&dirs.install())?;

    if let Some(id) = options.profile.as_deref() {
        let chosen = profile::by_id(id).ok_or_else(|| {
            Error::Config(format!(
                "unknown profile {id}: amd-handheld, strix-halo-tablet or desktop"
            ))
        })?;
        apply_profile(&root, chosen)?;
        writeln!(cx.out, "profile {}: {}", chosen.id, chosen.name)?;
    }

    // On the Mac the player is beside this executable in the one contained app.
    let launcher = std::env::current_exe().unwrap_or_default();
    let installed;
    let game: &dyn Game = match cx.game {
        Some(game) => game,
        None => {
            let path = assemble::player(os, &launcher, &dirs.install());
            installed = Player { program: path };
            &installed
        }
    };
    let opened;
    let relay: &dyn Relay = match cx.relay {
        RelaySource::Fixed(relay) => relay,
        RelaySource::Open => {
            opened = open_relay(cx)?;
            &*opened
        }
    };

    let save_dir = saves::save_dir(&root);
    let backups = saves::backups_dir(&root);
    // The one builder the app uses too (`acnh_core::player_env`).
    let env = play_env(os, &vars, &launcher)?;
    let guard = Guard {
        inner: relay,
        keep: options.keep,
        answer_push: false,
        anyway: options.anyway,
        backups: &backups,
        stopped: RefCell::new(None),
    };
    let ran = Ran {
        inner: game,
        code: Cell::new(None),
    };
    // The guard never reports a conflict upward, so `choose` is never asked.
    let choose = |_: &Sync| Keep::Local;
    match launch::play(&guard, &ran, &save_dir, &env, &choose) {
        Ok(played) => {
            report_sync(cx.out, "pull", &played.pulled)?;
            report_sync(cx.out, "push", &played.pushed)?;
            writeln!(cx.out, "game exited with {}", played.exit_code)?;
            // The game's own code never shares a number with the codes above.
            if played.exit_code != 0 {
                Ok(1)
            } else if played.pushed == Sync::Offline {
                // The island stays here; the same state `sync push` answers with 5.
                Ok(fail(options, cx, &Error::RelayUnreachable, 5))
            } else {
                Ok(0)
            }
        }
        Err(error) => match guard.stopped.take() {
            Some(Stop::Conflict {
                step: Step::Pull,
                server,
                local,
            }) => {
                let error = Error::Saves(
                    "the island changed here and on the relay: nothing was changed".into(),
                );
                if !options.json {
                    writeln!(
                        cx.out,
                        "Both have a newer island. The game was not started."
                    )?;
                    print_card(cx.out, "relay", &server)?;
                    print_card(cx.out, "here", &local)?;
                    writeln!(cx.out, "Run play again with --keep relay or --keep here.")?;
                }
                Ok(fail(options, cx, &error, 3))
            }
            Some(Stop::Conflict {
                step: Step::Push,
                server,
                local,
            }) => {
                let error = Error::Saves(
                    "the island changed on the relay while the game ran: it was not sent".into(),
                );
                if !options.json {
                    writeln!(
                        cx.out,
                        "The game ran (exit {}) and the island here was kept, but not sent: \
                         the relay changed meanwhile.",
                        ran.code.get().unwrap_or(0)
                    )?;
                    print_card(cx.out, "relay", &server)?;
                    print_card(cx.out, "here", &local)?;
                    writeln!(
                        cx.out,
                        "Settle it with: acnh-universal sync push --keep relay|here"
                    )?;
                }
                Ok(fail(options, cx, &error, 6))
            }
            Some(Stop::Held { device, since }) => {
                let error = Error::Saves(format!(
                    "the island is open on {device} since {since}: the game was not started \
                     (--anyway plays regardless)"
                ));
                Ok(fail(options, cx, &error, 4))
            }
            None if error == Error::RelayUnreachable => Ok(fail(options, cx, &error, 5)),
            None => Err(error),
        },
    }
}

/// The player, remembering the code it quit with (a failed push afterwards still reports it).
struct Ran<'a> {
    inner: &'a dyn Game,
    code: Cell<Option<i32>>,
}

impl Game for Ran<'_> {
    fn run(&self, env: &[(String, String)]) -> Result<i32> {
        let code = self.inner.run(env)?;
        self.code.set(Some(code));
        Ok(code)
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn open_relay(cx: &Context<'_>) -> Result<Box<dyn Relay>> {
    // An error opening save sync stops play: there is no quiet fall back to no sync.
    acnh_core::relay::open_or_off(&cx.sync.dirs()?, cx.sync.creds, cx.sync.transport.clone())
}

/// Android and the iPad get save sync through their own apps.
#[cfg(any(target_os = "android", target_os = "ios"))]
pub(crate) fn open_relay(_cx: &Context<'_>) -> Result<Box<dyn Relay>> {
    Ok(Box::new(RelayOff))
}

pub(crate) fn print_card(out: &mut dyn Write, side: &str, card: &savecard::SaveCard) -> Result<()> {
    let [saved, played] = savecard::side_by_side(card);
    let device = if card.device.is_empty() {
        "unknown device"
    } else {
        &card.device
    };
    writeln!(out, "  {side}: {device}, {saved}, {played}")?;
    Ok(())
}

/// Which relay step stopped.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Pull,
    Push,
}

/// Why a step stopped: it was told nothing about which island to keep.
pub(crate) enum Stop {
    Conflict {
        step: Step,
        server: savecard::SaveCard,
        local: savecard::SaveCard,
    },
    Held {
        device: String,
        since: String,
    },
}

/// The relay as `play` uses it: a conflict is answered only by `--keep`, a held island is
/// played only with `--anyway`; otherwise the step fails with the reason kept in `stopped`.
pub(crate) struct Guard<'a> {
    pub(crate) inner: &'a dyn Relay,
    pub(crate) keep: Option<Keep>,
    /// Whether `keep` also answers a push conflict. `play` leaves it off: a conflict after the
    /// game ran is never answered on its own (exit 6, settled with `sync push --keep`).
    pub(crate) answer_push: bool,
    pub(crate) anyway: bool,
    pub(crate) backups: &'a Path,
    pub(crate) stopped: RefCell<Option<Stop>>,
}

type Retry<'a> = &'a dyn Fn(Keep) -> Result<Sync>;

impl Guard<'_> {
    fn settle(&self, save_dir: &Path, step: Step, first: Sync, retry: Retry<'_>) -> Result<Sync> {
        let keep = match step {
            Step::Push if !self.answer_push => None,
            _ => self.keep,
        };
        match first {
            Sync::Conflict { server, local, .. } => match keep {
                Some(keep) => {
                    if keep == Keep::Server {
                        // The island here is about to be replaced: keep a copy of it first.
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|since| since.as_secs())
                            .unwrap_or(0);
                        acnh_core::backup::backup_before_replacing(
                            save_dir,
                            self.backups,
                            &acnh_core::backup::stamp(now),
                        )?;
                    }
                    retry(keep)
                }
                None => {
                    *self.stopped.borrow_mut() = Some(Stop::Conflict {
                        step,
                        server,
                        local,
                    });
                    Err(Error::Saves(
                        "the island changed here and on the relay".into(),
                    ))
                }
            },
            other => Ok(other),
        }
    }

    fn held(&self, result: Sync) -> Result<Sync> {
        match result {
            Sync::Held { device, since } => {
                *self.stopped.borrow_mut() = Some(Stop::Held {
                    device: device.clone(),
                    since,
                });
                Err(Error::Saves(format!("the island is open on {device}")))
            }
            other => Ok(other),
        }
    }
}

impl Relay for Guard<'_> {
    fn pull(&self, save_dir: &Path, _resolve: Option<Keep>) -> Result<Sync> {
        let (first, anyway) = match self.inner.pull(save_dir, None)? {
            Sync::Held { .. } if self.anyway => (self.inner.pull_anyway(save_dir, None)?, true),
            other => (other, false),
        };
        // A held island that also changed here is still a conflict, answered only by --keep.
        let settled = self.settle(save_dir, Step::Pull, first, &|keep| {
            if anyway {
                self.inner.pull_anyway(save_dir, Some(keep))
            } else {
                self.inner.pull(save_dir, Some(keep))
            }
        })?;
        self.held(settled)
    }

    fn push(&self, save_dir: &Path, _resolve: Option<Keep>) -> Result<Sync> {
        let first = self.inner.push(save_dir, None)?;
        self.settle(save_dir, Step::Push, first, &|keep| {
            self.inner.push(save_dir, Some(keep))
        })
    }

    fn pull_anyway(&self, save_dir: &Path, resolve: Option<Keep>) -> Result<Sync> {
        self.inner.pull_anyway(save_dir, resolve)
    }

    fn status(&self, save_dir: &Path) -> Result<launch::RelayStatus> {
        self.inner.status(save_dir)
    }
}

fn apply_profile(root: &Path, chosen: &profile::DeviceProfile) -> Result<()> {
    let path = root.join("config.ini");
    let mut config = if path.is_file() {
        Config::parse(&std::fs::read_to_string(&path)?)?
    } else {
        Config::default()
    };
    for (key, value) in chosen.settings {
        if config.get(key).is_none() {
            config.set(key, value);
        }
    }
    std::fs::create_dir_all(root)?;
    std::fs::write(path, config.to_text())?;
    Ok(())
}

pub(crate) fn report_sync(out: &mut dyn Write, step: &str, sync: &Sync) -> Result<()> {
    match sync {
        Sync::Done(message) | Sync::Resolved { message, .. } => writeln!(out, "{step}: {message}")?,
        Sync::Offline => writeln!(
            out,
            "{step}: the relay did not answer; the island stays here until it does"
        )?,
        Sync::Off => writeln!(out, "{step}: save sync is off")?,
        Sync::Held { .. } => writeln!(out, "{step}: held")?,
        Sync::Conflict { .. } => writeln!(out, "{step}: conflict")?,
    }
    Ok(())
}

fn steam_add(_options: &PlainOptions) -> Result<i32> {
    let os = Os::current();
    let vars = Vars::from_lookup(os, |name| std::env::var(name).ok())?;
    let exe = std::env::current_exe()?.with_file_name(if cfg!(windows) {
        "acnh-app.exe"
    } else {
        "acnh-app"
    });
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    // The same artwork the app writes: the game folder's icon when it has one (the folder the
    // launcher was set up with), else the project's own.
    let dirs = AppDirs::new(&vars);
    let game_folder = std::fs::read_to_string(dirs.config.join("launcher.ini"))
        .ok()
        .and_then(|text| acnh_core::config::Config::parse(&text).ok())
        .and_then(|config| config.get("game_folder").map(PathBuf::from));
    let written = steam::add_launcher(
        &vars,
        &dirs,
        &exe,
        appimage.as_deref(),
        NAME,
        game_folder.as_deref(),
        &steam::steam_running,
    )?;
    let paths = written
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    println!("added {NAME} to Steam ({paths})");
    Ok(0)
}

fn app_dirs() -> Result<AppDirs> {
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
    let published = hub::publish_build(
        builds,
        &install,
        target(options)?,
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

fn hub_command(options: &HubOptions, cx: &mut Context<'_>) -> Result<i32> {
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

fn fleet_command(_options: &PlainOptions) -> Result<i32> {
    let records = hub::read_fleet(&app_dirs()?)?;
    if records.is_empty() {
        println!("Only this device so far");
    }
    for record in records {
        println!("{}", fleet::to_line(&record)?);
    }
    Ok(0)
}

/// Show a dev command's message where its user looks: the library returns them, never prints.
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

/// The hidden `dev` commands the build scripts call (the old tools' replacements).
fn dev_command(options: &DevOptions) -> Result<i32> {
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

/// A checked `playlog` line's parts: what the writer needs, with the clock kept out.
struct PlaylogInput {
    part: String,
    day: u32,
    place: String,
    result: String,
    fps: Option<u32>,
    note: String,
}

fn required_playlog<'a>(
    value: Option<&'a str>,
    label: &str,
) -> std::result::Result<&'a str, String> {
    value
        .filter(|text| !text.is_empty())
        .ok_or_else(|| format!("{label} is required"))
}

/// Checks a `playlog` command line's values, refusing what M12's log cannot hold.
fn playlog_input(
    part: Option<&str>,
    day: Option<&str>,
    place: Option<&str>,
    result: Option<&str>,
    fps: Option<&str>,
    note: Option<&str>,
) -> std::result::Result<PlaylogInput, String> {
    let part = required_playlog(part, "--part <a|b|c|d>")?;
    if !matches!(part, "a" | "b" | "c" | "d") {
        return Err(format!("--part takes a, b, c or d (got {part})"));
    }
    let day_text = required_playlog(day, "--day <n>")?;
    let day = day_text
        .parse::<u32>()
        .map_err(|_| format!("--day takes a whole number from 0 to 99 (got {day_text})"))?;
    if day > 99 {
        return Err(format!(
            "--day takes a whole number from 0 to 99 (got {day_text})"
        ));
    }
    let place = required_playlog(place, "--place <text>")?;
    let result = required_playlog(result, "--result ok|fail")?;
    if !matches!(result, "ok" | "fail") {
        return Err(format!("--result takes ok or fail (got {result})"));
    }
    let fps = match fps {
        Some(text) => Some(text.parse::<u32>().map_err(|_| {
            format!("--fps takes a whole number of frames per second (got {text})")
        })?),
        None => None,
    };
    Ok(PlaylogInput {
        part: part.to_owned(),
        day,
        place: place.to_owned(),
        result: result.to_owned(),
        fps,
        note: note.unwrap_or("").to_owned(),
    })
}

/// A JSON string in quotes, with quotes, backslashes and control characters escaped.
fn playlog_json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// One `playlog.jsonl` line, without its newline: the clock is passed in so this is pure.
fn playlog_line(
    time: &str,
    part: &str,
    day: u32,
    place: &str,
    result: &str,
    fps: Option<u32>,
    note: &str,
) -> String {
    let fps = match fps {
        Some(fps) => fps.to_string(),
        None => "null".to_owned(),
    };
    format!(
        "{{\"time\":{},\"part\":{},\"day\":{},\"place\":{},\"result\":{},\"fps\":{},\"note\":{}}}",
        playlog_json_string(time),
        playlog_json_string(part),
        day,
        playlog_json_string(place),
        playlog_json_string(result),
        fps,
        playlog_json_string(note)
    )
}

/// The UTC calendar day for a count of days since 1970-01-01 (Howard Hinnant's civil algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year + if month <= 2 { 1 } else { 0 };
    (year, month as u32, day as u32)
}

/// The system clock as RFC 3339 UTC to the second, e.g. `2026-01-01T12:00:00Z`.
fn utc_rfc3339(time: SystemTime) -> String {
    let seconds = match time.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_secs() as i64,
        Err(error) => -(error.duration().as_secs() as i64),
    };
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = of_day / 3_600;
    let minute = (of_day % 3_600) / 60;
    let second = of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// `playlog`: appends one M12 evidence line to the log (SPEC.md M12), never rewriting it.
fn playlog_command(options: &PlaylogOptions, cx: &mut Context<'_>) -> Result<i32> {
    let input = match playlog_input(
        options.part.as_deref(),
        options.day.as_deref(),
        options.place.as_deref(),
        options.result.as_deref(),
        options.fps.as_deref(),
        options.note.as_deref(),
    ) {
        Ok(input) => input,
        Err(message) => {
            writeln!(cx.err, "{message}")?;
            return Ok(2);
        }
    };
    let line = playlog_line(
        &utc_rfc3339(SystemTime::now()),
        &input.part,
        input.day,
        &input.place,
        &input.result,
        input.fps,
        &input.note,
    );
    let out = options
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from("playlog.jsonl"));
    let mut file = OpenOptions::new().create(true).append(true).open(&out)?;
    writeln!(file, "{line}")?;
    Ok(0)
}

/// `manifest`: the one writer of a game folder's `manifest.json` (the staging scripts call it).
fn manifest_command(options: &ManifestOptions, cx: &mut Context<'_>) -> Result<i32> {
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

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn cloud_upload(options: &CloudUploadOptions, cx: &mut Context<'_>) -> Result<i32> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_line(args: &[&str]) -> Line {
        parse(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn each_command_keeps_its_own_flags_and_values() {
        match parse_line(&["check", "--json", "--game", "game"]).options {
            Command::Check(options) => {
                assert_eq!(options.game, Some(PathBuf::from("game")));
                assert!(options.json);
            }
            _ => panic!("check"),
        }
        match parse_line(&[
            "build", "--game", "game", "--target", "linux", "--out", "out",
        ])
        .options
        {
            Command::Build(options) => {
                assert_eq!(options.game, Some(PathBuf::from("game")));
                assert_eq!(options.target.as_deref(), Some("linux"));
                assert_eq!(options.out, Some(PathBuf::from("out")));
            }
            _ => panic!("build"),
        }
        match parse_line(&["play", "--profile", "desktop", "--keep", "here", "--anyway"]).options {
            Command::Play(options) => {
                assert_eq!(options.profile.as_deref(), Some("desktop"));
                assert_eq!(options.keep, Some(Keep::Local));
                assert!(options.anyway);
            }
            _ => panic!("play"),
        }
        match parse_line(&[
            "sync", "setup", "--server", "url", "--user", "me", "--device", "pc",
        ])
        .options
        {
            Command::Sync(options) => {
                assert_eq!(options.hub_action.as_deref(), Some("setup"));
                assert_eq!(options.server.as_deref(), Some("url"));
                assert_eq!(options.user.as_deref(), Some("me"));
                assert_eq!(options.device.as_deref(), Some("pc"));
            }
            _ => panic!("sync"),
        }
        match parse_line(&["sync", "sign-in", "dropbox"]).options {
            Command::Sync(options) => {
                assert_eq!(options.hub_action.as_deref(), Some("sign-in"));
                assert_eq!(options.sync_arg.as_deref(), Some("dropbox"));
            }
            _ => panic!("sync sign-in"),
        }
        match parse_line(&[
            "hub",
            "publish",
            "--out",
            "builds",
            "--install",
            "install",
            "--target",
            "linux",
            "--version",
            "3.0.2",
            "--commit",
            "abc",
        ])
        .options
        {
            Command::Hub(options) => {
                assert_eq!(options.action.as_deref(), Some("publish"));
                assert_eq!(options.out, Some(PathBuf::from("builds")));
                assert_eq!(options.install, Some(PathBuf::from("install")));
                assert_eq!(options.target.as_deref(), Some("linux"));
                assert_eq!(options.version.as_deref(), Some("3.0.2"));
                assert_eq!(options.commit.as_deref(), Some("abc"));
            }
            _ => panic!("hub publish"),
        }
        match parse_line(&[
            "hub",
            "serve",
            "--address",
            "127.0.0.1:1",
            "--name",
            "hub",
            "--hub",
            "mac",
            "--out",
            "builds",
            "--pair",
            "--prepared",
            "data",
        ])
        .options
        {
            Command::Hub(options) => {
                assert_eq!(options.action.as_deref(), Some("serve"));
                assert_eq!(options.address.as_deref(), Some("127.0.0.1:1"));
                assert_eq!(options.name.as_deref(), Some("hub"));
                assert_eq!(options.hub.as_deref(), Some("mac"));
                assert_eq!(options.out, Some(PathBuf::from("builds")));
                assert!(options.pair);
                assert_eq!(options.prepared, Some(PathBuf::from("data")));
            }
            _ => panic!("hub serve"),
        }
        match parse_line(&[
            "hub",
            "report",
            "--address",
            "127.0.0.1:1",
            "--name",
            "pc",
            "--peer",
            "hub",
            "--target",
            "windows",
            "--version",
            "3.0.2",
            "--build-id",
            "id",
            "--last-sync",
            "12",
            "--free",
            "34",
        ])
        .options
        {
            Command::Hub(options) => {
                assert_eq!(options.action.as_deref(), Some("report"));
                assert_eq!(options.peer.as_deref(), Some("hub"));
                assert_eq!(options.target.as_deref(), Some("windows"));
                assert_eq!(options.build_id.as_deref(), Some("id"));
                assert_eq!(options.last_sync.as_deref(), Some("12"));
                assert_eq!(options.free.as_deref(), Some("34"));
            }
            _ => panic!("hub report"),
        }
        match parse_line(&[
            "dev",
            "rust-licenses",
            "out",
            "--target",
            "android",
            "--package",
            "one",
            "--package",
            "two",
        ])
        .options
        {
            Command::Dev(options) => {
                assert_eq!(options.action.as_deref(), Some("rust-licenses"));
                assert_eq!(options.args, ["out"]);
                assert_eq!(options.target.as_deref(), Some("android"));
                assert_eq!(options.packages, ["one", "two"]);
            }
            _ => panic!("dev"),
        }
        match parse_line(&["dev", "fetch-zig", "host", "dest", "--android"]).options {
            Command::Dev(options) => {
                assert_eq!(options.args, ["host", "dest"]);
                assert!(options.android);
            }
            _ => panic!("dev fetch-zig"),
        }
        match parse_line(&[
            "manifest",
            "--out",
            "game",
            "--build-id",
            "id",
            "--abi",
            "1",
        ])
        .options
        {
            Command::Manifest(options) => {
                assert_eq!(options.out, Some(PathBuf::from("game")));
                assert_eq!(options.build_id.as_deref(), Some("id"));
                assert_eq!(options.abi.as_deref(), Some("1"));
            }
            _ => panic!("manifest"),
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        match parse_line(&[
            "cloud-upload",
            "--os",
            "linux",
            "--install",
            "install",
            "--prepared",
            "prepared",
            "--build-id",
            "id",
            "--abi",
            "1",
        ])
        .options
        {
            Command::CloudUpload(options) => {
                assert_eq!(options.os.as_deref(), Some("linux"));
                assert_eq!(options.install, Some(PathBuf::from("install")));
                assert_eq!(options.prepared, Some(PathBuf::from("prepared")));
                assert_eq!(options.build_id.as_deref(), Some("id"));
                assert_eq!(options.abi.as_deref(), Some("1"));
            }
            _ => panic!("cloud-upload"),
        }
        match parse_line(&["--json", "check", "--game", "game"]).options {
            Command::Check(options) => assert!(options.json),
            _ => panic!("global --json"),
        }
    }

    #[test]
    fn a_command_rejects_a_flag_that_belongs_to_another() {
        let cases: &[(&[&str], &str, &str)] = &[
            (&["check", "--target", "linux"], "check", "--target"),
            (&["build", "--anyway"], "build", "--anyway"),
            (&["play", "--game", "game"], "play", "--game"),
            (&["sync", "--pair"], "sync", "--pair"),
            (&["steam-add", "--game", "game"], "steam-add", "--game"),
            (&["hub", "--game", "game"], "hub", "--game"),
            (&["fleet", "--pair"], "fleet", "--pair"),
            (&["dev", "--pair"], "dev", "--pair"),
            (&["manifest", "--pair"], "manifest", "--pair"),
            (&["playlog", "--game", "game"], "playlog", "--game"),
            (&["check", "--part", "a"], "check", "--part"),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            (&["cloud-upload", "--pair"], "cloud-upload", "--pair"),
        ];
        for (args, command, flag) in cases {
            let error = parse(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
                .err()
                .unwrap_or_else(|| panic!("{args:?} was accepted"));
            assert!(
                error.starts_with(&format!(
                    "{command} does not take {flag}
"
                )),
                "{error}"
            );
        }
    }

    fn line_error(args: &[&str]) -> String {
        parse(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
            .err()
            .unwrap_or_else(|| panic!("{args:?} was accepted"))
    }

    #[test]
    fn inline_values_last_value_and_help_parse_as_before() {
        match parse_line(&["build", "--game=a", "--game", "b", "--target=linux"]).options {
            Command::Build(options) => {
                assert_eq!(options.game, Some(PathBuf::from("b")));
                assert_eq!(options.target.as_deref(), Some("linux"));
            }
            _ => panic!("build"),
        }
        match parse_line(&["play", "--keep=relay", "--keep", "here"]).options {
            Command::Play(options) => assert_eq!(options.keep, Some(Keep::Local)),
            _ => panic!("play"),
        }
        match parse_line(&["play", "--keep", "relay"]).options {
            Command::Play(options) => assert_eq!(options.keep, Some(Keep::Server)),
            _ => panic!("play"),
        }
        match parse_line(&["sync", "push", "--keep=here", "--json"]).options {
            Command::Sync(options) => {
                assert_eq!(options.hub_action.as_deref(), Some("push"));
                assert_eq!(options.keep, Some(Keep::Local));
                assert!(options.json);
            }
            _ => panic!("sync"),
        }
        match parse_line(&[
            "dev",
            "rust-licenses",
            "out",
            "--package=a",
            "--package",
            "b",
        ])
        .options
        {
            Command::Dev(options) => assert_eq!(options.packages, ["a", "b"]),
            _ => panic!("dev"),
        }
        for args in [
            &["--help"][..],
            &["-h"],
            &["check", "--help"],
            &["--help", "build"],
            &["fleet", "-h"],
        ] {
            assert!(parse_line(args).options.help(), "{args:?}");
        }
        assert!(!parse_line(&["check", "--game", "g"]).options.help());
        assert_eq!(line_error(&[]), USAGE);
        assert!(line_error(&["--json"]).starts_with("usage:"));
        assert!(line_error(&["--bogus"]).starts_with(
            "unknown option --bogus
"
        ));
        assert!(line_error(&["check", "--json=1"]).starts_with(
            "unknown option --json=1
"
        ));
        assert!(line_error(&["check", "x"]).starts_with(
            "unknown option x
"
        ));
    }

    #[test]
    fn keep_is_checked_where_it_is_scanned() {
        let text = "--keep takes relay or here
";
        assert!(line_error(&["play", "--keep", "bad", "--bogus"]).starts_with(text));
        assert!(line_error(&["play", "--keep=bad", "--game"]).starts_with(text));
        assert!(line_error(&["help", "--keep", "bad"]).starts_with(text));
        assert!(line_error(&["bogus", "--keep=bad"]).starts_with(text));
    }

    #[test]
    fn missing_values_keep_their_error_text() {
        let error = parse(&["check".to_owned(), "--game".to_owned()])
            .err()
            .unwrap();
        assert!(error.starts_with("--game needs a value"), "{error}");
        let error = parse(&["play".to_owned(), "--keep".to_owned(), "neither".to_owned()])
            .err()
            .unwrap();
        assert!(error.starts_with("--keep takes relay or here"), "{error}");
    }

    #[test]
    fn the_default_build_folder_is_under_the_data_root() {
        let vars = Vars::from_lookup(Os::current(), |name| match name {
            "HOME" | "USERPROFILE" => Some("/home/player".to_owned()),
            "LOCALAPPDATA" | "APPDATA" => Some("/home/player/AppData".to_owned()),
            _ => None,
        })
        .unwrap();
        let out = default_build_out(Os::current(), &vars);
        assert!(
            out.starts_with(AppDirs::for_os(Os::current(), &vars).data_root()),
            "{out:?}"
        );
        assert!(out.ends_with("prepared"));
        assert!(!out.starts_with(env!("CARGO_MANIFEST_DIR")));
    }

    #[test]
    fn playlog_lines_keep_the_keys_in_order() {
        let line = playlog_line(
            "2026-01-01T12:00:00Z",
            "b",
            3,
            "Nook's Cranny",
            "ok",
            Some(30),
            "",
        );
        assert_eq!(
            line,
            "{\"time\":\"2026-01-01T12:00:00Z\",\"part\":\"b\",\"day\":3,\"place\":\"Nook's Cranny\",\"result\":\"ok\",\"fps\":30,\"note\":\"\"}"
        );
    }

    #[test]
    fn playlog_lines_write_a_null_fps_when_absent() {
        let line = playlog_line("2026-01-01T12:00:00Z", "a", 1, "Tent", "ok", None, "");
        assert!(line.contains("\"fps\":null,"), "{line}");
        assert!(!line.contains("\"fps\":0,"), "{line}");
    }

    #[test]
    fn playlog_lines_escape_quotes_backslashes_and_newlines() {
        let line = playlog_line(
            "2026-01-01T12:00:00Z",
            "c",
            7,
            "Concert",
            "ok",
            Some(30),
            "a \"quote\", a \\ and a\nnewline",
        );
        assert!(
            line.contains("\"note\":\"a \\\"quote\\\", a \\\\ and a\\nnewline\""),
            "{line}"
        );
        assert!(!line.contains("a\nnewline"), "{line}");
    }

    #[test]
    fn playlog_refuses_a_part_outside_a_to_d() {
        let error = playlog_input(Some("e"), Some("1"), Some("Tent"), Some("ok"), None, None)
            .err()
            .unwrap();
        assert!(error.contains("--part"), "{error}");
    }

    #[test]
    fn playlog_refuses_a_day_that_is_not_a_whole_number() {
        for day in ["1.5", "-1", "later", "100"] {
            let error = playlog_input(Some("a"), Some(day), Some("Tent"), Some("ok"), None, None)
                .err()
                .unwrap_or_else(|| panic!("{day} was accepted"));
            assert!(error.contains("--day"), "{error}");
        }
    }

    #[test]
    fn playlog_refuses_an_empty_place() {
        let error = playlog_input(Some("a"), Some("1"), Some(""), Some("ok"), None, None)
            .err()
            .unwrap();
        assert!(error.contains("--place"), "{error}");
    }

    #[test]
    fn playlog_refuses_a_result_other_than_ok_or_fail() {
        let error = playlog_input(
            Some("a"),
            Some("1"),
            Some("Tent"),
            Some("maybe"),
            None,
            None,
        )
        .err()
        .unwrap();
        assert!(error.contains("--result"), "{error}");
    }

    #[test]
    fn the_time_is_rfc_3339_utc_to_the_second() {
        assert_eq!(
            utc_rfc3339(UNIX_EPOCH + std::time::Duration::from_secs(1_767_268_800)),
            "2026-01-01T12:00:00Z"
        );
    }
}
