//! Guided setup state machine (`FirstRunVm`), independent of Slint and the operating system.
//!
//! `FirstRunVm` owns the pure MVVM state, titles, option lists, and focus indices for the six
//! first-run wizard steps (and standalone hub pairing overlays), while submodules handle manual
//! address entry (`address`), six-digit pairing (`pair`), and step/event transitions
//! (`transitions`). Background I/O runs separately in `crate::first_run::runner`.

use crate::vm::relay_setup::RelaySetupVm;
use crate::vm::Nav;
use acnh_core::hub::Found;
use acnh_core::profile;
use acnh_core::recipe::Stage;
use std::net::SocketAddr;
use std::path::PathBuf;

mod address;
mod pair;
#[cfg(test)]
mod tests;
mod transitions;

/// Guidance shown when a hub pull delivered the player binary without a prepared game bundle.
pub(super) const PULL_PLAYER_ONLY_MESSAGE: &str =
    "Player received. Prepare the game on this device to finish setup.";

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

    pub fn take_request(&mut self) -> Option<Request> {
        self.request.take()
    }

    pub(super) fn request(&mut self, request: Request) {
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

    pub(super) fn go(&mut self, step: Step) {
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
            Step::EnterAddress => address::ADDRESS_KEYS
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
}
