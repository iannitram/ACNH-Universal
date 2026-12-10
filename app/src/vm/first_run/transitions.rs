//! Pure wizard step transitions, `Back` routing, cloud/relay handoffs, and worker [`Event`]
//! reduction for [`FirstRunVm`].
//!
//! Every transition mutates in-memory view-model state and records at most one outbound
//! [`Request`] for `app/src/first_run/runner.rs` to execute off the UI thread.

use super::{Event, FirstRunVm, PairExit, Request, Step, PULL_PLAYER_ONLY_MESSAGE};
use crate::vm::relay_setup;
use std::net::SocketAddr;
use std::path::PathBuf;

impl FirstRunVm {
    /// Activate option `index` on the current wizard [`Step`].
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
            Step::EnterAddress => self.activate_address(index),
            Step::Pair => self.activate_pair(index),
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

    /// The cloud download was cancelled: back to the first choice. The partial files stay, so
    /// the next try continues from them.
    pub fn cloud_cancelled(&mut self) {
        self.cloud_downloading = false;
        self.pulling = false;
        self.progress = -1;
        self.message = "Download cancelled. What was downloaded is kept for the next try.".into();
        self.go(Step::Welcome);
    }

    /// Emit [`Request::Finish`] with the chosen device profile and optional Steam shortcut path.
    pub(super) fn finish_setup(&mut self, add_steam: bool) {
        self.message.clear();
        self.request(Request::Finish {
            profile: self.profile,
            steam: add_steam.then(|| self.folder.clone()),
        });
    }

    /// Enter [`Step::Relay`] pre-selected on `service` so a completed sign-in proceeds directly to
    /// [`Request::CloudDownloadAndSync`].
    pub(super) fn start_cloud_sign_in(&mut self, service: relay_setup::Service) {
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

    /// Navigate one step backward, cancelling any waiting pairing attempt or closing a standalone
    /// pairing overlay when at the hub list root.
    pub(super) fn back(&mut self) {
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

    /// Advance once the game is on this device (prepared locally or pulled from a hub): offer save
    /// sync when available and not yet configured, else proceed to [`Step::DeviceAndSteam`].
    pub(super) fn finish_build(&mut self) {
        if self.relay_available && !self.relay_set_up {
            self.relay.reset();
            self.go(Step::Relay);
        } else {
            self.go(Step::DeviceAndSteam);
        }
    }

    /// Fold one completed background [`Event`] from `first_run::runner` into the wizard state.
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
            Event::PairDigits(digits) => self.on_pair_digits(digits),
            Event::Paired(result) => self.on_paired(result),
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
                self.message = PULL_PLAYER_ONLY_MESSAGE.into();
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
