//! Runs first-run requests off the window thread.
mod cloud_install;
mod folder_picker;
mod runner;
pub(crate) mod steam;

use crate::relay_setup::{PageView, RelayRunner, RelaySettings, RelaySetup};
use crate::vm::first_run::{Event, FirstRunVm, PairExit, Request, Step};
use crate::vm::Nav;
use acnh_core::platform::{AppDirs, Os, Vars};
use acnh_core::profile;
use runner::{pair, run};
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
    /// The running pairing attempt's ear for the person's answer to its digits.
    pair_answer: Option<Sender<bool>>,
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
            pair_answer: None,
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
                    | Request::Pair(..)
                    | Request::PairAnswer(true)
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
                Some(Request::Pair(..) | Request::PairAnswer(_)) => {
                    // Connecting, or waiting for the hub after Codes match: the attempt stops
                    // and keeps nothing, and its late result is ignored.
                    self.cancelled.store(1, Ordering::SeqCst);
                    self.generation += 1;
                    self.active = None;
                    self.vm.cancel_pair();
                    self.dispatch();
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
            let final_event = !matches!(
                event,
                Event::Stage(_) | Event::Progress(_) | Event::PairDigits(_)
            );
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
        let (heading, title) = if self.vm.pair_only {
            ("Pair with a hub".into(), self.vm.title())
        } else {
            (
                "Guided setup".into(),
                format!("Step {} of 6\n{}", self.vm.step_number(), self.vm.title()),
            )
        };
        PageView {
            heading,
            title,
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

    /// Opens the device side of pairing for a page (Fleet's Pair a device, and Settings' Pair
    /// with a hub): Find hub, Enter address and Pair, drawn with the first run's page over the
    /// page that opened it. Any earlier attempt is dropped.
    pub fn open_pairing(&mut self) {
        self.generation += 1;
        self.active = None;
        self.cancelling_build = false;
        self.pair_answer = None;
        self.vm.open_pairing();
        self.dispatch();
    }

    /// How the pairing `open_pairing` opened ended, once: Back, or paired with a hub (which
    /// the attempt has recorded in `launcher.ini`). A running attempt is dropped.
    pub fn take_pair_exit(&mut self) -> Option<PairExit> {
        let exit = self.vm.take_pair_exit()?;
        if self.active.is_some() {
            self.cancelled.store(1, Ordering::SeqCst);
            self.generation += 1;
            self.active = None;
        }
        Some(exit)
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
        if let Request::PairAnswer(accept) = request {
            // The running attempt hears the answer; Back also drops its late result.
            if let Some(answer) = self.pair_answer.take() {
                let _ = answer.send(accept);
            }
            if accept {
                self.active = Some(Request::PairAnswer(true));
            } else {
                self.cancelled.store(1, Ordering::SeqCst);
                self.generation += 1;
                self.active = None;
            }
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
        if let Request::Pair(addr, name) = request {
            let (answer, answers) = mpsc::channel();
            self.pair_answer = Some(answer);
            thread::spawn(move || {
                let show = |event| {
                    let _ = sender.send((generation, event));
                };
                let event = pair(addr, &name, &dirs, &show, answers, &cancelled, &vars.home);
                let _ = sender.send((generation, event));
            });
            return;
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::mpsc;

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
    fn codes_match_reaches_the_attempt_and_back_after_it_cancels_and_ignores_the_result() {
        let mut first = fake();
        first.vm.step = Step::FindHub;
        first.vm.hubs = vec![acnh_core::hub::Found {
            hub: "desktop".into(),
            addr: "192.168.1.20".parse().unwrap(),
            port: 47865,
            targets: vec![Os::current()],
        }];
        first.vm.activate(0);
        // What dispatch does for the attempt, without a network.
        let request = first.vm.take_request().unwrap();
        assert!(matches!(request, Request::Pair(..)));
        let (answer, answers) = mpsc::channel();
        first.pair_answer = Some(answer);
        first.active = Some(request);
        first
            .sender
            .send((0, Event::PairDigits("123456".into())))
            .unwrap();
        first.pump();
        assert!(first.active.is_some(), "the digits do not end the attempt");
        assert_eq!(first.page().options, ["Codes match", "Back"]);
        first.click(0);
        assert_eq!(answers.try_recv(), Ok(true));
        assert!(first.vm.busy);
        assert!(first.can_cancel());
        first.nav(Nav::Back);
        assert_eq!(first.cancelled.load(Ordering::SeqCst), 1);
        assert_eq!(first.vm.step, Step::FindHub);
        assert!(!first.vm.busy);
        first.sender.send((0, Event::Paired(Ok(())))).unwrap();
        first.pump();
        assert_eq!(first.vm.step, Step::FindHub);
    }

    #[test]
    fn pairing_opened_from_a_page_has_its_own_heading_and_back_leaves_it() {
        let mut first = fake();
        first.open_pairing();
        assert!(matches!(first.active, Some(Request::Discover)));
        assert_eq!(first.page().heading, "Pair with a hub");
        assert_eq!(first.page().title, "Choose a hub");
        // Back while it looks for hubs drops the search and leaves, once.
        first.nav(Nav::Back);
        assert!(first.active.is_none());
        assert_eq!(first.take_pair_exit(), Some(PairExit::Back));
        assert_eq!(first.take_pair_exit(), None);
        assert_eq!(first.page().heading, "Guided setup");
    }

    #[test]
    fn pairing_opened_from_a_page_reports_the_hub_it_paired_with() {
        let mut first = fake();
        first.vm.open_pairing();
        first.vm.take_request();
        first.vm.busy = false;
        first.vm.event(Event::Hubs(Ok(vec![acnh_core::hub::Found {
            hub: "desktop".into(),
            addr: "192.168.1.20".parse().unwrap(),
            port: 47865,
            targets: vec![Os::current()],
        }])));
        first.vm.activate(0);
        first.active = first.vm.take_request();
        first.sender.send((0, Event::Paired(Ok(())))).unwrap();
        first.pump();
        assert!(first.active.is_none(), "no pull follows");
        assert_eq!(
            first.take_pair_exit(),
            Some(PairExit::Paired("desktop".into()))
        );
    }

    #[test]
    fn back_on_the_digits_answers_no() {
        let mut first = fake();
        first.vm.step = Step::FindHub;
        first.vm.hubs = vec![acnh_core::hub::Found {
            hub: "desktop".into(),
            addr: "192.168.1.20".parse().unwrap(),
            port: 47865,
            targets: vec![Os::current()],
        }];
        first.vm.activate(0);
        let request = first.vm.take_request().unwrap();
        let (answer, answers) = mpsc::channel();
        first.pair_answer = Some(answer);
        first.active = Some(request);
        first
            .sender
            .send((0, Event::PairDigits("123456".into())))
            .unwrap();
        first.pump();
        first.nav(Nav::Back);
        assert_eq!(answers.try_recv(), Ok(false));
        assert_eq!(first.vm.step, Step::FindHub);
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
