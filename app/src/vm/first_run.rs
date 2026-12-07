//! Guided setup state, independent of Slint and the operating system.
use crate::vm::relay_setup::{self, RelaySetupVm};
use crate::vm::Nav;
use acnh_core::hub::Found;
use acnh_core::profile;
use acnh_core::recipe::Stage;
use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Welcome,
    FindGame,
    PickFolder,
    FolderRejected(String),
    FindHub,
    NoHubFound,
    EnterAddress,
    Pair,
    GetBuild,
    BuildFailed(String),
    /// Step 5: set up save sync or skip it (`vm::relay_setup`).
    Relay,
    DeviceAndSteam,
    ChooseProfile,
    SteamFailed(String),
    Done,
}

/// Where a pairing attempt is (`FirstRunStep::Pair` in the brief): the six digits wait for
/// Codes match, both sides accepted, or the attempt ended without a pairing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairStatus {
    Waiting,
    Matched,
    Mismatch,
    Expired,
}

/// Why a pairing attempt ended without a pairing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairFailed {
    /// The codes differed, or Not mine was pressed on the hub.
    Mismatch,
    /// Both Accepts did not come within two minutes.
    Expired,
    /// Anything else, in words for the page (busy hub, older version, unreachable).
    Other(String),
}

/// How the device side of pairing, opened from a page (Fleet's Pair a device, Settings' Pair
/// with a hub), ended: Back without a change, or paired with the named hub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairExit {
    Back,
    Paired(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Folders(PathBuf),
    SystemPickFolder(PathBuf),
    Check(PathBuf),
    Discover,
    Connect(SocketAddr),
    /// Start pairing with the hub at the address, named as given: the digits come back as
    /// `Event::PairDigits`, and the answer goes as `PairAnswer`.
    Pair(SocketAddr, String),
    /// The person's answer to the digits: Codes match (`true`) or Back (`false`).
    PairAnswer(bool),
    Build(PathBuf),
    Pull(SocketAddr, String),
    CloudDownloadAndSync,
    Finish {
        profile: usize,
        steam: Option<PathBuf>,
    },
    CopyLog(String),
}

#[derive(Clone, Debug)]
pub enum Event {
    Folders(Vec<PathBuf>),
    SystemPicked(Option<PathBuf>),
    Checked(Result<String, String>),
    Hubs(Result<Vec<Found>, String>),
    Connected(Result<(), String>),
    /// The six digits both screens show; the attempt waits for Codes match.
    PairDigits(String),
    Paired(Result<(), PairFailed>),
    Stage(Stage),
    Finished(Result<(), String>),
    /// A pull from a hub ended: `Ok(None)` brought the player and the prepared game,
    /// `Ok(Some(why))` the player only (the hub has no game for this device).
    Pulled(Result<Option<String>, String>),
    /// A percentage (0 to 100) of the cloud game downloaded so far.
    Progress(u8),
    /// The game is installed. `Ok(Some(note))` says the island could not be synced (offline,
    /// held by another device, in conflict) and names what to do; the game is usable.
    CloudSyncFinished(Result<Option<String>, String>),
    FinishedSetup {
        steam: bool,
        result: Result<(), String>,
    },
}

pub struct FirstRunVm {
    pub step: Step,
    pub focus: usize,
    pub folder: PathBuf,
    pub folders: Vec<PathBuf>,
    pub hubs: Vec<Found>,
    pub endpoint: Option<SocketAddr>,
    pending_endpoint: Option<SocketAddr>,
    pub hub_name: String,
    pub host: String,
    pub port: String,
    pub editing_port: bool,
    pub host_caret: usize,
    pub port_caret: usize,
    /// The six digits of the pairing attempt, empty until the hub answered.
    pub code: String,
    pub pair_status: PairStatus,
    /// Codes match was pressed here; the hub's answer is awaited.
    pub pair_accepted: bool,
    /// A pairing attempt waits for this device's answer (Back must tell it).
    pair_live: bool,
    pub stage: Option<Stage>,
    version: String,
    pub busy: bool,
    pub message: String,
    pub steam_applicable: bool,
    /// The device is in Game Mode: Add to Steam is not offered, the step says to switch to
    /// Desktop Mode and quit Steam instead (Steam is always running here).
    pub steam_game_mode: bool,
    /// The system folder picker works on this device (Linux only); else it is not offered.
    pub system_picker: bool,
    /// Save sync can be set up on this build, and is not set up yet: step 5 is shown.
    pub relay_available: bool,
    /// The cloud game can be downloaded here: only where a prepared game can exist (Linux,
    /// from Dropbox). Windows and Mac have no uploader, so they are not offered it.
    pub cloud_game_offered: bool,
    /// Percent of the cloud game downloaded, or -1 when not known.
    pub progress: i32,
    pub relay_set_up: bool,
    /// The relay step's pages.
    pub relay: RelaySetupVm,
    pub profile: usize,
    pulling: bool,
    cloud_download_pending: bool,
    cloud_downloading: bool,
    request: Option<Request>,
    retry: Option<Request>,
    address_return: Step,
    address_unreachable: bool,
    pair_from_address: bool,
    /// Opened from a page for pairing only (`open_pairing`): Back from the hub list and a
    /// finished pairing return to that page instead of going on with setup.
    pub pair_only: bool,
    pair_exit: Option<PairExit>,
}

impl FirstRunVm {
    pub fn new(home: PathBuf) -> Self {
        Self {
            step: Step::Welcome,
            focus: 0,
            folder: home,
            folders: vec![],
            hubs: vec![],
            endpoint: None,
            pending_endpoint: None,
            hub_name: String::new(),
            host: String::new(),
            port: "47865".into(),
            editing_port: false,
            host_caret: 0,
            port_caret: 5,
            code: String::new(),
            pair_status: PairStatus::Waiting,
            pair_accepted: false,
            pair_live: false,
            stage: None,
            version: String::new(),
            busy: false,
            message: String::new(),
            steam_applicable: cfg!(target_os = "linux"),
            steam_game_mode: false,
            system_picker: cfg!(target_os = "linux"),
            relay_available: false,
            cloud_game_offered: false,
            progress: -1,
            relay_set_up: false,
            relay: RelaySetupVm::new(true),
            profile: profile::builtin().len() - 1,
            pulling: false,
            cloud_download_pending: false,
            cloud_downloading: false,
            request: None,
            retry: None,
            address_return: Step::NoHubFound,
            address_unreachable: false,
            pair_from_address: false,
            pair_only: false,
            pair_exit: None,
        }
    }

    /// The device side of pairing on its own, for a page to open over itself: it starts at
    /// Find hub (with Enter address and Pair as in the first run) and ends with `PairExit`.
    pub fn open_pairing(&mut self) {
        self.pair_only = true;
        self.pair_exit = None;
        self.hubs.clear();
        self.endpoint = None;
        self.pending_endpoint = None;
        self.hub_name.clear();
        self.code.clear();
        self.pair_live = false;
        self.pair_accepted = false;
        self.pulling = false;
        self.go(Step::FindHub);
        self.request(Request::Discover);
    }

    /// How the pairing opened by `open_pairing` ended, once: the page that opened it closes it.
    pub fn take_pair_exit(&mut self) -> Option<PairExit> {
        let exit = self.pair_exit.take();
        if exit.is_some() {
            self.pair_only = false;
            self.busy = false;
        }
        exit
    }
    pub fn take_request(&mut self) -> Option<Request> {
        self.request.take()
    }
    fn request(&mut self, request: Request) {
        self.busy = true;
        self.message.clear();
        if matches!(request, Request::Build(_)) {
            self.stage = None;
        }
        if !matches!(request, Request::Pair(..) | Request::PairAnswer(_)) {
            self.retry = Some(request.clone());
        }
        self.request = Some(request);
    }
    fn go(&mut self, step: Step) {
        self.step = step;
        self.focus = 0;
    }
    pub fn step_number(&self) -> u8 {
        match self.step {
            Step::Welcome => 1,
            Step::FindGame
            | Step::PickFolder
            | Step::FolderRejected(_)
            | Step::FindHub
            | Step::NoHubFound
            | Step::EnterAddress => 2,
            Step::Pair => 3,
            Step::GetBuild | Step::BuildFailed(_) => 4,
            Step::Relay => 5,
            Step::DeviceAndSteam | Step::ChooseProfile | Step::SteamFailed(_) | Step::Done => 6,
        }
    }
    pub fn title(&self) -> String {
        match &self.step {
            Step::Welcome => {
                "Sign in to download the game and sync your island, or choose a local folder."
                    .into()
            }
            Step::FindGame => "Where is the game?".into(),
            Step::PickFolder => format!(
                "Choose a game folder: {}",
                self.folder
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            ),
            Step::FolderRejected(reason) => reason.clone(),
            Step::FindHub => "Choose a hub".into(),
            Step::NoHubFound => "No hub found on this network".into(),
            Step::EnterAddress => format!(
                "Hub address: {}  Port: {}",
                Self::with_caret(&self.host, self.host_caret, !self.editing_port),
                Self::with_caret(&self.port, self.port_caret, self.editing_port)
            ),
            Step::Pair => match self.pair_status {
                PairStatus::Waiting if self.code.is_empty() => {
                    format!("Connecting to {}…", self.hub_name)
                }
                PairStatus::Waiting if self.pair_accepted => format!(
                    "Check that the hub shows {}\nWaiting for the hub to confirm…",
                    self.code
                ),
                PairStatus::Waiting => format!("Check that the hub shows {}", self.code),
                PairStatus::Matched => format!("Paired with {}", self.hub_name),
                PairStatus::Mismatch => {
                    "The codes did not match, or pairing was turned down".into()
                }
                PairStatus::Expired => "Pairing timed out".into(),
            },
            Step::GetBuild if self.cloud_downloading && self.progress >= 0 => {
                format!("Downloading the game: {}%", self.progress)
            }
            Step::GetBuild if self.cloud_downloading => {
                "Downloading the game and syncing your island…".into()
            }
            Step::GetBuild if self.pulling => "Getting the player and the game from the hub".into(),
            Step::GetBuild => {
                let current = self.stage;
                let list = acnh_core::recipe::STAGES
                    .iter()
                    .map(|stage| {
                        let state = match current {
                            Some(now) if *stage < now => "Done or already available",
                            Some(now) if *stage == now => "Running",
                            _ => "Pending",
                        };
                        format!("{}: {}", stage.key(), state)
                    })
                    .collect::<Vec<_>>()
                    .join("  •  ");
                format!("Preparing version {}\n{list}", self.version)
            }
            Step::BuildFailed(reason) => reason.lines().next().unwrap_or("Build failed").into(),
            Step::Relay => self.relay.title(),
            Step::DeviceAndSteam => {
                let profile = format!("Device profile: {}", profile::builtin()[self.profile].name);
                if self.steam_game_mode {
                    format!(
                        "{profile}\nTo add this to Steam, {}",
                        acnh_core::steam::CLOSE_STEAM_STEPS
                    )
                } else {
                    profile
                }
            }
            Step::ChooseProfile => "Choose a device profile".into(),
            Step::SteamFailed(reason) => reason.clone(),
            Step::Done => "Setup complete".into(),
        }
    }
    pub fn options(&self) -> Vec<String> {
        if self.step == Step::Relay {
            return self.relay.options();
        }
        if self.busy {
            return vec![];
        }
        match self.step {
            Step::Welcome if self.cloud_game_offered => vec![
                "Sign in with Dropbox".into(),
                "Choose a local game folder".into(),
                "Pull from a hub on this network".into(),
            ],
            Step::Welcome => vec![
                "Choose a local game folder".into(),
                "Pull from a hub on this network".into(),
            ],
            Step::FindGame => vec![
                "This device has the game folder".into(),
                "Find a hub".into(),
            ],
            Step::PickFolder => {
                let mut out = vec!["Use this folder".into(), "Parent folder".into()];
                if self.system_picker {
                    out.push("Open system folder picker".into());
                }
                out.extend(self.folders.iter().map(|p| {
                    p.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                }));
                out
            }
            Step::FolderRejected(_) => vec!["Choose another folder".into()],
            Step::FindHub => {
                let mut out: Vec<_> = self.hubs.iter().map(|h| h.hub.clone()).collect();
                out.push("Retry".into());
                out.push("Enter address".into());
                out
            }
            Step::NoHubFound => vec!["Retry".into(), "Enter address".into()],
            Step::EnterAddress if self.address_unreachable => {
                vec!["Retry".into(), "Edit".into(), "Cancel".into()]
            }
            Step::EnterAddress => "0123456789abcdef.:"
                .chars()
                .map(|c| c.to_string())
                .chain([
                    "Delete".into(),
                    "Cursor left".into(),
                    "Cursor right".into(),
                    "Switch field".into(),
                    "Connect".into(),
                    "Cancel".into(),
                ])
                .collect(),
            Step::Pair => match self.pair_status {
                PairStatus::Waiting if !self.code.is_empty() => {
                    vec!["Codes match".into(), "Back".into()]
                }
                PairStatus::Mismatch | PairStatus::Expired => {
                    vec!["Retry".into(), "Back".into()]
                }
                _ => vec!["Back".into()],
            },
            Step::GetBuild => vec![],
            Step::BuildFailed(_) if self.retry == Some(Request::CloudDownloadAndSync) => vec![
                "Retry".into(),
                "Choose a local game folder".into(),
                "Copy log".into(),
            ],
            Step::BuildFailed(_) => vec!["Retry".into(), "Copy log".into()],
            Step::DeviceAndSteam if self.steam_applicable => {
                vec![
                    "Change profile".into(),
                    "Add to Steam".into(),
                    "Done".into(),
                ]
            }
            Step::DeviceAndSteam => vec!["Change profile".into(), "Done".into()],
            Step::ChooseProfile => profile::builtin()
                .iter()
                .map(|item| item.name.into())
                .collect(),
            Step::SteamFailed(_) => vec!["Try again".into(), "Skip".into()],
            Step::Relay => self.relay.options(),
            Step::Done => vec!["Continue".into()],
        }
    }
    pub fn handle(&mut self, nav: Nav) {
        if self.step == Step::Relay {
            let outcome = self.relay.handle(nav);
            self.relay_outcome(outcome);
            return;
        }
        if self.busy {
            return;
        }
        let count = self.options().len();
        let rows = if self.keypad_open() { 6 } else { 1 };
        match nav {
            Nav::Up => self.focus = self.focus.saturating_sub(rows),
            Nav::Down => self.focus = (self.focus + rows).min(count.saturating_sub(1)),
            Nav::Left => self.focus = self.focus.saturating_sub(1),
            Nav::Right => self.focus = (self.focus + 1).min(count.saturating_sub(1)),
            Nav::Back => self.back(),
            Nav::Accept => self.activate(self.focus),
            _ => {}
        }
    }
    pub fn activate(&mut self, index: usize) {
        if self.step == Step::Relay {
            let outcome = self.relay.activate(index);
            self.relay_outcome(outcome);
            return;
        }
        if self.busy || index >= self.options().len() {
            return;
        }
        match self.step.clone() {
            Step::Welcome if self.cloud_game_offered => match index {
                0 => self.start_cloud_sign_in(relay_setup::Service::Dropbox),
                1 => {
                    self.pulling = false;
                    self.go(Step::PickFolder);
                    self.request(Request::Folders(self.folder.clone()));
                }
                _ => {
                    self.go(Step::FindHub);
                    self.request(Request::Discover);
                }
            },
            Step::Welcome if index == 0 => {
                self.pulling = false;
                self.go(Step::PickFolder);
                self.request(Request::Folders(self.folder.clone()));
            }
            Step::Welcome => {
                self.go(Step::FindHub);
                self.request(Request::Discover);
            }
            Step::FindGame if index == 0 => {
                self.pulling = false;
                self.go(Step::PickFolder);
                self.request(Request::Folders(self.folder.clone()));
            }
            Step::FindGame => {
                self.go(Step::FindHub);
                self.request(Request::Discover);
            }
            Step::PickFolder if index == 0 => self.request(Request::Check(self.folder.clone())),
            Step::PickFolder if index == 1 => {
                // At a drive root on Windows the parent is the list of drives (an empty path).
                if !self.folder.pop() && cfg!(windows) {
                    self.folder = PathBuf::new();
                }
                self.request(Request::Folders(self.folder.clone()));
            }
            Step::PickFolder if index == 2 && self.system_picker => {
                self.request(Request::SystemPickFolder(self.folder.clone()));
            }
            Step::PickFolder => {
                self.folder = self.folders[index - 2 - usize::from(self.system_picker)].clone();
                self.request(Request::Folders(self.folder.clone()));
            }
            Step::FolderRejected(_) => self.go(Step::PickFolder),
            Step::FindHub if index < self.hubs.len() => {
                let hub = &self.hubs[index];
                self.endpoint = Some(SocketAddr::new(hub.addr, hub.port));
                self.hub_name = hub.hub.clone();
                self.pair_from_address = false;
                self.go(Step::Pair);
                self.start_pair();
            }
            Step::FindHub if index == self.hubs.len() => self.request(Request::Discover),
            Step::FindHub | Step::NoHubFound
                if index == 0 && matches!(self.step, Step::NoHubFound) =>
            {
                self.request(Request::Discover)
            }
            Step::FindHub | Step::NoHubFound => {
                self.address_return = self.step.clone();
                self.address_unreachable = false;
                self.message.clear();
                self.go(Step::EnterAddress);
            }
            Step::EnterAddress if self.address_unreachable => match index {
                0 => self.connect_address(),
                1 => self.edit_address(),
                _ => self.back(),
            },
            Step::EnterAddress if index < 18 => {
                let c = "0123456789abcdef.:".chars().nth(index).unwrap();
                self.insert_address(c);
            }
            Step::EnterAddress if index == 18 => self.delete_address(),
            Step::EnterAddress if index == 19 => {
                if self.editing_port {
                    self.port_caret = self.port_caret.saturating_sub(1);
                } else {
                    self.host_caret = self.host_caret.saturating_sub(1);
                }
            }
            Step::EnterAddress if index == 20 => {
                if self.editing_port {
                    self.port_caret = (self.port_caret + 1).min(self.port.len());
                } else {
                    self.host_caret = (self.host_caret + 1).min(self.host.len());
                }
            }
            Step::EnterAddress if index == 21 => self.editing_port = !self.editing_port,
            Step::EnterAddress if index == 22 => self.connect_address(),
            Step::EnterAddress => self.go(self.address_return.clone()),
            Step::Pair if index + 1 == self.options().len() => self.back(),
            Step::Pair => match self.pair_status {
                PairStatus::Waiting if !self.code.is_empty() => {
                    self.pair_accepted = true;
                    self.request(Request::PairAnswer(true));
                }
                PairStatus::Mismatch | PairStatus::Expired => self.start_pair(),
                _ => {}
            },
            Step::BuildFailed(_) if index == 0 => {
                if let Some(request) = self.retry.clone() {
                    self.request(request);
                }
            }
            Step::BuildFailed(_)
                if index == 1 && self.retry == Some(Request::CloudDownloadAndSync) =>
            {
                self.pulling = false;
                self.go(Step::PickFolder);
                self.request(Request::Folders(self.folder.clone()));
            }
            Step::BuildFailed(reason)
                if (index == 2 && self.retry == Some(Request::CloudDownloadAndSync))
                    || (index == 1 && self.retry != Some(Request::CloudDownloadAndSync)) =>
            {
                self.request = Some(Request::CopyLog(reason));
            }
            Step::BuildFailed(_) => {}
            Step::DeviceAndSteam if index == 0 => self.go(Step::ChooseProfile),
            Step::DeviceAndSteam => self.finish_setup(index == 1 && self.steam_applicable),
            Step::ChooseProfile => {
                self.profile = index;
                self.go(Step::DeviceAndSteam);
            }
            Step::SteamFailed(_) => self.finish_setup(index == 0),
            _ => {}
        }
    }

    /// Starts a pairing attempt with the chosen hub: the digits come back from it.
    fn start_pair(&mut self) {
        self.code.clear();
        self.pair_status = PairStatus::Waiting;
        self.pair_accepted = false;
        self.pair_live = true;
        self.message.clear();
        if let Some(endpoint) = self.endpoint {
            self.request(Request::Pair(endpoint, self.hub_name.clone()));
        }
    }

    /// Back while pairing: the attempt is told (it writes nothing), and the page goes back.
    pub fn cancel_pair(&mut self) {
        self.busy = false;
        self.back();
    }

    /// The cloud download was cancelled: back to the first choice. The partial files stay, so
    /// the next try continues from them.
    pub fn cloud_cancelled(&mut self) {
        self.cloud_downloading = false;
        self.pulling = false;
        self.progress = -1;
        self.message = "Download cancelled. What was downloaded is kept for the next try.".into();
        self.go(Step::Welcome);
    }

    fn finish_setup(&mut self, add_steam: bool) {
        self.message.clear();
        self.request(Request::Finish {
            profile: self.profile,
            steam: add_steam.then(|| self.folder.clone()),
        });
    }

    fn start_cloud_sign_in(&mut self, service: relay_setup::Service) {
        self.cloud_download_pending = true;
        self.relay.choose_service(service);
        self.go(Step::Relay);
    }

    /// How the relay step was left: set up or skipped goes on to the device and Steam, Back
    /// goes to the step before it.
    pub fn relay_outcome(&mut self, outcome: relay_setup::Outcome) {
        match outcome {
            relay_setup::Outcome::Open => {}
            relay_setup::Outcome::Done(_) => {
                self.relay_set_up = true;
                if self.cloud_download_pending {
                    self.cloud_download_pending = false;
                    self.cloud_downloading = true;
                    self.pulling = true;
                    self.progress = -1;
                    self.go(Step::GetBuild);
                    self.request(Request::CloudDownloadAndSync);
                } else {
                    self.go(Step::DeviceAndSteam);
                }
            }
            relay_setup::Outcome::Skipped => {
                self.cloud_download_pending = false;
                self.go(Step::DeviceAndSteam);
            }
            relay_setup::Outcome::Back => {
                if self.cloud_download_pending {
                    self.cloud_download_pending = false;
                    self.go(Step::Welcome);
                } else {
                    self.go(Step::FindGame);
                }
            }
        }
    }

    /// The one focus of the page: the relay step keeps its own (a key while the keyboard is
    /// open), every other step uses `focus`.
    pub fn focus_index(&self) -> usize {
        if self.step == Step::Relay {
            self.relay.focus_index()
        } else {
            self.focus
        }
    }

    /// Keys across one row of the open keypad.
    pub fn columns(&self) -> usize {
        if self.step == Step::Relay {
            crate::vm::text_entry::COLUMNS
        } else {
            6
        }
    }

    pub fn keypad_open(&self) -> bool {
        if self.step == Step::Relay {
            return self.relay.keyboard_open();
        }
        !self.busy && self.step == Step::EnterAddress && !self.address_unreachable
    }

    fn connect_address(&mut self) {
        match (self.host.parse(), self.port.parse::<u16>()) {
            (Ok(ip), Ok(port)) if port != 0 && acnh_core::hub::is_home_network(ip) => {
                let endpoint = SocketAddr::new(ip, port);
                self.pending_endpoint = Some(endpoint);
                self.request(Request::Connect(endpoint));
            }
            _ => self.message = "Enter a valid home-network or tailnet IP and port.".into(),
        }
    }

    fn edit_address(&mut self) {
        self.address_unreachable = false;
        self.message.clear();
        self.focus = 0;
    }
    fn with_caret(text: &str, at: usize, show: bool) -> String {
        let mut text = text.to_owned();
        if show {
            text.insert(at.min(text.len()), '|');
        }
        text
    }
    pub fn insert_address(&mut self, c: char) {
        if self.busy || self.step != Step::EnterAddress {
            return;
        }
        if self.address_unreachable {
            self.edit_address();
        }
        if self.editing_port {
            if c.is_ascii_digit() && self.port.len() < 5 {
                self.port.insert(self.port_caret, c);
                self.port_caret += 1;
            }
        } else if (c.is_ascii_hexdigit() || matches!(c, '.' | ':')) && self.host.len() < 45 {
            self.host.insert(self.host_caret, c);
            self.host_caret += 1;
        }
        self.message.clear();
    }
    pub fn delete_address(&mut self) {
        if self.address_unreachable {
            self.edit_address();
        }
        let (text, caret) = if self.editing_port {
            (&mut self.port, &mut self.port_caret)
        } else {
            (&mut self.host, &mut self.host_caret)
        };
        if *caret > 0 {
            *caret -= 1;
            text.remove(*caret);
        }
        self.message.clear();
    }
    fn back(&mut self) {
        self.message.clear();
        if self.step == Step::Pair && self.pair_live {
            // The attempt waits for an answer: Back is one (it records nothing).
            self.pair_live = false;
            self.pair_accepted = false;
            self.request = Some(Request::PairAnswer(false));
        }
        match self.step {
            Step::FindHub | Step::NoHubFound | Step::BuildFailed(_) if self.pair_only => {
                self.pair_exit = Some(PairExit::Back);
            }
            Step::FindGame => self.go(Step::Welcome),
            Step::PickFolder => self.go(Step::FindGame),
            Step::FolderRejected(_) => self.go(Step::PickFolder),
            Step::BuildFailed(_) if self.retry == Some(Request::CloudDownloadAndSync) => {
                self.go(Step::Welcome);
            }
            Step::FindHub | Step::NoHubFound | Step::BuildFailed(_) => self.go(Step::FindGame),
            Step::Pair if self.pair_from_address => self.go(Step::EnterAddress),
            Step::Pair => self.go(Step::FindHub),
            Step::EnterAddress => self.go(self.address_return.clone()),
            Step::DeviceAndSteam => self.go(Step::FindGame),
            Step::ChooseProfile => self.go(Step::DeviceAndSteam),
            Step::SteamFailed(_) => self.go(Step::DeviceAndSteam),
            _ => {}
        }
    }
    // The game is on this device (built, or pulled from a hub): save sync, then the last step.
    fn finish_build(&mut self) {
        if self.relay_available && !self.relay_set_up {
            self.relay.reset();
            self.go(Step::Relay);
        } else {
            self.go(Step::DeviceAndSteam);
        }
    }

    pub fn event(&mut self, event: Event) {
        self.busy = false;
        match event {
            Event::Folders(folders) => self.folders = folders,
            Event::SystemPicked(Some(path)) => {
                self.folder = path;
                self.request(Request::Check(self.folder.clone()));
            }
            Event::SystemPicked(None) => {
                self.message = "No folder was chosen. Pick one from the list.".into();
            }
            Event::Progress(percent) => {
                self.progress = i32::from(percent.min(100));
                self.busy = true;
            }
            Event::CloudSyncFinished(Ok(note)) => {
                self.cloud_downloading = false;
                self.pulling = false;
                self.progress = -1;
                // Same last step as a local Prepare: the device profile and Add to Steam.
                self.go(Step::DeviceAndSteam);
                self.message = note.unwrap_or_default();
            }
            Event::CloudSyncFinished(Err(reason)) => {
                self.cloud_downloading = false;
                self.pulling = false;
                self.progress = -1;
                self.go(Step::BuildFailed(reason));
            }
            Event::Checked(Ok(version)) => {
                self.version = version;
                self.go(Step::GetBuild);
                self.request(Request::Build(self.folder.clone()));
            }
            Event::Checked(Err(reason)) => self.go(Step::FolderRejected(reason)),
            Event::Hubs(Ok(hubs)) => {
                self.hubs = hubs;
                self.go(if self.hubs.is_empty() {
                    Step::NoHubFound
                } else {
                    Step::FindHub
                });
            }
            Event::Hubs(Err(reason)) => self.go(Step::BuildFailed(reason)),
            Event::Connected(Ok(())) => {
                self.address_unreachable = false;
                self.endpoint = self.pending_endpoint.take();
                self.hub_name = "hub".into();
                self.pair_from_address = true;
                self.message.clear();
                self.go(Step::Pair);
                self.start_pair();
            }
            Event::Connected(Err(reason)) => {
                self.address_unreachable = true;
                self.message = reason;
                self.go(Step::EnterAddress);
            }
            Event::PairDigits(digits) => {
                self.code = digits;
                self.pair_status = PairStatus::Waiting;
                self.pair_accepted = false;
                self.focus = 0;
            }
            Event::Paired(Ok(())) if self.pair_only => {
                self.pair_status = PairStatus::Matched;
                self.pair_live = false;
                self.message.clear();
                self.pair_exit = Some(PairExit::Paired(self.hub_name.clone()));
            }
            Event::Paired(Ok(())) => {
                self.pair_status = PairStatus::Matched;
                self.pair_live = false;
                self.pulling = true;
                self.message.clear();
                self.go(Step::GetBuild);
                self.request(Request::Pull(self.endpoint.unwrap(), self.hub_name.clone()));
            }
            Event::Paired(Err(failed)) => {
                self.pair_live = false;
                self.pair_accepted = false;
                let (status, message) = match failed {
                    PairFailed::Mismatch => (
                        PairStatus::Mismatch,
                        "Nothing was saved. Retry to show new digits on both screens.".to_owned(),
                    ),
                    PairFailed::Expired => (
                        PairStatus::Expired,
                        "Both screens need Codes match within two minutes. Retry to show new digits."
                            .to_owned(),
                    ),
                    PairFailed::Other(reason) => (PairStatus::Mismatch, reason),
                };
                self.pair_status = status;
                self.message = message;
                self.go(Step::Pair);
            }
            Event::Stage(stage) => {
                self.stage = Some(stage);
                self.busy = true;
            }
            Event::Pulled(Ok(None)) if self.pulling => {
                self.pulling = false;
                self.finish_build();
            }
            Event::Pulled(Ok(Some(why))) if self.pulling => {
                self.pulling = false;
                self.message = format!(
                    "Player received. {why} Prepare the game on this device to finish setup."
                );
                self.go(Step::FindGame);
            }
            Event::Pulled(Err(reason)) if self.pulling => {
                // `pulling` stays set so Retry pulls again.
                self.go(Step::BuildFailed(reason));
            }
            Event::Pulled(_) => {}
            Event::Finished(Ok(())) if self.pulling => {
                self.pulling = false;
                self.message =
                    "Player received. Prepare the game on this device to finish setup.".into();
                self.go(Step::FindGame);
            }
            Event::Finished(Ok(())) => self.finish_build(),
            Event::Finished(Err(reason)) => self.go(Step::BuildFailed(reason)),
            Event::FinishedSetup { result: Ok(()), .. } => self.go(Step::Done),
            Event::FinishedSetup {
                steam: true,
                result: Err(reason),
            } => self.go(Step::SteamFailed(reason)),
            Event::FinishedSetup {
                steam: false,
                result: Err(reason),
            } => {
                self.go(Step::DeviceAndSteam);
                self.message = reason;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acnh_core::platform::Os;
    fn vm() -> FirstRunVm {
        FirstRunVm::new(PathBuf::from("/fake"))
    }
    #[test]
    fn in_game_mode_add_to_steam_is_a_message_not_a_button() {
        let mut vm = FirstRunVm::new(std::path::PathBuf::from("/fake"));
        vm.step = Step::DeviceAndSteam;
        vm.steam_game_mode = true;
        vm.steam_applicable = false;
        assert_eq!(vm.options(), vec!["Change profile", "Done"]);
        let text = vm.title();
        assert!(text.contains("Desktop Mode"), "{text}");
        assert!(text.contains("quit Steam"), "{text}");
    }

    #[test]
    fn manual_address_retains_errors_and_edits_at_caret() {
        let mut vm = vm();
        vm.step = Step::NoHubFound;
        vm.activate(1);
        for c in "127.0.0.1".chars() {
            vm.insert_address(c);
        }
        vm.host_caret = 3;
        vm.insert_address('f');
        assert_eq!(vm.host, "127f.0.0.1");
        vm.delete_address();
        assert_eq!(vm.host, "127.0.0.1");
        vm.host = "8.8.8.8".into();
        vm.host_caret = vm.host.len();
        vm.activate(22);
        assert_eq!(vm.step, Step::EnterAddress);
        assert!(vm.message.contains("home-network"));
        assert_eq!(vm.host, "8.8.8.8");
        vm.handle(Nav::Back);
        assert_eq!(vm.step, Step::NoHubFound);
    }

    #[test]
    fn failed_connection_can_retry_or_edit_without_losing_the_address() {
        let mut vm = vm();
        vm.step = Step::NoHubFound;
        vm.activate(1);
        for c in "127.0.0.1".chars() {
            vm.insert_address(c);
        }
        vm.activate(22);
        assert!(matches!(vm.take_request(), Some(Request::Connect(_))));
        vm.event(Event::Connected(Err("Hub unavailable".into())));
        assert_eq!(vm.options(), ["Retry", "Edit", "Cancel"]);
        vm.activate(0);
        assert!(matches!(vm.take_request(), Some(Request::Connect(_))));
        vm.event(Event::Connected(Err("Hub unavailable".into())));
        vm.activate(1);
        assert!(vm.keypad_open());
        assert_eq!(vm.host, "127.0.0.1");
    }
    fn after_build(relay_available: bool, relay_set_up: bool) -> FirstRunVm {
        let mut vm = vm();
        vm.relay_available = relay_available;
        vm.relay_set_up = relay_set_up;
        vm.step = Step::GetBuild;
        vm.event(Event::Finished(Ok(())));
        vm
    }

    #[test]
    fn the_relay_step_comes_after_the_build_and_before_add_to_steam() {
        let mut vm = after_build(true, false);
        assert_eq!(vm.step, Step::Relay);
        assert_eq!(vm.step_number(), 5);
        assert_eq!(
            vm.options(),
            ["Nextcloud", "Google Drive", "Dropbox", "Skip"]
        );
        assert!(!vm.keypad_open());
        // Skip goes on to the device and Steam with save sync off.
        vm.handle(Nav::Down);
        vm.handle(Nav::Down);
        vm.handle(Nav::Down);
        assert_eq!(vm.relay.options()[vm.relay.focus], "Skip");
        vm.handle(Nav::Accept);
        assert_eq!(vm.step, Step::DeviceAndSteam);
        assert_eq!(vm.step_number(), 6);
        assert!(!vm.relay_set_up, "skipped: save sync stays off");
        assert!(vm.options().contains(&"Done".to_string()));
    }

    #[test]
    fn the_relay_step_is_skipped_when_set_up_or_not_available() {
        assert_eq!(after_build(true, true).step, Step::DeviceAndSteam);
        assert_eq!(after_build(false, false).step, Step::DeviceAndSteam);
    }

    #[test]
    fn back_from_the_relay_step_goes_to_the_step_before_it() {
        let mut vm = after_build(true, false);
        vm.handle(Nav::Back);
        assert_eq!(vm.step, Step::FindGame);
        // From the Nextcloud form, Back goes to the choice first, then out.
        let mut vm = after_build(true, false);
        vm.handle(Nav::Accept);
        assert_eq!(vm.title().split(':').next(), Some("Nextcloud"));
        vm.handle(Nav::Back);
        assert_eq!(vm.step, Step::Relay);
        assert_eq!(vm.relay.options()[0], "Nextcloud");
        vm.handle(Nav::Back);
        assert_eq!(vm.step, Step::FindGame);
    }

    #[test]
    fn a_finished_setup_goes_on_and_remembers_the_account() {
        let mut vm = after_build(true, false);
        let account = relay_setup::Account {
            service: relay_setup::Service::Nextcloud,
            name: "alex".into(),
            address: Some("https://cloud.test".into()),
        };
        vm.relay_outcome(relay_setup::Outcome::Done(account));
        assert_eq!(vm.step, Step::DeviceAndSteam);
        assert!(vm.relay_set_up);
    }

    #[test]
    fn local_path_names_errors_and_builds_after_check() {
        let mut vm = vm();
        vm.handle(Nav::Accept);
        vm.handle(Nav::Accept);
        assert!(matches!(vm.take_request(), Some(Request::Folders(_))));
        vm.event(Event::Folders(vec![]));
        vm.handle(Nav::Accept);
        assert!(matches!(vm.take_request(), Some(Request::Check(_))));
        vm.event(Event::Checked(Err("exefs/sdk is missing".into())));
        assert!(vm.title().contains("exefs/sdk"));
        vm.handle(Nav::Accept);
        vm.handle(Nav::Accept);
        vm.take_request();
        vm.event(Event::Checked(Err(
            "Supported versions: 3.0.2, 3.0.3, 2.0.7, 1.0.0".into(),
        )));
        for version in ["3.0.2", "3.0.3", "2.0.7", "1.0.0"] {
            assert!(vm.title().contains(version));
        }
        vm.handle(Nav::Accept);
        vm.handle(Nav::Accept);
        vm.take_request();
        vm.event(Event::Checked(Ok("3.0.2".into())));
        assert!(matches!(vm.take_request(), Some(Request::Build(_))));
        vm.event(Event::Stage(Stage::Build));
        vm.event(Event::Finished(Ok(())));
        assert_eq!(vm.step, Step::DeviceAndSteam);
        vm.activate(0);
        assert_eq!(vm.step, Step::ChooseProfile);
        vm.activate(2);
        vm.activate(if vm.steam_applicable { 2 } else { 1 });
        assert!(matches!(
            vm.take_request(),
            Some(Request::Finish {
                profile: 2,
                steam: None
            })
        ));
        vm.event(Event::FinishedSetup {
            steam: false,
            result: Ok(()),
        });
        assert_eq!(vm.step, Step::Done);
    }
    fn one_hub() -> Vec<Found> {
        vec![Found {
            hub: "desktop".into(),
            addr: "127.0.0.1".parse().unwrap(),
            port: 1234,
            targets: vec![Os::Linux],
        }]
    }

    #[test]
    fn pairing_opened_from_a_page_starts_at_find_hub_and_returns_paired_without_a_pull() {
        let mut vm = vm();
        vm.open_pairing();
        assert_eq!(vm.step, Step::FindHub);
        assert!(matches!(vm.take_request(), Some(Request::Discover)));
        vm.event(Event::Hubs(Ok(one_hub())));
        vm.activate(0);
        assert!(matches!(vm.take_request(), Some(Request::Pair(..))));
        vm.event(Event::PairDigits("012345".into()));
        assert_eq!(vm.title(), "Check that the hub shows 012345");
        vm.activate(0);
        assert!(matches!(vm.take_request(), Some(Request::PairAnswer(true))));
        assert_eq!(vm.take_pair_exit(), None, "still waiting for the hub");
        vm.event(Event::Paired(Ok(())));
        assert_eq!(vm.take_request(), None, "no pull: the page gets its answer");
        assert_eq!(
            vm.take_pair_exit(),
            Some(PairExit::Paired("desktop".into()))
        );
        assert!(!vm.pair_only);
        assert_eq!(vm.take_pair_exit(), None, "told once");
    }

    #[test]
    fn back_from_pairing_opened_from_a_page_returns_with_nothing_changed() {
        // Back from the hub list.
        let mut vm = vm();
        vm.open_pairing();
        vm.take_request();
        vm.event(Event::Hubs(Ok(one_hub())));
        vm.handle(Nav::Back);
        assert_eq!(vm.take_pair_exit(), Some(PairExit::Back));
        assert_eq!(vm.endpoint, None);
        // From the digits: Back answers no, goes to the hub list; Back again leaves.
        let mut vm = self::vm();
        vm.open_pairing();
        vm.take_request();
        vm.event(Event::Hubs(Ok(one_hub())));
        vm.activate(0);
        vm.take_request();
        vm.event(Event::PairDigits("012345".into()));
        vm.handle(Nav::Back);
        assert!(matches!(
            vm.take_request(),
            Some(Request::PairAnswer(false))
        ));
        assert_eq!(vm.step, Step::FindHub);
        assert_eq!(vm.take_pair_exit(), None);
        vm.handle(Nav::Back);
        assert_eq!(vm.take_pair_exit(), Some(PairExit::Back));
        // No hub found, and Enter address, lead back the same way.
        let mut vm = self::vm();
        vm.open_pairing();
        vm.take_request();
        vm.event(Event::Hubs(Ok(vec![])));
        assert_eq!(vm.step, Step::NoHubFound);
        vm.activate(1);
        assert_eq!(vm.step, Step::EnterAddress);
        vm.handle(Nav::Back);
        assert_eq!(vm.step, Step::NoHubFound);
        vm.handle(Nav::Back);
        assert_eq!(vm.take_pair_exit(), Some(PairExit::Back));
    }

    #[test]
    fn client_pulls_player_and_prepared_game_and_finishes() {
        let mut vm = vm();
        vm.activate(1);
        assert!(matches!(vm.take_request(), Some(Request::Discover)));
        vm.event(Event::Hubs(Ok(vec![Found {
            hub: "test".into(),
            addr: "127.0.0.1".parse().unwrap(),
            port: 1234,
            targets: vec![Os::Linux],
        }])));
        vm.activate(0);
        assert!(matches!(vm.take_request(), Some(Request::Pair(..))));
        vm.event(Event::PairDigits("012345".into()));
        vm.activate(0);
        assert!(matches!(vm.take_request(), Some(Request::PairAnswer(true))));
        vm.event(Event::Paired(Err(PairFailed::Mismatch)));
        assert_eq!(vm.pair_status, PairStatus::Mismatch);
        vm.activate(0);
        assert!(matches!(vm.take_request(), Some(Request::Pair(..))));
        vm.event(Event::PairDigits("654321".into()));
        vm.activate(0);
        vm.take_request();
        vm.event(Event::Paired(Ok(())));
        assert_eq!(vm.pair_status, PairStatus::Matched);
        assert!(matches!(vm.take_request(), Some(Request::Pull(..))));
        vm.event(Event::Pulled(Err("offline".into())));
        vm.activate(0);
        assert!(matches!(vm.take_request(), Some(Request::Pull(..))));
        // The hub sent the player and the prepared game: the same last steps as a local
        // preparation, then Done.
        vm.event(Event::Pulled(Ok(None)));
        assert_eq!(vm.step, Step::DeviceAndSteam);
        vm.event(Event::FinishedSetup {
            steam: false,
            result: Ok(()),
        });
        assert_eq!(vm.step, Step::Done);
    }

    fn at_pair() -> FirstRunVm {
        let mut vm = vm();
        vm.step = Step::FindHub;
        vm.hubs = vec![Found {
            hub: "desktop".into(),
            addr: "192.168.1.20".parse().unwrap(),
            port: 47865,
            targets: vec![Os::current()],
        }];
        vm.activate(0);
        vm
    }

    #[test]
    fn pair_connects_then_shows_the_digits_with_codes_match_and_back() {
        let mut vm = at_pair();
        assert_eq!(vm.step, Step::Pair);
        assert_eq!(vm.step_number(), 3);
        assert_eq!(
            vm.take_request(),
            Some(Request::Pair(
                "192.168.1.20:47865".parse().unwrap(),
                "desktop".into()
            ))
        );
        assert!(vm.busy);
        assert_eq!(vm.title(), "Connecting to desktop…");
        vm.event(Event::PairDigits("004213".into()));
        assert_eq!(vm.pair_status, PairStatus::Waiting);
        // Leading zeros are shown, and nothing is typed: no digit pad.
        assert_eq!(vm.title(), "Check that the hub shows 004213");
        assert_eq!(vm.options(), ["Codes match", "Back"]);
        assert!(!vm.keypad_open());
        assert_eq!(vm.focus, 0);
    }

    #[test]
    fn codes_match_sends_the_confirmation_and_waits_for_the_hub() {
        let mut vm = at_pair();
        vm.take_request();
        vm.event(Event::PairDigits("123456".into()));
        vm.handle(Nav::Accept);
        assert_eq!(vm.take_request(), Some(Request::PairAnswer(true)));
        assert!(vm.busy);
        assert!(vm.pair_accepted);
        assert!(vm.title().contains("Waiting for the hub to confirm"));
        assert!(vm.title().contains("123456"));
        vm.event(Event::Paired(Ok(())));
        assert_eq!(vm.step, Step::GetBuild);
        assert!(matches!(vm.take_request(), Some(Request::Pull(..))));
    }

    #[test]
    fn back_cancels_the_waiting_attempt_and_returns_to_the_hub_list() {
        let mut vm = at_pair();
        vm.take_request();
        vm.event(Event::PairDigits("123456".into()));
        vm.handle(Nav::Right);
        assert_eq!(vm.options()[vm.focus], "Back");
        vm.handle(Nav::Accept);
        assert_eq!(vm.take_request(), Some(Request::PairAnswer(false)));
        assert_eq!(vm.step, Step::FindHub);
        // The same from the controller's Back.
        let mut vm = at_pair();
        vm.take_request();
        vm.event(Event::PairDigits("123456".into()));
        vm.handle(Nav::Back);
        assert_eq!(vm.take_request(), Some(Request::PairAnswer(false)));
        assert_eq!(vm.step, Step::FindHub);
        // While connecting, the runner is told the same way.
        let mut vm = at_pair();
        vm.take_request();
        vm.cancel_pair();
        assert_eq!(vm.take_request(), Some(Request::PairAnswer(false)));
        assert_eq!(vm.step, Step::FindHub);
        assert!(!vm.busy);
    }

    #[test]
    fn mismatch_and_expired_offer_retry_with_new_digits() {
        for (failed, status) in [
            (PairFailed::Mismatch, PairStatus::Mismatch),
            (PairFailed::Expired, PairStatus::Expired),
        ] {
            let mut vm = at_pair();
            vm.take_request();
            vm.event(Event::PairDigits("123456".into()));
            vm.activate(0);
            vm.take_request();
            vm.event(Event::Paired(Err(failed)));
            assert_eq!(vm.pair_status, status);
            assert_eq!(vm.step, Step::Pair);
            assert_eq!(vm.options(), ["Retry", "Back"]);
            assert!(!vm.message.is_empty());
            assert!(!vm.title().contains("123456"));
            vm.handle(Nav::Accept);
            assert!(matches!(vm.take_request(), Some(Request::Pair(..))));
            assert_eq!(vm.pair_status, PairStatus::Waiting);
            assert!(vm.code.is_empty());
            // Back from a finished attempt tells nobody: nothing waits.
            vm.event(Event::Paired(Err(PairFailed::Other("busy".into()))));
            assert_eq!(vm.message, "busy");
            vm.handle(Nav::Back);
            assert_eq!(vm.take_request(), None);
            assert_eq!(vm.step, Step::FindHub);
        }
    }

    #[test]
    fn pairing_from_a_typed_address_goes_back_to_the_address() {
        let mut vm = vm();
        vm.step = Step::NoHubFound;
        vm.activate(1);
        for c in "192.168.1.20".chars() {
            vm.insert_address(c);
        }
        vm.activate(22);
        vm.take_request();
        vm.event(Event::Connected(Ok(())));
        assert_eq!(vm.step, Step::Pair);
        assert!(matches!(vm.take_request(), Some(Request::Pair(..))));
        vm.event(Event::PairDigits("123456".into()));
        vm.handle(Nav::Back);
        assert_eq!(vm.step, Step::EnterAddress);
        assert_eq!(vm.host, "192.168.1.20");
    }

    #[test]
    fn a_pull_from_a_hub_with_no_game_for_this_device_offers_local_preparation() {
        let mut vm = vm();
        vm.pulling = true;
        vm.step = Step::GetBuild;
        vm.event(Event::Pulled(Ok(Some(
            "This hub has no prepared game for this device.".into(),
        ))));
        assert_eq!(vm.step, Step::FindGame);
        assert!(vm.message.contains("no prepared game"));
        assert!(vm.message.contains("Prepare the game"));
        assert!(!vm.pulling);
        // A failed pull offers Retry, which pulls again.
        vm.pulling = true;
        vm.step = Step::GetBuild;
        vm.event(Event::Pulled(Err("offline".into())));
        assert!(matches!(vm.step, Step::BuildFailed(_)));
        assert!(vm.pulling);
    }

    #[test]
    fn cloud_first_welcome_offers_dropbox_and_downloads_after_sign_in() {
        let mut vm = vm();
        vm.relay_available = true;
        vm.cloud_game_offered = true;
        let opts = vm.options();
        assert_eq!(
            opts,
            vec![
                "Sign in with Dropbox",
                "Choose a local game folder",
                "Pull from a hub on this network",
            ]
        );
        vm.activate(0);
        assert_eq!(vm.step, Step::Relay);
        vm.relay_outcome(relay_setup::Outcome::Done(relay_setup::Account {
            service: relay_setup::Service::Dropbox,
            name: "u@example.com".into(),
            address: None,
        }));
        assert_eq!(vm.step, Step::GetBuild);
        assert!(matches!(
            vm.take_request(),
            Some(Request::CloudDownloadAndSync)
        ));
        vm.event(Event::Progress(40));
        assert_eq!(vm.progress, 40);
        assert!(vm.title().contains("40%"));
        vm.event(Event::CloudSyncFinished(Ok(None)));
        // The same last step as a local Prepare, then Finish.
        assert_eq!(vm.step, Step::DeviceAndSteam);
        assert_eq!(vm.progress, -1);
        assert!(vm.message.is_empty());
        vm.activate(if vm.steam_applicable { 2 } else { 1 });
        assert!(matches!(vm.take_request(), Some(Request::Finish { .. })));
        vm.event(Event::FinishedSetup {
            steam: false,
            result: Ok(()),
        });
        assert_eq!(vm.step, Step::Done);
    }

    #[test]
    fn cloud_download_shows_why_the_island_was_not_synced() {
        let mut vm = vm();
        vm.cloud_game_offered = true;
        vm.activate(0);
        vm.relay_outcome(relay_setup::Outcome::Done(relay_setup::Account {
            service: relay_setup::Service::Dropbox,
            name: "u@example.com".into(),
            address: None,
        }));
        let _ = vm.take_request();
        vm.event(Event::CloudSyncFinished(Ok(Some(
            "The island is held by another device.".into(),
        ))));
        assert_eq!(vm.step, Step::DeviceAndSteam);
        assert!(vm.message.contains("held by another device"));
    }

    #[test]
    fn cloud_game_is_not_offered_where_none_can_exist() {
        let mut vm = vm();
        vm.relay_available = true;
        vm.cloud_game_offered = false;
        assert_eq!(
            vm.options(),
            vec![
                "Choose a local game folder",
                "Pull from a hub on this network"
            ]
        );
    }

    #[test]
    fn cancelling_the_cloud_download_returns_to_the_first_choice() {
        let mut vm = vm();
        vm.cloud_game_offered = true;
        vm.activate(0);
        vm.relay_outcome(relay_setup::Outcome::Done(relay_setup::Account {
            service: relay_setup::Service::Dropbox,
            name: "u@example.com".into(),
            address: None,
        }));
        let _ = vm.take_request();
        vm.event(Event::Progress(10));
        vm.cloud_cancelled();
        assert_eq!(vm.step, Step::Welcome);
        assert_eq!(vm.progress, -1);
        assert!(vm.message.contains("cancelled"));
    }

    #[test]
    fn cloud_download_failure_shows_error_and_allows_fallback() {
        let mut vm = vm();
        vm.relay_available = true;
        vm.cloud_game_offered = true;
        vm.activate(0);
        vm.relay_outcome(relay_setup::Outcome::Done(relay_setup::Account {
            service: relay_setup::Service::Dropbox,
            name: "u@example.com".into(),
            address: None,
        }));
        let _ = vm.take_request();
        vm.event(Event::CloudSyncFinished(Err("no manifest".into())));
        assert_eq!(vm.step, Step::BuildFailed("no manifest".into()));
        assert_eq!(
            vm.options(),
            vec!["Retry", "Choose a local game folder", "Copy log"]
        );
        vm.activate(1);
        assert_eq!(vm.step, Step::PickFolder);
        assert!(matches!(vm.take_request(), Some(Request::Folders(_))));
    }

    #[test]
    fn system_picker_is_offered_only_where_it_works() {
        let mut vm = FirstRunVm::new(PathBuf::from("/h"));
        vm.step = Step::PickFolder;
        vm.folders = vec![PathBuf::from("/h/a"), PathBuf::from("/h/b")];
        vm.system_picker = false;
        assert_eq!(
            vm.options(),
            vec!["Use this folder", "Parent folder", "a", "b"]
        );
        vm.activate(3);
        assert_eq!(vm.folder, PathBuf::from("/h/b"));
        vm.step = Step::PickFolder;
        vm.busy = false;
        vm.system_picker = true;
        assert_eq!(
            vm.options(),
            vec![
                "Use this folder",
                "Parent folder",
                "Open system folder picker",
                "a",
                "b"
            ]
        );
        vm.activate(2);
        assert!(matches!(
            vm.take_request(),
            Some(Request::SystemPickFolder(_))
        ));
        vm.event(Event::SystemPicked(None));
        assert!(!vm.message.is_empty());
    }
}
