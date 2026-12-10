//! `acnh-universal play [--profile <id>] [--keep relay|here] [--anyway]`, with the relay guard
//! and the save-card helpers that `sync push` shares.

use acnh_core::assemble;
use acnh_core::bundle;
use acnh_core::config::Config;
#[cfg(any(target_os = "android", target_os = "ios"))]
use acnh_core::launch::RelayOff;
use acnh_core::launch::{self, Game, Keep, Player, Relay, Sync};
use acnh_core::platform::{AppDirs, Os, Vars};
use acnh_core::prepare;
use acnh_core::profile;
use acnh_core::savecard;
use acnh_core::saves;
use acnh_core::{Error, Result};
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::options::{scan, Accepts};
use crate::{Context, RelaySource};

/// Parsed flags for `acnh-universal play [--profile <id>] [--keep relay|here] [--anyway]`.
#[derive(Default)]
pub(crate) struct PlayOptions {
    /// Optional built-in device profile (`amd-handheld`, `strix-halo-tablet`, or `desktop`) whose
    /// missing keys are seeded into `config.ini` before launch (`--profile`).
    pub(crate) profile: Option<String>,
    /// Pre-authorized resolution for a pull save conflict (`--keep relay` or `--keep here`); never
    /// applied automatically to a post-game push conflict.
    pub(crate) keep: Option<Keep>,
    /// Override a remote active-session lock and pull/play regardless (`--anyway`).
    pub(crate) anyway: bool,
    /// Emit machine-readable JSON error codes on failure (`--json`).
    pub(crate) json: bool,
    /// Print CLI usage and exit 0 (`--help` / `-h`).
    pub(crate) help: bool,
}

common!(PlayOptions);

/// Parse arguments for `play`, accepting `--profile`, `--keep relay|here`, and `--anyway`.
pub(crate) fn parse_play(
    command: &str,
    args: &[String],
) -> std::result::Result<PlayOptions, String> {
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
        keep: crate::options::keep(&raw)?,
        anyway: raw.has("--anyway"),
        json: raw.json,
        help: raw.help,
    })
}

/// The game folder `play` hands the player: this device's prepared folder
/// (`prepare::prepared_folder`, where `build` and the launcher's Prepare both make it), when it
/// holds `analysis/main.bin`. A packed `<folder>/game` keeps winning, as `player_env`'s order
/// says.
pub(crate) fn play_game_root(os: Os, dirs: &AppDirs, launcher: &Path) -> Option<PathBuf> {
    if acnh_core::player_env::packed_game(os, launcher).is_some() {
        return None;
    }
    Some(prepare::prepared_folder(os, dirs))
        .filter(|folder| folder.join("analysis/main.bin").is_file())
}

/// Execute `acnh-universal play` (used directly by the Steam Game Mode shortcut and CLI scripts):
/// recover any interrupted bundle install, seed `--profile` defaults if asked, pull the latest
/// island save under [`Guard`], run the recompiled player, and push the updated island on exit.
///
/// Distinct exit codes let non-interactive callers tell save-sync states apart from crashes:
/// - `0`: game exited cleanly and save sync succeeded (or is turned off);
/// - `1`: runtime setup error or the game itself exited non-zero;
/// - `3`: pull save conflict without `--keep relay|here` (game not started);
/// - `4`: island lock held by another device without `--anyway` (game not started);
/// - `5`: configured save relay could not be reached on pull or post-game push;
/// - `6`: post-game push conflicted because the relay changed while playing (local save kept).
pub(crate) fn play(options: &PlayOptions, cx: &mut Context<'_>) -> Result<i32> {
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
            opened = crate::open_relay(cx)?;
            &*opened
        }
    };

    let save_dir = saves::save_dir(&root);
    let backups = saves::backups_dir(&root);
    // The one builder the app uses too (`acnh_core::player_env`).
    let env = crate::play_env(os, &vars, &launcher)?;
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
                Ok(crate::fail(options, cx, &Error::RelayUnreachable, 5))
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
                Ok(crate::fail(options, cx, &error, 3))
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
                Ok(crate::fail(options, cx, &error, 6))
            }
            Some(Stop::Held { device, since }) => {
                let error = Error::Saves(format!(
                    "the island is open on {device} since {since}: the game was not started \
                     (--anyway plays regardless)"
                ));
                Ok(crate::fail(options, cx, &error, 4))
            }
            None if error == Error::RelayUnreachable => Ok(crate::fail(options, cx, &error, 5)),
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

/// Open the desktop `save-relay` client (or `RelayOff` when unconfigured), failing hard on broken
/// credentials rather than silently launching without save sync.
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

/// Format one side (`"relay"` or `"here"`) of a save-conflict comparison for terminal output.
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
    /// Resolve a [`Sync::Conflict`] when `--keep` authorizes it (backing up the local save first
    /// whenever the remote save will overwrite it), or record [`Stop::Conflict`] and abort so data
    /// is never silently clobbered.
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

    /// Convert an unapproved [`Sync::Held`] lock into [`Stop::Held`] so `play` exits 4 instead of
    /// launching concurrently with another device.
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

/// Seed missing `config.ini` settings from `chosen` without overwriting keys the player already
/// customized on disk.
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

/// Print a single human-readable summary line for a completed `pull` or `push` [`Sync`] outcome.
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
