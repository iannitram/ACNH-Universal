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

#[macro_use]
mod options;
mod build;
mod check;
mod cloud;
mod dev;
mod hub;
mod plain;
mod play;
mod playlog;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod sync;

use acnh_core::launch::{Game, Relay};
use acnh_core::platform::{AppDirs, Os, Vars};
use acnh_core::{Error, Result};
use std::io::{BufRead, Write};
use std::path::Path;

use self::build::{build, parse_build, BuildOptions};
use self::check::{check, parse_check, CheckOptions};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use self::cloud::{cloud_upload, parse_cloud_upload, CloudUploadOptions};
use self::cloud::{manifest_command, parse_manifest, ManifestOptions};
use self::dev::{dev_command, parse_dev, DevOptions};
use self::hub::{hub_command, parse_hub, HubOptions};
use self::options::{parse_sync, Common, SyncOptions};
use self::plain::{fleet_command, parse_other, parse_plain, steam_add, PlainOptions};
use self::play::{parse_play, play, PlayOptions};
use self::playlog::{parse_playlog, playlog_command, PlaylogOptions};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use crate::sync::SyncEnv;

pub(crate) use self::play::open_relay;
// What only `sync.rs` (not built for Android or iOS) reaches through the crate root.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) use self::options::Options;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) use self::play::{print_card, report_sync, Guard, Stop};

/// Canonical multi-line usage and exit-code summary printed on `--help` or invalid invocations.
pub(crate) const USAGE: &str = "usage: acnh-universal check|build|play|sync|steam-add|hub|fleet|cloud-upload|manifest|playlog\n\
play [--profile <id>] [--keep relay|here] [--anyway]\n\
playlog --part <a|b|c|d> --day <n> --place <text> --result ok|fail [--fps <n>] [--note <text>] [--out <file>]\n\
sync setup --server <url> --user <name> [--device <name>] (app password on standard input)\n\
sync sign-in gdrive|dropbox | sync status | sync off | sync push [--keep relay|here]\n\
cloud-upload --os linux --install <folder> --prepared <folder> --build-id <id> --abi <abi>\n\
manifest --out <game folder> --build-id <id> --abi <abi> (writes manifest.json: every file's path, size and SHA-256)\n\
exit codes: play 3 conflict, 4 held, 5 relay unreachable, 6 push conflict after the game ran; the game's own failure is 1\n\
hub publish --out <builds> --version <game version> [--target <os>] [--install <folder>] [--commit <id>]\n\
hub serve --address <ip:port> --name <hub> --hub <role> --out <builds> [--pair] [--prepared <data>; Linux and Windows data in <data>/linux and <data>/windows; without it, a Strix Halo or desktop hub shares the game build made here] (--pair shows each device that asks to pair with its six digits and asks y/n)\n\
hub pair --address <ip:port> --name <device> --peer <hub> [--target <os>] (shows six digits and asks y/n: do they match the hub's?)\n\
hub pull --address <ip:port> --name <device> --peer <hub> [--target <os>] [--prepared <private-data-root> | --with-prepared (Linux, Windows: also install the prepared game)]\n\
hub report --address <ip:port> --name <device> --peer <hub> --target <os> --version <version> --build-id <id> --last-sync <seconds> --free <bytes>";

/// User-facing game title shared by `check` output and Steam shortcut registration (`steam-add`).
pub(crate) const NAME: &str = "Animal Crossing: New Horizons";

/// Where `play` gets its relay: the save-relay setup on this machine (`Open`), or one the
/// caller built (`Fixed`, for tests).
#[derive(Clone, Copy)]
pub enum RelaySource<'a> {
    /// Open the configured `save-relay` account from disk and system credentials on demand.
    Open,
    /// Use an injected [`Relay`] implementation (for deterministic tests).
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
        sync: SyncEnv::real(&*creds),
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

/// Require a non-empty string flag (`--server`, `--user`, etc.), returning [`Error::Config`] when
/// omitted or blank.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn required_text<'a>(value: &'a Option<String>, label: &str) -> Result<&'a str> {
    value
        .as_deref()
        .filter(|text| !text.is_empty())
        .ok_or_else(|| Error::Config(format!("{label} is required")))
}

/// The environment `play` starts the player with (`acnh_core::player_env`'s builder). A game
/// an older `build` left in its old folder moves into the prepared folder first (#834).
pub fn play_env(os: Os, vars: &Vars, launcher: &Path) -> Result<Vec<(String, String)>> {
    let dirs = AppDirs::for_os(os, vars);
    acnh_core::prepare::adopt_old_build_folder(os, &dirs)?;
    let game_root = self::play::play_game_root(os, &dirs, launcher);
    acnh_core::player_env::player_env(os, &dirs, launcher, game_root)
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
    /// Whether `--help` or `-h` was requested anywhere on this command line.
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

/// Parsed subcommand name paired with its strongly typed [`Command`] flag payload.
struct Line {
    command: String,
    options: Command,
}

/// Route `command` to its subcommand-specific flag parser so each subcommand enforces its own
/// allowed flag set.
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

/// Strip leading global flags (`--json`, `--help`, `-h`) that precede the subcommand token, then
/// forward the combined arguments into [`dispatch`] so global flags work in either position.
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

#[cfg(test)]
mod tests {
    use super::*;

    use acnh_core::launch::Keep;
    use std::path::PathBuf;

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
                error.starts_with(&format!("{command} does not take {flag}\n")),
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
        assert!(line_error(&["--bogus"]).starts_with("unknown option --bogus\n"));
        assert!(line_error(&["check", "--json=1"]).starts_with("unknown option --json=1\n"));
        assert!(line_error(&["check", "x"]).starts_with("unknown option x\n"));
    }

    #[test]
    fn keep_is_checked_where_it_is_scanned() {
        let text = "--keep takes relay or here\n";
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
}
