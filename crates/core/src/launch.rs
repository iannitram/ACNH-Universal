//! Play (SPEC.md M6): pull the island, start the game with the device profile, wait for it to
//! quit, push the island. save-relay does the syncing (through `Relay`, implemented by
//! `relay.rs` once save-relay's library is linked); the game is started through `Game`; both
//! are traits so the flow is tested with fakes. Copied from iannitram/totk-universal's
//! `launch` (MIT) by its issue.

use crate::error::{Error, Result};
use crate::savecard::SaveCard;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What one save-relay pull or push did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sync {
    /// Done (pulled, pushed, or nothing to do); the message is save-relay's.
    Done(String),
    /// A conflict was settled and the other side retained as a history entry.
    Resolved { message: String, backup: String },
    /// The configured relay is unreachable: refuse the pull or retry the push later.
    Offline,
    /// Sync is not configured.
    Off,
    /// Another device has the island open.
    Held { device: String, since: String },
    /// Both sides changed since the last sync; nothing was touched.
    Conflict {
        server: SaveCard,
        local: SaveCard,
        backup: Option<String>,
    },
}

/// Status before play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayStatus {
    Ready,
    RelayNewer(SaveCard),
    LocalNewer,
    Held { device: String, since: String },
    Unavailable,
    Conflict { server: SaveCard, local: SaveCard },
    Off,
}

/// The player's answer to a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    Server,
    Local,
}

/// save-relay, as the launcher uses it.
pub trait Relay {
    fn pull(&self, save_dir: &Path, resolve: Option<Keep>) -> Result<Sync>;
    fn push(&self, save_dir: &Path, resolve: Option<Keep>) -> Result<Sync>;
    /// Pull although another device holds the island. `resolve` answers a conflict, as in
    /// `pull`: a held island that also changed here is still a conflict.
    fn pull_anyway(&self, save_dir: &Path, resolve: Option<Keep>) -> Result<Sync> {
        self.pull(save_dir, resolve)
    }
    fn status(&self, _save_dir: &Path) -> Result<RelayStatus> {
        Ok(RelayStatus::Ready)
    }
}

/// No relay is set up on this device: every step is `Off`, which plays on with the island
/// here (`play`).
pub struct RelayOff;

impl Relay for RelayOff {
    fn pull(&self, _save_dir: &Path, _resolve: Option<Keep>) -> Result<Sync> {
        Ok(Sync::Off)
    }

    fn push(&self, _save_dir: &Path, _resolve: Option<Keep>) -> Result<Sync> {
        Ok(Sync::Off)
    }

    fn status(&self, _save_dir: &Path) -> Result<RelayStatus> {
        Ok(RelayStatus::Off)
    }
}

/// The built game (the player, started with `NX_DATA_ROOT` set to the data root).
pub trait Game {
    /// Start the game with `env` added and wait until it quits; Ok with its exit code.
    fn run(&self, env: &[(String, String)]) -> Result<i32>;
}

/// The built player on this device, run as a child process until it quits.
pub struct Player {
    pub program: PathBuf,
}

impl Game for Player {
    fn run(&self, env: &[(String, String)]) -> Result<i32> {
        let status = Command::new(&self.program)
            .envs(env.iter().map(|(name, value)| (name, value)))
            .status()
            .map_err(|error| {
                Error::Io(format!("cannot start {}: {error}", self.program.display()))
            })?;
        // No exit code means a signal ended it: not a clean quit.
        Ok(status.code().unwrap_or(1))
    }
}

/// What a play session did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Played {
    pub pulled: Sync,
    pub exit_code: i32,
    pub pushed: Sync,
}

/// The play flow: `relay.pull`; on `Conflict` ask `choose` and pull again with its answer;
/// `Offline` refuses play; `Off` plays without syncing. Then `game.run(env)`, then
/// `relay.push` (a conflict asks again). A
/// relay error before the game starts stops the flow (the game does not start); a push error
/// is returned after the game has quit.
///
/// A pull that synced writes this device's "playing here" mark on the relay, and only a push
/// clears it (save-relay M11). So once the pull has synced, a `Release` guard owns the mark until
/// the final push has run: a game that fails to start, any error in between, or a panic still
/// pushes once on the way out (#773). That push cannot upload a save the player never touched:
/// the saves are the ones just pulled, so save-relay finds nothing to send (Noop) and only clears
/// the mark. It is best effort; its own failure is logged and the start error is returned.
pub fn play(
    relay: &dyn Relay,
    game: &dyn Game,
    save_dir: &Path,
    env: &[(String, String)],
    choose: &dyn Fn(&Sync) -> Keep,
) -> Result<Played> {
    let pulled = sync_step(|resolve| relay.pull(save_dir, resolve), choose)?;
    match &pulled {
        Sync::Offline => return Err(Error::RelayUnreachable),
        Sync::Held { .. } | Sync::Conflict { .. } => {
            return Err(Error::Saves("the island is not ready to play".into()))
        }
        _ => {}
    }
    let mut release = Release::new(relay, save_dir);
    let exit_code = game.run(env)?;
    let pushed = sync_step(|resolve| relay.push(save_dir, resolve), choose);
    // The final push ran (synced, deferred or failed): it is the release; never push twice.
    release.disarm();
    let pushed = pushed?;
    Ok(Played {
        pulled,
        exit_code,
        pushed,
    })
}

fn sync_step<F>(mut step: F, choose: &dyn Fn(&Sync) -> Keep) -> Result<Sync>
where
    F: FnMut(Option<Keep>) -> Result<Sync>,
{
    match step(None)? {
        conflict @ Sync::Conflict { .. } => {
            let choice = choose(&conflict);
            step(Some(choice))
        }
        other => Ok(other),
    }
}

/// Owns this device's "playing here" mark between a pull that synced and the final push: dropped
/// while still armed (an early return or a panic), it pushes once with no conflict answer, which
/// clears the mark when the saves are unchanged (save-relay's only public way to clear it; its
/// `clear_mark` is private at the pinned rev) and touches nothing on a conflict. Best effort: an
/// error, a conflict or a panic from that push is logged, never returned.
struct Release<'a> {
    relay: &'a dyn Relay,
    save_dir: &'a Path,
    armed: bool,
}

impl<'a> Release<'a> {
    fn new(relay: &'a dyn Relay, save_dir: &'a Path) -> Self {
        Self {
            relay,
            save_dir,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for Release<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // A panic here while already unwinding would abort the process: catch it.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.relay.push(self.save_dir, None)
        }));
        match outcome {
            Ok(Ok(Sync::Done(_) | Sync::Resolved { .. } | Sync::Off)) => {}
            Ok(Ok(other)) => log::warn!(
                "the game did not finish; releasing the island left it as it was: {other:?}"
            ),
            Ok(Err(error)) => log::warn!(
                "the game did not finish; could not release the island on the relay: {error}"
            ),
            Err(_) => {
                log::warn!("the game did not finish; releasing the island on the relay panicked")
            }
        }
    }
}
