//! Pure D-pad, controller, keyboard, and click focus transitions for [`super::ContinuePageVm`].
//!
//! Computes which [`super::FocusTarget`] buttons are enabled in the current state and moves Rust's
//! explicit focus cursor across Wide and Narrow layouts (`Play`, conflict cards, `Update`, and the
//! bottom page strip) without relying on Slint's internal widget focus.

use crate::vm::Nav;

use super::{
    ConflictPhase, ContinuePageVm, ContinueState, FocusTarget, Page, PlayAction, Request, Side,
    SyncStep, PAGE_ROW,
};

impl ContinuePageVm {
    /// Whether `target` can be pressed in this state (what the page draws enabled).
    pub(super) fn available(&self, target: FocusTarget) -> bool {
        if self.busy() {
            return false;
        }
        if self.page != Page::Continue {
            // Only Back works under an open page.
            return target == FocusTarget::Back;
        }
        let phase = self.conflict.as_ref().map(|conflict| &conflict.phase);
        let in_drift = matches!(self.state, ContinueState::Drift { .. });
        let held = matches!(self.state, ContinueState::Held { .. });
        match target {
            FocusTarget::PlayAnyway => held,
            FocusTarget::Keep(_) => matches!(phase, Some(ConflictPhase::Choosing { .. })),
            FocusTarget::Update => {
                in_drift
                    || (self.build_configured
                        && self.local_card.is_some()
                        && matches!(
                            self.state,
                            ContinueState::Ready
                                | ContinueState::SyncOff
                                | ContinueState::RelayNewer
                                | ContinueState::LocalNewer
                        ))
            }

            FocusTarget::Back => {
                in_drift
                    || held
                    || matches!(
                        phase,
                        Some(ConflictPhase::Choosing { .. } | ConflictPhase::Failed { .. })
                    )
            }
            FocusTarget::Play => {
                self.play_action.is_some()
                    && self.state
                        != ContinueState::Drift {
                            newer_save_refused: true,
                        }
            }
            _ => !in_drift && !held && matches!(phase, None | Some(ConflictPhase::Pending)),
        }
    }

    /// A click or tap on a button: the same as moving focus there and pressing Accept (Back
    /// is the Back press). Returns true if an action was committed.
    pub fn click(&mut self, target: FocusTarget) -> bool {
        if !self.available(target) {
            return false;
        }
        match target {
            FocusTarget::Back => self.handle(Nav::Back),
            FocusTarget::Keep(side) => {
                self.focus_keep(side);
                self.handle(Nav::Accept)
            }
            _ => {
                self.focus = target;
                self.handle(Nav::Accept)
            }
        }
    }

    /// Handle controller or keyboard navigation input. Returns true if an action was committed.
    pub fn handle(&mut self, nav: Nav) -> bool {
        if self.busy() {
            return false;
        }
        if self.page != Page::Continue {
            match nav {
                // Back returns to Continue with the focus on the last page's button.
                Nav::Back => {
                    self.focus = self.page.button().unwrap_or(self.focus);
                    self.page = Page::Continue;
                }
                Nav::Prev => self.switch_page(self.page.prev()),
                Nav::Next => self.switch_page(self.page.next()),
                // The Saves page's one action is Sync now.
                Nav::Accept if self.page == Page::Saves => return self.sync_now(),
                _ => {}
            }
            return false;
        }
        match nav {
            Nav::Quit => false,
            Nav::Menu => self.click(FocusTarget::Settings),
            Nav::Prev | Nav::Next => false,
            Nav::Accept => {
                // Accept clears the toast; what it starts may set a new one.
                self.status_message = None;
                self.handle_screen_nav(nav)
            }
            _ => self.handle_screen_nav(nav),
        }
    }

    fn handle_screen_nav(&mut self, nav: Nav) -> bool {
        let phase = self
            .conflict
            .as_ref()
            .map(|conflict| conflict.phase.clone());
        match phase {
            Some(ConflictPhase::Pending) => match nav {
                // The press that opens the chooser never picks a save.
                Nav::Accept if self.focus == FocusTarget::Play => {
                    if let Some(newer) = self.conflict.as_ref().map(|conflict| conflict.newer) {
                        self.focus_keep(newer);
                        self.play_action = None;
                    }
                    return false;
                }
                Nav::Back => return false,
                _ => {} // focus moves between Resolve conflict and the page row, below
            },
            Some(ConflictPhase::Choosing { focused }) => {
                match nav {
                    Nav::Left => self.focus_keep(Side::This),
                    Nav::Right => self.focus_keep(Side::Relay),
                    Nav::Back => self.close_chooser(),
                    Nav::Accept => return self.start_resolving(focused),
                    _ => {}
                }
                return false;
            }
            Some(ConflictPhase::Resolving { .. }) => return false,
            Some(ConflictPhase::Failed { selected, .. }) => {
                match nav {
                    Nav::Accept => return self.start_resolving(selected),
                    Nav::Back => self.close_chooser(),
                    _ => {}
                }
                return false;
            }
            None => {}
        }

        if matches!(self.state, ContinueState::Held { .. }) {
            match nav {
                Nav::Back => {
                    self.state = ContinueState::Ready;
                    self.focus = FocusTarget::Play;
                }
                Nav::Right | Nav::Down => self.focus = FocusTarget::PlayAnyway,
                Nav::Left | Nav::Up => self.focus = FocusTarget::Play,
                Nav::Accept if self.focus == FocusTarget::PlayAnyway => {
                    self.state = ContinueState::Syncing(SyncStep::Backup);
                    self.request = Some(Request::PlayAnyway);
                    return true;
                }
                Nav::Accept => {
                    self.state = ContinueState::CheckingStatus;
                    self.request = Some(Request::Status);
                    return true;
                }
                _ => {}
            }
            return false;
        }

        if let ContinueState::Drift { newer_save_refused } = self.state {
            match nav {
                Nav::Back => {
                    self.state = ContinueState::Ready;
                    self.warning_text = None;
                    self.play_action = Some(PlayAction::Play);
                    self.focus = FocusTarget::Play;
                }
                Nav::Accept if newer_save_refused || self.focus == FocusTarget::Update => {
                    return self.start_update();
                }
                // Play anyway.
                Nav::Accept if self.focus == FocusTarget::Play => return self.start_play(),
                Nav::Right | Nav::Down
                    if !newer_save_refused && self.focus == FocusTarget::Play =>
                {
                    self.focus = FocusTarget::Update;
                }
                Nav::Left | Nav::Up if !newer_save_refused && self.focus == FocusTarget::Update => {
                    self.focus = FocusTarget::Play;
                }
                _ => {}
            }
            return false;
        }

        let in_row = PAGE_ROW.iter().position(|target| *target == self.focus);
        match (in_row, nav) {
            (None, Nav::Accept) if self.focus == FocusTarget::Play => return self.accept_play(),
            (None, Nav::Accept)
                if self.focus == FocusTarget::Update && self.available(FocusTarget::Update) =>
            {
                return self.start_update();
            }
            (None, Nav::Right)
                if self.focus == FocusTarget::Play && self.available(FocusTarget::Update) =>
            {
                self.focus = FocusTarget::Update;
            }
            (None, Nav::Left) if self.focus == FocusTarget::Update => {
                self.focus = FocusTarget::Play
            }
            (None, Nav::Down) if matches!(self.focus, FocusTarget::Play | FocusTarget::Update) => {
                self.focus = FocusTarget::Saves;
            }
            (Some(_), Nav::Up) => self.focus = FocusTarget::Play,
            (Some(at), Nav::Left) if at > 0 => self.focus = PAGE_ROW[at - 1],
            (Some(at), Nav::Right) if at + 1 < PAGE_ROW.len() => self.focus = PAGE_ROW[at + 1],
            (Some(at), Nav::Accept) => {
                if let Some(page) = Page::opened_by(PAGE_ROW[at]) {
                    self.page = page;
                }
            }
            _ => {}
        }
        false
    }

    /// Prev/Next on a page: show `page` instead, as its button on Continue would open it, with
    /// that button focused for Back. `handle` has already refused it while a job runs.
    fn switch_page(&mut self, page: Page) {
        if let Some(button) = page.button() {
            self.page = page;
            self.focus = button;
        }
    }

    /// Accept on the one Play button outside the chooser and the drift warning.
    fn accept_play(&mut self) -> bool {
        // Save sync is set up and the relay cannot be reached: the one button sends the waiting
        // push and checks again. It never starts the game (2.06a).
        if self.state == ContinueState::RelayUnavailable {
            self.status_message = None;
            self.start_retry();
            return true;
        }
        if matches!(
            self.state,
            ContinueState::BuildMissing | ContinueState::UpdateFailed(_)
        ) {
            self.status_message = None;
            let label = if self.build_request == Request::Update {
                "Starting update"
            } else {
                "Preparing build"
            };
            self.state = ContinueState::Updating(label.into());
            self.play_action = Some(PlayAction::Syncing);
            self.request = Some(self.build_request);
            return true;
        }
        if matches!(self.state, ContinueState::PushFailed(_)) {
            // The game has already run: only the push is tried again.
            self.state = ContinueState::Saving;
            self.play_action = Some(PlayAction::Saving);
            self.request = Some(Request::Sync {
                step: SyncStep::Push,
                keep: None,
            });
            return true;
        }
        if self.show_drift() {
            return false;
        }
        self.start_play()
    }

    fn start_update(&mut self) -> bool {
        self.status_message = None;
        self.state = ContinueState::Updating("Starting update".into());
        self.play_action = Some(PlayAction::Syncing);
        self.build_request = Request::Update;
        self.request = Some(Request::Update);
        true
    }

    fn start_play(&mut self) -> bool {
        self.state = ContinueState::Syncing(SyncStep::Pull);
        self.play_action = Some(PlayAction::Syncing);
        self.request = Some(Request::Play);
        true
    }

    /// The waiting push (and then the status): used at open and by Retry. Play is not enabled
    /// until it has succeeded.
    pub(super) fn start_retry(&mut self) {
        self.state = ContinueState::Syncing(SyncStep::Push);
        self.play_action = Some(PlayAction::Syncing);
        self.focus = FocusTarget::Play;
        self.status_job = true;
        self.request = Some(Request::Retry);
    }

    pub(super) fn sync_now_enabled(&self) -> bool {
        self.page == Page::Saves
            && self.conflict.is_none()
            && matches!(
                self.state,
                ContinueState::Ready
                    | ContinueState::NoIsland
                    | ContinueState::RelayNewer
                    | ContinueState::LocalNewer
                    | ContinueState::PushFailed(_)
                    | ContinueState::RelayUnavailable
                    | ContinueState::RelayError(_)
            )
    }

    /// Sync now on the Saves page (Accept there). Returns true if it started.
    pub fn sync_now(&mut self) -> bool {
        if !self.sync_now_enabled() {
            return false;
        }
        self.status_message = None;
        self.state = ContinueState::Syncing(SyncStep::Pull);
        self.play_action = Some(PlayAction::Syncing);
        self.status_job = true;
        self.request = Some(Request::SyncNow);
        true
    }
}

#[cfg(test)]
#[path = "input_tests.rs"]
mod tests;
