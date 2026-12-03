//! Runs first-run requests off the window thread.
use crate::relay_setup::{PageView, RelayRunner, RelaySettings, RelaySetup};
use crate::vm::first_run::{Event, FirstRunVm, Request, Step};
use crate::vm::settings::SettingsVm;
use crate::vm::Nav;
use acnh_core::platform::{AppDirs, Os, Vars};
use acnh_core::{gamefolder, hub, prepare, profile};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc,
};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct FirstRun {
    pub vm: FirstRunVm,
    dirs: AppDirs,
    vars: Vars,
    sender: Sender<(u64, Event)>,
    receiver: Receiver<(u64, Event)>,
    generation: u64,
    active: Option<Request>,
    cancelled: Arc<AtomicU8>,
    cancelling_build: bool,
    relay: RelayRunner,
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    clipboard: Option<arboard::Clipboard>,
}
/// A physical keyboard key for whichever text field is open: the first run's save sync step
/// while the first run is up, else Settings' sign-in pages. True when a field took the key;
/// false leaves it to the controller map. This runs before the controller map, so letters
/// and digits reach the field.
pub fn route_text(
    first: &mut FirstRun,
    first_open: bool,
    relay: &mut RelaySettings,
    text: &str,
) -> bool {
    if first_open {
        first.text_key(text)
    } else {
        relay.text_key(text)
    }
}

/// Save sync setup as this machine has it.
pub fn system_relay_setup() -> Arc<dyn RelaySetup> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    if let Some(setup) = crate::relay_setup::SystemSetup::system() {
        return Arc::new(setup);
    }
    Arc::new(crate::relay_setup::Unavailable)
}

impl FirstRun {
    pub fn new(vars: Vars) -> Self {
        Self::with_relay(vars, system_relay_setup())
    }

    /// The first run with save sync setup given (a fake in tests).
    pub fn with_relay(vars: Vars, setup: Arc<dyn RelaySetup>) -> Self {
        let dirs = AppDirs::new(&vars);
        let (sender, receiver) = mpsc::channel();
        let mut vm = FirstRunVm::new(vars.home.clone());
        let cpu = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        let detected = profile::detect(&cpu);
        vm.profile = profile::builtin()
            .iter()
            .position(|item| item.id == detected.id)
            .unwrap_or(vm.profile);
        vm.relay_available = setup.available();
        vm.relay_set_up = setup.account().is_some();
        // A prepared game can exist only on Linux (`cloud-upload` makes none for the others),
        // and only Dropbox has the uploader.
        vm.cloud_game_offered = vm.relay_available && Os::current() == Os::Linux;
        vm.steam_game_mode = Os::current() == Os::Linux && acnh_core::steam::in_game_mode();
        vm.steam_applicable = Os::current() == Os::Linux
            && !vm.steam_game_mode
            && acnh_core::steam::userdata_roots(&vars)
                .iter()
                .any(|p| p.is_dir());
        Self {
            vm,
            dirs,
            vars,
            sender,
            receiver,
            generation: 0,
            active: None,
            cancelled: Arc::new(AtomicU8::new(0)),
            cancelling_build: false,
            relay: RelayRunner::new(setup),
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            clipboard: None,
        }
    }
    pub fn needed(&self) -> bool {
        if self.dirs.config.join("first-run-complete").is_file() {
            return false;
        }
        let launcher = std::env::current_exe().unwrap_or_default();
        let player = acnh_core::assemble::player(Os::current(), &launcher, &self.dirs.install());
        if !player.is_file() {
            return true;
        }
        let builds = crate::build_actions::BuildActions {
            dirs: self.dirs.clone(),
            os: Os::current(),
        };
        !builds.has_game_here(&player)
    }
    pub fn complete(&self) -> std::io::Result<()> {
        use std::io::Write;

        std::fs::create_dir_all(&self.dirs.config)?;
        let mut marker = tempfile::NamedTempFile::new_in(&self.dirs.config)?;
        marker.write_all(b"1\n")?;
        marker.as_file().sync_all()?;
        marker.persist(self.dirs.config.join("first-run-complete"))?;
        Ok(())
    }
    pub fn can_cancel(&self) -> bool {
        matches!(
            self.active.as_ref(),
            Some(
                Request::Build(_)
                    | Request::Pull(..)
                    | Request::Connect(_)
                    | Request::Discover
                    | Request::CloudDownloadAndSync
            )
        ) && self.cancelled.load(Ordering::SeqCst) == 0
    }
    pub fn nav(&mut self, nav: Nav) {
        if nav == Nav::Back && self.vm.busy {
            match self.active.as_ref() {
                Some(Request::Build(_) | Request::Pull(..) | Request::CloudDownloadAndSync) => {
                    if self.cancelling_build {
                        return;
                    }
                    if self
                        .cancelled
                        .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok()
                    {
                        self.cancelling_build = true;
                        self.vm.message =
                            "Waiting for the current work to finish before cancelling.".into();
                    } else {
                        self.vm.message = "Installing the completed build; please wait.".into();
                    }
                }
                Some(Request::Connect(_)) | Some(Request::Discover) => {
                    self.generation += 1;
                    self.active = None;
                    self.vm.busy = false;
                    self.vm.handle(Nav::Back);
                }
                _ => {}
            }
            return;
        }
        self.vm.handle(nav);
        self.dispatch();
    }
    pub fn click(&mut self, index: usize) {
        self.vm.activate(index);
        self.dispatch();
    }
    /// A key typed on a physical keyboard while a text field is open.
    pub fn text_key(&mut self, text: &str) -> bool {
        if self.vm.step != Step::Relay || !crate::relay_setup::text_key(&mut self.vm.relay, text) {
            return false;
        }
        self.dispatch();
        true
    }
    pub fn pump(&mut self) -> bool {
        let relay = self.relay.pump(&mut self.vm.relay);
        let relay_any = relay.is_some();
        if let Some(outcome) = relay {
            self.vm.relay_outcome(outcome);
        }
        let events: Vec<_> = self.receiver.try_iter().collect();
        let any = !events.is_empty() || relay_any;
        for (generation, event) in events {
            if generation != self.generation {
                continue;
            }
            let final_event = !matches!(event, Event::Stage(_) | Event::Progress(_));
            if self.cancelling_build {
                if final_event {
                    let cloud = matches!(self.active, Some(Request::CloudDownloadAndSync));
                    let pulled = matches!(self.active.as_ref(), Some(Request::Pull(..)));
                    self.cancelling_build = false;
                    self.active = None;
                    self.vm.busy = false;
                    if cloud {
                        self.vm.cloud_cancelled();
                    } else {
                        self.vm.message = if pulled {
                            "Game download cancelled. Retry to continue where it stopped.".into()
                        } else {
                            "Setup cancelled. Finished preparation stages are kept.".into()
                        };
                        self.vm.step = Step::FindGame;
                        self.vm.focus = 0;
                    }
                }
            } else {
                if final_event {
                    self.active = None;
                }
                self.vm.event(event);
            }
        }
        self.dispatch();
        any
    }
    /// What the guided page draws for the step the first run is on. The save sync step shows
    /// its own focus (a key of the keyboard while it is open) and its own message.
    pub fn page(&self) -> PageView {
        let relay = self.vm.step == Step::Relay;
        let progress = if self.vm.step == Step::GetBuild && self.vm.progress >= 0 {
            self.vm.progress
        } else if self.vm.step == Step::GetBuild {
            self.vm
                .stage
                .and_then(|stage| acnh_core::recipe::STAGES.iter().position(|s| *s == stage))
                .map(|n| (n * 100 / 7) as i32)
                .unwrap_or(0)
        } else {
            -1
        };
        PageView {
            heading: "Guided setup".into(),
            title: format!("Step {} of 6\n{}", self.vm.step_number(), self.vm.title()),
            options: self.vm.options(),
            focus: self.vm.focus_index(),
            busy: self.vm.busy,
            message: if relay {
                self.vm.relay.message.clone()
            } else {
                self.vm.message.clone()
            },
            cancel_available: self.can_cancel() || (relay && self.vm.relay.busy()),
            keypad: self.vm.keypad_open(),
            columns: self.vm.columns(),
            editor: relay && self.vm.relay.keyboard_open(),
            progress,
        }
    }

    pub fn done(&self) -> bool {
        self.vm.step == Step::Done
    }
    fn dispatch(&mut self) {
        self.relay.dispatch(&mut self.vm.relay);
        let Some(request) = self.vm.take_request() else {
            return;
        };
        if let Request::CopyLog(text) = request {
            self.vm.message = if self.copy_log(text) {
                "Log copied.".into()
            } else {
                "Clipboard unavailable.".into()
            };
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        self.active = Some(request.clone());
        self.cancelled = Arc::new(AtomicU8::new(0));
        let cancelled = Arc::clone(&self.cancelled);
        let dirs = self.dirs.clone();
        let vars = self.vars.clone();
        let sender = self.sender.clone();
        thread::spawn(move || {
            let event = run(request, &dirs, &vars, &sender, generation, &cancelled);
            let _ = sender.send((generation, event));
        });
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    fn copy_log(&mut self, text: String) -> bool {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard
            .as_mut()
            .is_some_and(|clipboard| clipboard.set_text(text).is_ok())
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    fn copy_log(&mut self, _text: String) -> bool {
        false
    }
}
/// The machine's own name as a short, plain label ("deck", "macbook") for the hub's device list.
fn friendly_host() -> String {
    let label: String = acnh_core::machine::machine_name()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(24)
        .collect::<String>()
        .to_ascii_lowercase();
    if label.is_empty() {
        "device".into()
    } else {
        label
    }
}

pub(crate) fn device(dirs: &AppDirs) -> acnh_core::Result<String> {
    let path = dirs.config.join("hub-device");
    if let Ok(name) = std::fs::read_to_string(&path) {
        return Ok(name.trim().to_owned());
    }
    std::fs::create_dir_all(&dirs.config)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    // The hub lists paired devices by this name: the machine's own name leads it.
    let name = format!(
        "{}-{:x}",
        friendly_host(),
        (stamp ^ u128::from(std::process::id())) & 0xffff_ffff
    );
    acnh_core::platform::atomic_write(&path, name.as_bytes())?;
    Ok(name)
}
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
fn run(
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
        Request::Pair(addr, name, code) => Event::Paired(
            device(dirs)
                .and_then(|id| hub::pair_hub(addr, dirs, &id, &name, &code, Os::current()))
                .map_err(|_| "Codes did not match".to_owned())
                .and_then(|_| {
                    save_launcher_values(
                        dirs,
                        &[("hub_name", &name), ("hub_address", &addr.to_string())],
                    )
                    .map_err(|_| "Could not save the paired hub address".into())
                }),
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
                prepare::finish_local_build(dirs, &vars.home, &launcher, target, &out)?;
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
                if let Some(folder) = steam {
                    add_steam(vars, dirs, &folder)?;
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
    }
}

fn os_slug(os: Os) -> &'static str {
    match os {
        Os::Linux => "linux",
        Os::Windows => "windows",
        Os::Mac => "macos",
        Os::Android => "android",
        Os::Ios => "ios",
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn cloud_download_and_sync(
    dirs: &AppDirs,
    home: &Path,
    sender: &Sender<(u64, Event)>,
    generation: u64,
    cancelled: &AtomicU8,
) -> acnh_core::Result<Option<String>> {
    let sr_vars = save_relay::platform::PathVars::current()
        .map_err(|e| acnh_core::Error::Saves(e.to_string()))?;
    let sr_dirs = save_relay::platform::AppDirs::from_vars(&sr_vars);
    let creds = save_relay::creds::KeyringStore::new();
    let transport = Arc::new(save_relay::http::UreqTransport::new());
    let relay = acnh_core::relay::open(&sr_dirs, &creds, transport)?
        .ok_or_else(|| acnh_core::Error::Saves("Save sync is not set up. Sign in first.".into()))?;
    std::fs::create_dir_all(&dirs.data)?;
    let mut last = u8::MAX;
    let mut watch = |done: u64, total: u64| {
        if cancelled.load(Ordering::SeqCst) != 0 {
            return false;
        }
        if let Some(percent) = (done.min(total) * 100).checked_div(total) {
            let percent = percent as u8;
            if percent != last {
                last = percent;
                let _ = sender.send((generation, Event::Progress(percent)));
            }
        }
        true
    };
    let game_dir = acnh_core::relay::download_game_from_relay_watched(
        &relay,
        &dirs.data,
        &dirs.data.join("game"),
        crate::fleet_report::free_bytes(dirs),
        os_slug(Os::current()),
        // What this app accepts, never the manifest's own: the supported versions' build ids and
        // the runtime ABI this app was built with (#339).
        &acnh_core::appgame::supported_build_ids(),
        acnh_core::appgame::EXPECTED_NX_GAME_ABI,
        &mut watch,
    )?;
    // From here the install runs to its end: a cancel now is told so (as the Build does).
    if cancelled
        .compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err(acnh_core::Error::Build("download cancelled".into()));
    }
    install_downloaded_desktop_game(&game_dir, &dirs.install())?;
    let save_dir = dirs.data_root().join("user/device_save");
    std::fs::create_dir_all(&save_dir)?;
    Ok(sync_island(&relay, &save_dir, home))
}

/// Bring the island down once, then leave this device not marked as playing: a pull writes
/// this device's playing mark and starts a play session, and no game ran, so a push (as a quit
/// would do) ends both. What did not sync is returned as a note for the player; the game
/// itself is installed either way.
fn sync_island(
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

/// Put the downloaded game in place from a staged folder, all or nothing: every file is first
/// set beside the install (the downloaded tree is the stage), then each is swapped in with the
/// file it replaces kept aside; an error puts the old files back and removes the new ones, so
/// a failed install never leaves a mix. `root/config.ini` and `root/user` (the player's) are
/// never touched.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn install_downloaded_desktop_game(game_dir: &Path, install_dir: &Path) -> acnh_core::Result<()> {
    make_tree_writable(game_dir)?;
    std::fs::create_dir_all(install_dir)?;
    let backup = install_dir.with_file_name("install.previous");
    let _ = make_tree_writable(&backup);
    let _ = std::fs::remove_dir_all(&backup);
    let mut journal = Vec::new();
    let result =
        move_game_tree(game_dir, game_dir, install_dir, &backup, &mut journal).and_then(|()| {
            let manifest_src = game_dir.join("manifest.json");
            if manifest_src.is_file() {
                swap_in(
                    &manifest_src,
                    &install_dir.join("manifest.json"),
                    false,
                    &backup.join("manifest.json"),
                    &mut journal,
                )?;
            }
            Ok(())
        });
    if let Err(error) = result {
        roll_back(&journal);
        let _ = make_tree_writable(&backup);
        let _ = std::fs::remove_dir_all(&backup);
        return Err(error);
    }
    let _ = make_tree_writable(&backup);
    let _ = std::fs::remove_dir_all(&backup);
    let _ = std::fs::remove_dir_all(game_dir);
    Ok(())
}

/// One swapped-in file: where it went, and where the file it replaced was set aside.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct Swapped {
    src: PathBuf,
    dst: PathBuf,
    aside: Option<PathBuf>,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn roll_back(journal: &[Swapped]) {
    for swapped in journal.iter().rev() {
        // The new file goes back to the stage, the old one back to its place.
        if std::fs::rename(&swapped.dst, &swapped.src).is_err() {
            let _ = std::fs::remove_file(&swapped.dst);
        }
        if let Some(aside) = &swapped.aside {
            if std::fs::rename(aside, &swapped.dst).is_err()
                && std::fs::copy(aside, &swapped.dst).is_ok()
            {
                let _ = std::fs::remove_file(aside);
            }
        }
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn make_tree_writable(path: &Path) -> acnh_core::Result<()> {
    let Ok(meta) = std::fs::metadata(path) else {
        return Ok(());
    };
    let mut perms = meta.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = perms.mode();
        perms.set_mode(if meta.is_dir() {
            mode | 0o700
        } else {
            mode | 0o200
        });
    }
    #[cfg(not(unix))]
    {
        // Windows has only the read-only attribute: clearing it is what "writable" means there.
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
    }
    std::fs::set_permissions(path, perms)?;
    if meta.is_dir() {
        for entry in std::fs::read_dir(path)? {
            make_tree_writable(&entry?.path())?;
        }
    }
    Ok(())
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn move_game_tree(
    root: &Path,
    dir: &Path,
    install_dir: &Path,
    backup: &Path,
    journal: &mut Vec<Swapped>,
) -> acnh_core::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .map_err(|e| acnh_core::Error::Io(e.to_string()))?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str == "manifest.json"
            || rel_str == "root/config.ini"
            || rel_str == "root/user"
            || rel_str.starts_with("root/user/")
        {
            continue;
        }
        if path.is_dir() {
            move_game_tree(root, &path, install_dir, backup, journal)?;
        } else if path.is_file() {
            let executable = rel_str == "acnh"
                || rel_str.ends_with(".exe")
                || rel_str.contains(".so")
                || rel_str.ends_with(".dylib");
            swap_in(
                &path,
                &install_dir.join(rel),
                executable,
                &backup.join(rel),
                journal,
            )?;
        }
    }
    Ok(())
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn swap_in(
    src: &Path,
    dst: &Path,
    executable: bool,
    aside: &Path,
    journal: &mut Vec<Swapped>,
) -> acnh_core::Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut set_aside = None;
    if dst.exists() {
        let _ = make_tree_writable(dst);
        if let Some(parent) = aside.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(dst, aside)?;
        set_aside = Some(aside.to_path_buf());
    }
    // Journalled before the move, so a half-done move is undone too.
    journal.push(Swapped {
        src: src.to_path_buf(),
        dst: dst.to_path_buf(),
        aside: set_aside,
    });
    if std::fs::rename(src, dst).is_err() {
        std::fs::copy(src, dst)?;
        let _ = std::fs::remove_file(src);
    }
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dst, std::fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    Ok(())
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn cloud_download_and_sync(
    _dirs: &AppDirs,
    _home: &Path,
    _sender: &Sender<(u64, Event)>,
    _generation: u64,
    _cancelled: &AtomicU8,
) -> acnh_core::Result<Option<String>> {
    Err(acnh_core::Error::Unsupported(
        "Cloud download uses the mobile app downloader on this platform.".into(),
    ))
}

#[cfg(target_os = "linux")]
fn pick_folder_native(start: &Path) -> Option<PathBuf> {
    let start_str = start.to_string_lossy().into_owned();
    if let Ok(out) = std::process::Command::new("kdialog")
        .args(["--getexistingdirectory", &start_str])
        .output()
    {
        if out.status.success() {
            let picked = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if !picked.is_empty() {
                return Some(PathBuf::from(picked));
            }
        }
    }
    let zenity_start = if start_str.ends_with('/') {
        start_str
    } else {
        format!("{start_str}/")
    };
    if let Ok(out) = std::process::Command::new("zenity")
        .args([
            "--file-selection",
            "--directory",
            &format!("--filename={zenity_start}"),
        ])
        .output()
    {
        if out.status.success() {
            let picked = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if !picked.is_empty() {
                return Some(PathBuf::from(picked));
            }
        }
    }
    None
}

#[cfg(not(target_os = "linux"))]
fn pick_folder_native(_start: &Path) -> Option<PathBuf> {
    None
}

/// The drive roots (`A:\\` to `Z:\\`) `exists` accepts: what the Windows browser lists above a
/// drive root, so it can change drive.
fn drive_roots(exists: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    ('A'..='Z')
        .map(|letter| PathBuf::from(format!("{letter}:\\")))
        .filter(|root| exists(root))
        .collect()
}

fn add_steam(vars: &Vars, dirs: &AppDirs, folder: &Path) -> acnh_core::Result<()> {
    use acnh_core::steam;
    if Os::current() != Os::Linux {
        return Err(acnh_core::Error::Steam(
            "Steam setup is available on Linux devices".into(),
        ));
    }
    let exe = std::env::current_exe()?;
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    steam::add_launcher(
        vars,
        dirs,
        &exe,
        appimage.as_deref(),
        "Animal Crossing: New Horizons",
        Some(folder),
        &steam::steam_running,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_roots_lists_the_existing_drives() {
        let roots = drive_roots(|p| p.to_string_lossy().starts_with(['C', 'D']));
        assert_eq!(roots, vec![PathBuf::from("C:\\"), PathBuf::from("D:\\")]);
    }

    #[test]
    fn needed_reads_the_prepared_and_contained_game() {
        let root = tempfile::tempdir().unwrap();
        let vars = Vars {
            home: root.path().into(),
            data: root.path().join("data"),
            config: root.path().join("config"),
        };
        let first = FirstRun::new(vars);
        // The test binary is the launcher; make it the "installed player" too.
        let launcher = std::env::current_exe().unwrap();
        let player = acnh_core::assemble::player(Os::current(), &launcher, &first.dirs.install());
        std::fs::create_dir_all(player.parent().unwrap()).unwrap();
        std::fs::write(&player, b"p").unwrap();
        assert!(first.needed());
        let prepared = acnh_core::prepare::prepared_folder(Os::current(), &first.dirs);
        std::fs::create_dir_all(prepared.join("analysis")).unwrap();
        std::fs::write(prepared.join("analysis/main.bin"), []).unwrap();
        assert!(!first.needed());
    }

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
        let event = std::thread::scope(|s| {
            let worker = s.spawn(|| {
                let pairing = std::sync::Mutex::new(hub::PairingSession::new("123456").unwrap());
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
            hub::pair_hub(addr, &client_dirs, &id, "hub", "123456", os).unwrap();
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
    fn steam_artwork_uses_the_size_for_each_library_slot() {
        let root = tempfile::tempdir().unwrap();
        // A generated icon keeps the test independent of where the executable lives.
        image::RgbaImage::from_pixel(64, 64, image::Rgba([10, 120, 200, 255]))
            .save(root.path().join("icon.png"))
            .unwrap();
        let images = acnh_core::artwork::build(Some(root.path())).unwrap();
        assert_eq!(images.len(), acnh_core::artwork::ALL.len());
        for (art, bytes) in images {
            let image =
                image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap();
            assert_eq!(
                (image.width(), image.height()),
                acnh_core::artwork::size(art)
            );
        }
    }
    fn fake() -> FirstRun {
        let root = PathBuf::from("/fake");
        FirstRun::new(Vars {
            home: root.clone(),
            data: root.clone(),
            config: root,
        })
    }
    #[test]
    fn cancelled_connection_ignores_late_success() {
        let mut first = fake();
        first.vm.step = Step::EnterAddress;
        first.vm.busy = true;
        first.active = Some(Request::Connect("127.0.0.1:1234".parse().unwrap()));
        first.nav(Nav::Back);
        first.sender.send((0, Event::Connected(Ok(())))).unwrap();
        first.pump();
        assert_ne!(first.vm.step, Step::Pair);
        assert!(first.vm.endpoint.is_none());
    }
    #[test]
    fn build_cancel_waits_for_safe_boundary_and_ignores_result() {
        let mut first = fake();
        first.vm.step = Step::GetBuild;
        first.vm.busy = true;
        first.active = Some(Request::Build(PathBuf::from("/fake")));
        first.nav(Nav::Back);
        assert!(first.vm.busy);
        assert_eq!(first.cancelled.load(Ordering::SeqCst), 1);
        first.sender.send((0, Event::Finished(Ok(())))).unwrap();
        first.pump();
        assert_eq!(first.vm.step, Step::FindGame);
        assert!(!first.vm.busy);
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

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn a_downloaded_game_replaces_the_old_files_and_keeps_the_players_own() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path().join("game");
        let install = root.path().join("install");
        write(&game.join("acnh"), "new player");
        write(&game.join("romfs.pak"), "new pak");
        write(&game.join("manifest.json"), "{}");
        write(&game.join("root/config.ini"), "downloaded");
        write(&install.join("acnh"), "old player");
        write(&install.join("root/config.ini"), "mine");
        write(&install.join("root/user/save"), "island");
        install_downloaded_desktop_game(&game, &install).unwrap();
        let read = |p: &str| std::fs::read_to_string(install.join(p)).unwrap();
        assert_eq!(read("acnh"), "new player");
        assert_eq!(read("romfs.pak"), "new pak");
        assert_eq!(read("manifest.json"), "{}");
        assert_eq!(read("root/config.ini"), "mine");
        assert_eq!(read("root/user/save"), "island");
        assert!(!game.exists());
        assert!(!root.path().join("install.previous").exists());
    }

    #[test]
    fn a_failed_install_puts_the_old_game_back_whole() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path().join("game");
        let install = root.path().join("install");
        write(&game.join("a.bin"), "new a");
        write(&game.join("z/inner"), "new z");
        write(&install.join("a.bin"), "old a");
        // A file where the game needs a folder: whichever is swapped first, the other fails.
        write(&install.join("z"), "old z");
        assert!(install_downloaded_desktop_game(&game, &install).is_err());
        assert_eq!(
            std::fs::read_to_string(install.join("a.bin")).unwrap(),
            "old a"
        );
        assert_eq!(std::fs::read_to_string(install.join("z")).unwrap(), "old z");
        assert!(!root.path().join("install.previous").exists());
        // The staged game is whole again for another try.
        assert_eq!(
            std::fs::read_to_string(game.join("a.bin")).unwrap(),
            "new a"
        );
        assert_eq!(
            std::fs::read_to_string(game.join("z/inner")).unwrap(),
            "new z"
        );
    }

    #[test]
    fn the_cloud_download_can_be_cancelled_and_the_cancel_returns_to_the_start() {
        let mut first = fake();
        first.vm.cloud_game_offered = true;
        first.vm.step = Step::GetBuild;
        first.vm.busy = true;
        first.active = Some(Request::CloudDownloadAndSync);
        assert!(first.can_cancel());
        first.nav(Nav::Back);
        assert_eq!(first.cancelled.load(Ordering::SeqCst), 1);
        first
            .sender
            .send((
                0,
                Event::CloudSyncFinished(Err("download cancelled".into())),
            ))
            .unwrap();
        first.pump();
        assert_eq!(first.vm.step, Step::Welcome);
        assert!(!first.vm.busy);
        assert!(first.vm.message.contains("cancelled"));
    }

    #[test]
    fn download_progress_reaches_the_page_without_ending_the_request() {
        let mut first = fake();
        first.vm.step = Step::GetBuild;
        first.vm.busy = true;
        first.active = Some(Request::CloudDownloadAndSync);
        first.vm.event(Event::Progress(0));
        first.sender.send((0, Event::Progress(55))).unwrap();
        first.pump();
        assert_eq!(first.page().progress, 55);
        assert!(first.active.is_some());
    }
}
