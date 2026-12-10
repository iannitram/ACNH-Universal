//! State constructors, fleet drift evaluation, and status queries for [`super::ContinuePageVm`].
//!
//! Holds initialization, save-card updates, missing-build / CPU-level warnings, and busy-state
//! predicates so [`super::ContinuePageVm`] stays decoupled from `crate::play::Session` I/O.

use std::path::PathBuf;

use acnh_core::fleet::{self, DeviceRecord, Drift};
use acnh_core::savecard::SaveCard;

use crate::local_time::local_offset;

use super::helpers::is_version_newer;
use super::{
    ConflictView, ContinuePageVm, ContinueState, FocusTarget, OffsetFn, Page, PlayAction, Request,
    SyncStep,
};

impl Default for ContinuePageVm {
    fn default() -> Self {
        Self::new(None, None)
    }
}

impl ContinuePageVm {
    /// The page shown now.
    pub fn page(&self) -> Page {
        self.page
    }

    pub fn settings_open(&self) -> bool {
        self.page == Page::Settings
    }

    pub fn saves_open(&self) -> bool {
        self.page == Page::Saves
    }

    pub fn fleet_open(&self) -> bool {
        self.page == Page::Fleet
    }

    pub fn new(local_card: Option<SaveCard>, this_device: Option<DeviceRecord>) -> Self {
        let state = if local_card.is_some() {
            ContinueState::Ready
        } else {
            ContinueState::NoIsland
        };
        Self {
            state,
            local_card,
            relay_card: None,
            play_action: Some(PlayAction::Play),
            conflict: None,
            focus: FocusTarget::Play,
            page: Page::Continue,
            last_error: None,
            status_message: None,
            warning_text: None,
            this_device,
            saved_by: None,
            auto_resolve: true,
            home: PathBuf::new(),
            conflict_step: SyncStep::Pull,
            offset: OffsetFn(local_offset),
            status_job: false,
            request: None,
            build_request: Request::Build,
            build_configured: false,
            build_note: None,
        }
    }

    /// Whether the About overlay is open.
    pub fn about_open(&self) -> bool {
        self.page == Page::About
    }

    pub fn state(&self) -> &ContinueState {
        &self.state
    }

    pub fn local_card(&self) -> Option<&SaveCard> {
        self.local_card.as_ref()
    }

    pub fn relay_card(&self) -> Option<&SaveCard> {
        self.relay_card.as_ref()
    }

    pub fn play_action(&self) -> Option<PlayAction> {
        self.play_action
    }

    pub fn conflict(&self) -> Option<&ConflictView> {
        self.conflict.as_ref()
    }

    pub fn focus(&self) -> FocusTarget {
        self.focus
    }

    pub fn status_message(&self) -> Option<&str> {
        self.status_message.as_deref()
    }

    pub fn warning_text(&self) -> Option<&str> {
        self.warning_text.as_deref()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn card_status(&self) -> &'static str {
        match self.state {
            ContinueState::Ready => "Up to date",
            ContinueState::RelayNewer => "Newer on another device",
            ContinueState::LocalNewer => "Newer here",
            ContinueState::PushFailed(_) => "Not synced yet",
            ContinueState::NoIsland => "No island yet",
            ContinueState::RelayUnavailable => "Not synced yet",
            ContinueState::SyncOff => "Save sync is off",
            ContinueState::Conflict => "Unresolved conflict",
            ContinueState::Held { .. } => "Open on another device",
            _ => "",
        }
    }

    pub fn enable_build_actions(&mut self) {
        self.build_configured = true;
    }

    /// Mark an unavailable build before the player can start it.
    pub fn set_build_missing(&mut self, local: bool) {
        self.build_request = Request::Build;
        self.state = ContinueState::BuildMissing;
        self.build_note = None;
        self.play_action = Some(if local {
            PlayAction::Prepare
        } else {
            PlayAction::Pull
        });
    }

    /// The note shown under the card while the build is missing: the "Prepare again" line
    /// when the game folder was built on a newer CPU than this one (`a150deb`).
    pub fn set_build_note(&mut self, note: impl Into<String>) {
        self.build_note = Some(note.into());
    }

    pub fn begin_status(&mut self) -> bool {
        if matches!(
            self.state,
            ContinueState::Ready
                | ContinueState::NoIsland
                | ContinueState::SyncOff
                | ContinueState::RelayNewer
                | ContinueState::LocalNewer
                | ContinueState::RelayUnavailable
                | ContinueState::RelayError(_)
        ) {
            self.state = ContinueState::CheckingStatus;
            true
        } else {
            false
        }
    }

    /// The job the last press asked for, once: the driver runs it and reports back through
    /// `on_play_event`.
    pub fn take_request(&mut self) -> Option<Request> {
        self.request.take()
    }

    /// The island as it is on this device now (read again after a job changed it).
    pub fn set_local_card(&mut self, card: Option<SaveCard>) {
        self.local_card = card;
        match (&self.state, self.local_card.is_some()) {
            (ContinueState::NoIsland, true) => self.state = ContinueState::Ready,
            (ContinueState::Ready, false) => self.state = ContinueState::NoIsland,
            _ => {}
        }
    }

    /// Set an unresolved conflict with both cards.
    pub fn set_conflict(&mut self, this_card: SaveCard, relay_card: SaveCard) {
        let conflict = ConflictView::new(this_card, relay_card);
        self.conflict = Some(conflict);
        self.state = ContinueState::Conflict;
        self.play_action = Some(PlayAction::ResolveConflict);
        self.focus = FocusTarget::Play;
    }

    /// Set the device record that made the latest save and re-evaluate drift.
    pub fn set_saved_by(&mut self, saved_by: DeviceRecord) {
        self.saved_by = Some(saved_by);
        self.show_drift();
    }

    /// The device that made the island, found after a play or a sync: a warning shows only
    /// when the page is idle at Ready, so it never replaces a step, a conflict or a hold.
    pub fn update_saved_by(&mut self, saved_by: DeviceRecord) {
        self.saved_by = Some(saved_by);
        if self.state == ContinueState::Ready {
            self.show_drift();
        }
    }

    /// Check if there is drift between this device and the latest save's creator.
    pub fn check_drift(&self) -> (Drift, Option<String>, bool) {
        if let (Some(here), Some(by)) = (&self.this_device, &self.saved_by) {
            let drift = fleet::drift(here, by);
            if drift != Drift::None {
                let warning = fleet::warning(&drift, by);
                let newer_refused = match &drift {
                    Drift::Version { theirs, ours } => is_version_newer(theirs, ours),
                    _ => false,
                };
                return (drift, warning, newer_refused);
            }
        }
        (Drift::None, None, false)
    }

    /// Enter `Drift` with its warning when there is drift; true when it did.
    pub(super) fn show_drift(&mut self) -> bool {
        let (drift, warning, newer_refused) = self.check_drift();
        if drift == Drift::None {
            return false;
        }
        self.warning_text = warning;
        self.state = ContinueState::Drift {
            newer_save_refused: newer_refused,
        };
        if newer_refused {
            self.play_action = Some(PlayAction::Update);
            self.focus = FocusTarget::Update;
        } else {
            self.play_action = Some(PlayAction::Play);
            self.focus = FocusTarget::Play;
        }
        true
    }

    /// True while a job runs: presses wait for its result.
    pub fn busy(&self) -> bool {
        matches!(
            self.state,
            ContinueState::CheckingStatus
                | ContinueState::Syncing(_)
                | ContinueState::Playing
                | ContinueState::Saving
                | ContinueState::Updating(_)
        )
    }
}
