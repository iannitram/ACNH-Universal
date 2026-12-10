//! Background worker thread executing outbound [`crate::vm::first_run::Request`] side effects.
//!
//! Runs filesystem scans, native folder dialogs, UDP/TCP hub discovery, six-digit pairing,
//! local `acnh_core::prepare` builds, Dropbox cloud downloads, and Steam shortcut registration off
//! the Slint UI thread, sending [`crate::vm::first_run::Event`] updates back over `mpsc` channels.

use super::cloud_install::cloud_download_and_sync;
use super::device;
use super::folder_picker::{drive_roots, pick_folder_native};
use super::steam::add_steam;
use crate::vm::first_run::{Event, PairFailed, Request};
use crate::vm::settings::{SettingsVm, PROFILE_KEY};
use acnh_core::platform::{AppDirs, Os, Vars};
use acnh_core::{gamefolder, hub, prepare, profile};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};

fn save_launcher_values(dirs: &AppDirs, values: &[(&str, &str)]) -> acnh_core::Result<()> {
    let path = dirs.config.join("launcher.ini");
    let mut config = match std::fs::read_to_string(&path) {
        Ok(text) => acnh_core::config::Config::parse(&text)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
        Err(e) => return Err(e.into()),
    };
    for &(key, value) in values {
        if value.contains(['\r', '\n']) {
            return Err(acnh_core::Error::Config(format!(
                "{key} must be a single line"
            )));
        }
        config.set(key, value);
    }
    std::fs::create_dir_all(&dirs.config)?;
    acnh_core::platform::atomic_write(&path, config.to_text().as_bytes())
}
fn safe_error(error: acnh_core::Error, home: &Path) -> String {
    match error {
        acnh_core::Error::WrongVersion { .. } => {
            "Supported versions are 3.0.2, 3.0.3, 2.0.7, and 1.0.0.".into()
        }
        acnh_core::Error::BadGameFolder(reason) if reason.contains(" is missing") => reason,
        other => prepare::redact(&other.to_string(), home),
    }
}
/// The pull's result as an event: `Ok(None)` the player and the game are here, `Ok(Some(why))`
/// the player only.
fn pull_event(result: Result<Option<String>, String>) -> Event {
    Event::Pulled(result)
}
/// Pull the prepared game after the player (M11). `None`: the game is here and the device has
/// all it needs; `Some(message)`: the hub could not give it, with what to tell the owner.
fn pull_game(
    addr: std::net::SocketAddr,
    dirs: &AppDirs,
    id: &str,
    name: &str,
    cancelled: &AtomicU8,
) -> Option<String> {
    let os = Os::current();
    let free = crate::fleet_report::free_bytes(dirs);
    let cancel = || cancelled.load(Ordering::SeqCst) != 0;
    match hub::pull_hub_prepared_desktop(addr, dirs, id, name, os, free, &cancel) {
        Ok(_) => {
            let player = acnh_core::assemble::player(
                os,
                &std::env::current_exe().unwrap_or_default(),
                &dirs.install(),
            );
            let builds = crate::build_actions::BuildActions {
                dirs: dirs.clone(),
                os,
            };
            (!builds.has_game_here(&player))
                .then(|| "The game from the hub could not be verified on this device.".into())
        }
        Err(error) => {
            // Only the hub's own "no data" answer (its closed connection at the handshake,
            // mapped in core) says there is no game; a refused or cut connection is a retry.
            let text = error.to_string();
            Some(if text.contains("free space") {
                "There is not enough free space on this device for the game.".into()
            } else if text.contains("cancelled") {
                "Game download cancelled. Retry to continue where it stopped.".into()
            } else if text.contains("prepared data is not available") {
                "This hub has no prepared game for this device.".into()
            } else {
                "The game download from the hub was interrupted. Retry to continue where it stopped."
                    .into()
            })
        }
    }
}
/// The words for a pairing attempt that ended without a pairing.
fn pair_failed(error: acnh_core::Error, home: &Path) -> PairFailed {
    match hub::pair_failure(&error) {
        hub::PairFailure::Mismatch | hub::PairFailure::Cancelled => PairFailed::Mismatch,
        hub::PairFailure::Expired => PairFailed::Expired,
        hub::PairFailure::Busy => {
            PairFailed::Other("The hub is pairing another device. Try again in a moment.".into())
        }
        hub::PairFailure::Closed => PairFailed::Other(
            "Pairing is not on at the hub. Turn the hub on in its Fleet page, then Retry.".into(),
        ),
        hub::PairFailure::Update => PairFailed::Other(
            "Update this device to pair: the hub and this device run different versions.".into(),
        ),
        hub::PairFailure::Other => PairFailed::Other(format!(
            "Pairing did not finish: {}",
            prepare::redact(&error.to_string(), home)
        )),
    }
}

/// One pairing attempt with the hub at `addr` (numeric comparison, #822): the digits go to the
/// page through `show` (as `Event::PairDigits`), the person's answer comes back on `answers`, and only after the
/// hub's own Accept are the hub and its address saved. `cancelled` (Back) stops the wait.
pub(super) fn pair(
    addr: std::net::SocketAddr,
    name: &str,
    dirs: &AppDirs,
    show: &dyn Fn(Event),
    answers: Receiver<bool>,
    cancelled: &AtomicU8,
    home: &Path,
) -> Event {
    let result = (|| {
        let id = device(dirs).map_err(|e| pair_failed(e, home))?;
        let pairing = hub::DevicePairing::connect(addr, dirs, &id, name, Os::current())
            .map_err(|e| pair_failed(e, home))?;
        show(Event::PairDigits(pairing.digits().to_owned()));
        let accept = match answers.recv_timeout(hub::PAIR_WAIT) {
            Ok(accept) => accept,
            Err(RecvTimeoutError::Timeout) => {
                let _ = pairing.finish(false, &|| true);
                return Err(PairFailed::Expired);
            }
            Err(RecvTimeoutError::Disconnected) => false,
        };
        pairing
            .finish(accept, &|| cancelled.load(Ordering::SeqCst) != 0)
            .map_err(|e| pair_failed(e, home))?;
        save_launcher_values(
            dirs,
            &[("hub_name", name), ("hub_address", &addr.to_string())],
        )
        .map_err(|_| PairFailed::Other("Could not save the paired hub address".into()))
    })();
    Event::Paired(result)
}

pub(super) fn run(
    request: Request,
    dirs: &AppDirs,
    vars: &Vars,
    sender: &Sender<(u64, Event)>,
    generation: u64,
    cancelled: &AtomicU8,
) -> Event {
    match request {
        Request::Folders(root) => {
            if root.as_os_str().is_empty() && cfg!(windows) {
                return Event::Folders(drive_roots(|p| p.is_dir()));
            }
            let mut folders = std::fs::read_dir(root)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| {
                    e.file_type()
                        .ok()
                        .filter(|t| t.is_dir() && !t.is_symlink())
                        .map(|_| e.path())
                })
                .collect::<Vec<PathBuf>>();
            folders.sort();
            Event::Folders(folders)
        }
        Request::Check(path) => Event::Checked(
            gamefolder::check(&path)
                .map(|g| g.version.name().into())
                .map_err(|e| safe_error(e, &vars.home)),
        ),
        Request::Discover => Event::Hubs(
            hub::discover(3000)
                .map(|hubs| {
                    hubs.into_iter()
                        .filter(|hub| hub.targets.contains(&Os::current()))
                        .collect()
                })
                .map_err(|e| safe_error(e, &vars.home)),
        ),
        Request::Connect(addr) => Event::Connected(
            hub::TcpTransport::connect(addr)
                .map(|_| ())
                .map_err(|_| "Hub could not be reached".into()),
        ),
        Request::Pull(addr, name) => pull_event(
            (|| {
                std::fs::create_dir_all(&dirs.data)?;
                let id = device(dirs)?;
                if Os::current() == Os::Android {
                    let game_dir = crate::build_actions::BuildActions {
                        dirs: dirs.clone(),
                        os: Os::Android,
                    }
                    .pull_android_prepared(
                        addr,
                        &id,
                        &name,
                        &dirs.data,
                        u64::MAX,
                    )?;
                    if !crate::build_actions::BuildActions::android_game_installed(&game_dir) {
                        return Err(acnh_core::Error::Build(
                            "the installed Android game could not be verified".into(),
                        ));
                    }
                    return Ok(None);
                }
                // The same staging folder every time: a pull that was cut continues from
                // the chunks it already has.
                let staged = hub::resume_dir(dirs)?;
                let bundle = hub::pull_hub(addr, dirs, &id, &name, Os::current(), &staged)?;
                if cancelled
                    .compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    return Err(acnh_core::Error::Build("download cancelled".into()));
                }
                crate::build_actions::BuildActions {
                    dirs: dirs.clone(),
                    os: Os::current(),
                }
                .install_bundle(&bundle, &staged)?;
                hub::report_hub_build(addr, dirs, &id, &name, &bundle)?;
                // The player is in place. The prepared game comes next (M11); a hub with none
                // for this device leaves the player alone and says so, and the wizard offers
                // the local preparation instead. A cancel during the prepared pull keeps its
                // stage for the retry, so it is armed afresh here.
                cancelled.store(0, Ordering::SeqCst);
                Ok(pull_game(addr, dirs, &id, &name, cancelled))
            })()
            .map_err(|e| safe_error(e, &vars.home)),
        ),
        Request::Build(path) => Event::Finished(
            (|| {
                let target = Os::current();
                let request = prepare::local_request(
                    dirs,
                    &vars.home,
                    gamefolder::check(&path)?,
                    target,
                    prepare::prepared_folder(target, dirs),
                    // The Mac's one contained app goes to Dropbox, as the hub's Prepare does.
                    target == Os::Mac,
                )?;
                let out = prepare::prepare(&request, &mut |stage| {
                    let _ = sender.send((generation, Event::Stage(stage)));
                })?;
                if cancelled
                    .compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    return Err(acnh_core::Error::Build("preparation cancelled".into()));
                }
                let launcher = prepare::read_settings(&dirs.config.join("launcher.ini"))?;
                let (_player, warnings) =
                    prepare::finish_local_build(dirs, &vars.home, &launcher, target, &out)?;
                for warning in warnings {
                    eprintln!("warning: {warning}");
                }
                prepare::save_game_folder(dirs, &path)?;
                Ok(())
            })()
            .map_err(|e| safe_error(e, &vars.home)),
        ),
        Request::Finish { profile, steam } => Event::FinishedSetup {
            steam: steam.is_some(),
            result: (|| {
                let selected = profile::builtin()
                    .get(profile)
                    .ok_or_else(|| acnh_core::Error::Config("Unknown device profile".into()))?;
                SettingsVm::new(dirs.data_root(), selected).apply_profile()?;
                // Settings starts with this profile from now on.
                save_launcher_values(dirs, &[(PROFILE_KEY, selected.id)])?;
                if let Some(folder) = steam {
                    add_steam(vars, dirs, Some(&folder))?;
                }
                Ok(())
            })()
            .map_err(|error| safe_error(error, &vars.home)),
        },
        Request::CloudDownloadAndSync => Event::CloudSyncFinished(
            cloud_download_and_sync(dirs, &vars.home, sender, generation, cancelled)
                .map_err(|e| safe_error(e, &vars.home)),
        ),
        Request::SystemPickFolder(start) => Event::SystemPicked(pick_folder_native(&start)),
        Request::CopyLog(_) => unreachable!("clipboard stays on the window thread"),
        Request::Pair(..) | Request::PairAnswer(_) => {
            unreachable!("pairing runs in `pair`, with the person's answer")
        }
    }
}

pub(super) fn os_slug(os: Os) -> &'static str {
    match os {
        Os::Linux => "linux",
        Os::Windows => "windows",
        Os::Mac => "macos",
        Os::Android => "android",
        Os::Ios => "ios",
    }
}

/// Bring the island down once, then leave this device not marked as playing: a pull writes
/// this device's playing mark and starts a play session, and no game ran, so a push (as a quit
/// would do) ends both. What did not sync is returned as a note for the player; the game
/// itself is installed either way.
pub(super) fn sync_island(
    relay: &dyn acnh_core::launch::Relay,
    save_dir: &Path,
    home: &Path,
) -> Option<String> {
    use acnh_core::launch::Sync;
    let note = |sync: Sync| {
        match sync {
        Sync::Done(_) | Sync::Resolved { .. } => None,
        Sync::Offline => Some(
            "The cloud folder could not be reached, so your island was not synced. It syncs the next time you play online.".to_owned(),
        ),
        Sync::Off => Some("Save sync is off, so your island was not synced.".to_owned()),
        Sync::Held { device, .. } => Some(format!(
            "Your island is open on {device}, so it was not synced. Close the game there, then choose Play anyway here."
        )),
        Sync::Conflict { .. } => Some(
            "Your island changed here and in the cloud. Nothing was overwritten; you choose which to keep when you play.".to_owned(),
        ),
    }
    };
    let failed = |error: acnh_core::Error| {
        Some(format!(
            "Your island was not synced: {}",
            prepare::redact(&error.to_string(), home)
        ))
    };
    match relay.pull(save_dir, None) {
        Ok(pulled @ (Sync::Done(_) | Sync::Resolved { .. })) => {
            let _ = pulled;
            match relay.push(save_dir, None) {
                Ok(pushed) => note(pushed),
                Err(error) => failed(error),
            }
        }
        Ok(other) => note(other),
        Err(error) => failed(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    use crate::first_run::FirstRun;
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    use std::sync::mpsc;

    // A fake hub on loopback: pairs once, then serves the player build, the build report and,
    // when `prepared` is given, the prepared game for this machine's own target.
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    fn pulled_event(prepared: Option<&Path>) -> (Event, FirstRun, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let vars = |name: &str| Vars {
            home: root.path().join(format!("{name}-home")),
            data: root.path().join(format!("{name}-data")),
            config: root.path().join(format!("{name}-config")),
        };
        let (hub_dirs, client_vars) = (AppDirs::new(&vars("hub")), vars("client"));
        let client_dirs = AppDirs::new(&client_vars);
        let os = Os::current();
        let published = root.path().join("player");
        let player = acnh_core::assemble::player(os, Path::new(""), &published);
        std::fs::create_dir_all(player.parent().unwrap()).unwrap();
        std::fs::write(&player, b"synthetic player").unwrap();
        let builds = root.path().join("builds");
        hub::publish_build(&builds, &published, os, "3.0.2", "synthetic").unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let first = FirstRun::new(client_vars.clone());
        let pairing = std::sync::Mutex::new(hub::PairingSession::new());
        let event = std::thread::scope(|s| {
            s.spawn(|| owner_accepts(&pairing));
            let worker = s.spawn(|| {
                // Pairing, the bundle, its report and the prepared game.
                for _ in 0..4 {
                    let (stream, _) = listener.accept().unwrap();
                    let mut transport = hub::TcpTransport::from_stream(stream).unwrap();
                    let _ = hub::serve_request(
                        &mut transport,
                        &hub_dirs,
                        &builds,
                        prepared,
                        &[os],
                        Some(&pairing),
                    );
                }
            });
            let id = device(&client_dirs).unwrap();
            hub::pair_hub(addr, &client_dirs, &id, "hub", os, &mut |_| true).unwrap();
            let (sender, _receiver) = mpsc::channel();
            let event = run(
                Request::Pull(addr, "hub".into()),
                &client_dirs,
                &client_vars,
                &sender,
                0,
                &AtomicU8::new(0),
            );
            worker.join().unwrap();
            event
        });
        (event, first, root)
    }

    /// The hub's owner presses Codes match for the first device that waits (within ten
    /// seconds; an attempt the device ended first may never be seen waiting).
    fn owner_accepts(pairing: &std::sync::Mutex<hub::PairingSession>) -> Option<String> {
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(10) {
            let waiting = pairing.lock().unwrap().waiting();
            if let Some(waiting) = waiting {
                pairing.lock().unwrap().answer(waiting.id, true);
                return Some(waiting.digits);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        None
    }

    /// `pair` against a hub on loopback whose owner presses Codes match, with the device's
    /// answer `accept`: the event and the device's folders. The page and the hub showed the
    /// same digits.
    fn paired_event(accept: bool) -> (Event, AppDirs, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let dirs = |name: &str| {
            AppDirs::new(&Vars {
                home: root.path().join(format!("{name}-home")),
                data: root.path().join(format!("{name}-data")),
                config: root.path().join(format!("{name}-config")),
            })
        };
        let (hub_dirs, client_dirs) = (dirs("hub"), dirs("client"));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let pairing = std::sync::Mutex::new(hub::PairingSession::new());
        let (sender, receiver) = std::sync::mpsc::channel();
        let (answer, answers) = std::sync::mpsc::channel();
        let builds = root.path().join("builds");
        let event = std::thread::scope(|s| {
            let owner = s.spawn(|| owner_accepts(&pairing));
            s.spawn(|| {
                let (stream, _) = listener.accept().unwrap();
                let mut transport = hub::TcpTransport::from_stream(stream).unwrap();
                let _ = hub::serve_request(
                    &mut transport,
                    &hub_dirs,
                    &builds,
                    None,
                    &[],
                    Some(&pairing),
                );
            });
            // The page shows the digits, and the person answers.
            let page = s.spawn(move || {
                let (_, event) = receiver.recv().unwrap();
                let Event::PairDigits(digits) = event else {
                    panic!("{event:?}");
                };
                answer.send(accept).unwrap();
                digits
            });
            let event = pair(
                addr,
                "hub",
                &client_dirs,
                &|event| sender.send((0, event)).unwrap(),
                answers,
                &AtomicU8::new(0),
                Path::new("/fake"),
            );
            let shown = page.join().unwrap();
            assert_eq!(shown.len(), 6);
            if let Some(on_hub) = owner.join().unwrap() {
                assert_eq!(on_hub, shown, "the two screens differ");
            }
            event
        });
        (event, client_dirs, root)
    }

    #[test]
    fn codes_match_pairs_and_saves_the_hub_only_after_the_hubs_answer() {
        let (event, dirs, _root) = paired_event(true);
        assert!(matches!(event, Event::Paired(Ok(()))), "{event:?}");
        assert_eq!(hub::read_peers(&dirs).unwrap()[0].device, "hub");
        let text = std::fs::read_to_string(dirs.config.join("launcher.ini")).unwrap();
        assert!(text.contains("hub_name"), "{text}");
    }

    #[test]
    fn back_on_the_digits_pairs_nothing_and_saves_nothing() {
        let (event, dirs, _root) = paired_event(false);
        assert!(
            matches!(event, Event::Paired(Err(PairFailed::Mismatch))),
            "{event:?}"
        );
        assert!(hub::read_peers(&dirs).unwrap().is_empty());
        assert!(!dirs.config.join("launcher.ini").exists());
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    #[test]
    fn pull_brings_the_player_and_the_prepared_game_and_first_run_is_no_longer_needed() {
        let source = tempfile::tempdir().unwrap();
        let target = acnh_core::hub::prepared_root(source.path(), Os::current());
        std::fs::create_dir_all(target.join("analysis")).unwrap();
        std::fs::write(target.join("analysis/main.bin"), b"synthetic analysis").unwrap();
        std::fs::write(target.join("romfs.pak"), b"synthetic romfs").unwrap();
        std::fs::write(target.join("spirv.pak"), b"synthetic shaders").unwrap();
        let (event, first, _root) = pulled_event(Some(source.path()));
        assert!(matches!(event, Event::Pulled(Ok(None))), "{event:?}");
        // The player and the game are both in place, so the wizard does not come back.
        assert!(!first.needed());
        assert!(first
            .dirs
            .install()
            .join("game/analysis/main.bin")
            .is_file());
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    #[test]
    fn pull_from_a_hub_with_no_prepared_game_keeps_the_player_and_says_so() {
        let (event, first, _root) = pulled_event(None);
        let Event::Pulled(Ok(Some(why))) = event else {
            panic!("{event:?}");
        };
        assert!(why.contains("no prepared game"), "{why}");
        assert!(first.needed());
    }

    #[test]
    fn finish_saves_the_chosen_profile_for_settings() {
        let root = tempfile::tempdir().unwrap();
        let vars = Vars {
            home: root.path().into(),
            data: root.path().join("data"),
            config: root.path().join("config"),
        };
        let dirs = AppDirs::new(&vars);
        let (sender, _receiver) = std::sync::mpsc::channel();
        let event = run(
            Request::Finish {
                profile: 1,
                steam: None,
            },
            &dirs,
            &vars,
            &sender,
            0,
            &AtomicU8::new(0),
        );
        assert!(
            matches!(event, Event::FinishedSetup { result: Ok(()), .. }),
            "{event:?}"
        );
        let desktop = profile::by_id("desktop").unwrap();
        assert_eq!(
            crate::vm::settings::saved_profile(&dirs.config, desktop).id,
            profile::builtin()[1].id
        );
    }

    #[test]
    fn launcher_values_preserve_existing_settings() {
        let root = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(&Vars {
            home: root.path().into(),
            data: root.path().join("data"),
            config: root.path().join("config"),
        });
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(dirs.config.join("launcher.ini"), "other = kept\n").unwrap();
        save_launcher_values(&dirs, &[("game_folder", "/example/game")]).unwrap();
        let text = std::fs::read_to_string(dirs.config.join("launcher.ini")).unwrap();
        let config = acnh_core::config::Config::parse(&text).unwrap();
        assert_eq!(config.get("other"), Some("kept"));
        assert_eq!(config.get("game_folder"), Some("/example/game"));
    }

    #[test]
    fn folder_errors_name_missing_file_and_allowed_versions() {
        let home = Path::new("/fake");
        let message = safe_error(
            acnh_core::Error::WrongVersion {
                found: "unknown".into(),
            },
            home,
        );
        for version in ["3.0.2", "3.0.3", "2.0.7", "1.0.0"] {
            assert!(message.contains(version));
        }
        let message = safe_error(
            acnh_core::Error::BadGameFolder("exefs/sdk is missing".into()),
            home,
        );
        assert!(message.contains("exefs/sdk"));
    }

    struct ScriptedRelay {
        pull: std::sync::Mutex<Option<acnh_core::Result<acnh_core::launch::Sync>>>,
        pushes: std::sync::atomic::AtomicUsize,
    }
    impl ScriptedRelay {
        fn new(pull: acnh_core::Result<acnh_core::launch::Sync>) -> Self {
            Self {
                pull: std::sync::Mutex::new(Some(pull)),
                pushes: Default::default(),
            }
        }
    }
    impl acnh_core::launch::Relay for ScriptedRelay {
        fn pull(
            &self,
            _: &Path,
            _: Option<acnh_core::launch::Keep>,
        ) -> acnh_core::Result<acnh_core::launch::Sync> {
            self.pull.lock().unwrap().take().unwrap()
        }
        fn push(
            &self,
            _: &Path,
            _: Option<acnh_core::launch::Keep>,
        ) -> acnh_core::Result<acnh_core::launch::Sync> {
            self.pushes.fetch_add(1, Ordering::SeqCst);
            Ok(acnh_core::launch::Sync::Done("pushed".into()))
        }
    }

    #[test]
    fn a_pulled_island_is_pushed_back_to_clear_the_playing_mark() {
        use acnh_core::launch::Sync;
        let relay = ScriptedRelay::new(Ok(Sync::Done("pulled".into())));
        assert_eq!(sync_island(&relay, Path::new("/s"), Path::new("/h")), None);
        assert_eq!(relay.pushes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_island_that_did_not_sync_is_told_not_called_a_success() {
        use acnh_core::launch::Sync;
        let held = ScriptedRelay::new(Ok(Sync::Held {
            device: "deck".into(),
            since: "now".into(),
        }));
        let note = sync_island(&held, Path::new("/s"), Path::new("/h")).unwrap();
        assert!(note.contains("deck"));
        assert_eq!(held.pushes.load(Ordering::SeqCst), 0);
        let offline = ScriptedRelay::new(Ok(Sync::Offline));
        assert!(sync_island(&offline, Path::new("/s"), Path::new("/h"))
            .unwrap()
            .contains("could not be reached"));
        let broken = ScriptedRelay::new(Err(acnh_core::Error::Saves("boom".into())));
        assert!(sync_island(&broken, Path::new("/s"), Path::new("/h"))
            .unwrap()
            .contains("not synced"));
    }
}
