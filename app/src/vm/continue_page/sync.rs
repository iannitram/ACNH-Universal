//! Pure `PlayEvent` reducer and save-relay conflict state machine for [`super::ContinuePageVm`].
//!
//! Folds background sync, backup, game-exit, and hub-update events from `crate::play::Session`
//! into [`super::ContinueState`], ensuring save conflicts and held locks always require explicit
//! player confirmation before replacing local or remote island data.

use acnh_core::launch::{RelayStatus, Sync};
use acnh_core::prepare::redact;
use acnh_core::Error;

use super::helpers::device_name;
use super::{
    ConflictPhase, ContinuePageVm, ContinueState, FocusTarget, Page, PlayAction, PlayEvent,
    Request, Side, SyncStep,
};

impl ContinuePageVm {
    /// Leave the Saves page for Continue, where the answer is shown; any other page stays open.
    fn close_saves(&mut self) {
        if self.page == Page::Saves {
            self.page = Page::Continue;
        }
    }

    pub(super) fn set_phase(&mut self, phase: ConflictPhase) {
        if let Some(conflict) = &mut self.conflict {
            conflict.phase = phase;
        }
    }

    pub(super) fn focus_keep(&mut self, side: Side) {
        self.set_phase(ConflictPhase::Choosing { focused: side });
        self.focus = FocusTarget::Keep(side);
    }

    /// Back to `Pending`: both cards stay, nothing was written.
    pub(super) fn close_chooser(&mut self) {
        self.set_phase(ConflictPhase::Pending);
        self.play_action = Some(PlayAction::ResolveConflict);
        self.focus = FocusTarget::Play;
    }

    /// A fresh Accept on a Keep button (or Retry for the same choice): the choice is
    /// committed, and the relay is asked to keep that side.
    pub(super) fn start_resolving(&mut self, selected: Side) -> bool {
        self.set_phase(ConflictPhase::Resolving { selected });
        self.play_action = None;
        if self.auto_resolve {
            self.finish_resolving(Ok(()));
        } else {
            self.request = Some(Request::Sync {
                step: self.conflict_step,
                keep: Some(selected.keep()),
            });
        }
        true
    }

    fn finish_resolving(&mut self, result: std::result::Result<(), String>) {
        if let Some(conflict) = &mut self.conflict {
            if let ConflictPhase::Resolving { selected } = conflict.phase {
                match result {
                    Ok(()) => {
                        let kept_card = conflict.side_card(selected).clone();
                        let dev = device_name(&kept_card);
                        self.status_message =
                            Some(format!("Kept the one from {dev}. The other is in Backups."));
                        self.local_card = Some(kept_card);
                        self.conflict = None;
                        self.state = ContinueState::Ready;
                        self.play_action = Some(PlayAction::Play);
                        self.focus = FocusTarget::Play;
                    }
                    Err(reason) => {
                        conflict.phase = ConflictPhase::Failed { selected, reason };
                        self.play_action = Some(PlayAction::Retry);
                        self.focus = FocusTarget::Play;
                    }
                }
            }
        }
    }

    fn reason(&self, error: &Error) -> String {
        redact(&error.to_string(), &self.home)
    }

    fn resolving(&self) -> bool {
        matches!(
            self.conflict.as_ref().map(|conflict| &conflict.phase),
            Some(ConflictPhase::Resolving { .. })
        )
    }

    /// Take in what a running job reports (`Request`, run by the driver).
    pub fn on_play_event(&mut self, event: PlayEvent) {
        match event {
            // While a choice is being kept, the chooser shows its own progress.
            PlayEvent::Step(_) if self.conflict.is_some() => {}
            PlayEvent::Step(SyncStep::Push) => {
                self.state = ContinueState::Saving;
                self.play_action = Some(PlayAction::Saving);
            }
            PlayEvent::Step(step) => {
                self.state = ContinueState::Syncing(step);
                self.play_action = Some(PlayAction::Syncing);
            }
            PlayEvent::Playing => {
                self.state = ContinueState::Playing;
                self.play_action = Some(PlayAction::Playing);
            }
            PlayEvent::Conflict {
                step,
                server,
                local,
            } => {
                let mut this_card = local;
                let mut relay_card = server;
                if let Some(picture) = self.local_card.as_ref().map(|card| &card.picture) {
                    if this_card.picture.as_os_str().is_empty() {
                        this_card.picture = picture.clone();
                    }
                    if relay_card.picture.as_os_str().is_empty() {
                        relay_card.picture = picture.clone();
                    }
                }
                self.relay_card = Some(relay_card.clone());
                self.auto_resolve = false;
                self.conflict_step = step;
                // The chooser is on the Continue page: a Sync now from Saves hands it over.
                self.close_saves();
                self.status_job = false;
                self.status_message = None;
                self.set_conflict(this_card, relay_card);
            }
            PlayEvent::Held { device, since } => {
                self.conflict = None;
                self.close_saves();
                self.status_job = false;
                self.state = ContinueState::Held { device, since };
                self.focus = FocusTarget::Play;
                self.play_action = Some(PlayAction::Play);
            }
            PlayEvent::Status(result) => {
                self.status_job = false;
                // The page's own check, or the end of a job that ends with one (Retry, Sync
                // now): neither may interrupt a play or a pending conflict.
                let at_launch = self.state == ContinueState::CheckingStatus;
                if self.accepts_status() {
                    match result {
                        Ok(RelayStatus::Held { device, since }) => {
                            self.on_play_event(PlayEvent::Held { device, since })
                        }
                        Ok(RelayStatus::RelayNewer(card)) => {
                            self.relay_card = Some(card);
                            self.state = ContinueState::RelayNewer;
                            self.play_action = Some(PlayAction::Play);
                        }
                        // A push the relay does not have yet goes first, before any pull or Play.
                        Ok(RelayStatus::LocalNewer) if at_launch => self.start_retry(),
                        Ok(RelayStatus::LocalNewer) => {
                            self.state = ContinueState::LocalNewer;
                            self.play_action = Some(PlayAction::Play);
                        }
                        Ok(RelayStatus::Conflict { server, local }) => {
                            self.on_play_event(PlayEvent::Conflict {
                                step: SyncStep::Pull,
                                server,
                                local,
                            })
                        }
                        Ok(RelayStatus::Unavailable) => self.fail(ContinueState::RelayUnavailable),
                        Ok(RelayStatus::Off) => {
                            self.state = ContinueState::SyncOff;
                            self.play_action = Some(PlayAction::Play);
                        }
                        Ok(_) => {
                            self.state = if self.local_card.is_some() {
                                ContinueState::Ready
                            } else {
                                ContinueState::NoIsland
                            };
                            self.play_action = Some(PlayAction::Play);
                            if !at_launch {
                                self.status_message = Some("Save sync is up to date.".to_string());
                            }
                        }
                        Err(error) => {
                            let reason = self.reason(&error);
                            self.fail(ContinueState::RelayError(reason));
                        }
                    }
                }
            }
            PlayEvent::Played(result) => {
                self.status_message = None;
                self.focus = FocusTarget::Play;
                match result {
                    // A waiting push comes before a failed exit: Retry must send it first.
                    Ok(played) if played.pushed == Sync::Offline => {
                        self.fail(ContinueState::PushFailed("the relay did not answer".into()));
                    }
                    Ok(played) if played.exit_code != 0 => {
                        self.fail(ContinueState::PlayerFailed {
                            exit: played.exit_code,
                            log_hint: "The newest file in the logs folder says why.".to_string(),
                        });
                    }
                    Ok(played) => {
                        self.state = if played.pulled == Sync::Off {
                            ContinueState::SyncOff
                        } else {
                            ContinueState::Ready
                        };
                        self.play_action = Some(PlayAction::Play);
                    }
                    Err(Error::RelayUnreachable) => self.fail(ContinueState::RelayUnavailable),
                    Err(error) => {
                        let reason = self.reason(&error);
                        self.fail(match self.state {
                            ContinueState::Playing => ContinueState::PlayerFailed {
                                exit: -1,
                                log_hint: reason,
                            },
                            ContinueState::Saving => ContinueState::PushFailed(reason),
                            _ => ContinueState::RelayError(reason),
                        });
                    }
                }
            }
            PlayEvent::Synced(result) => {
                // A transfer of Retry or Sync now: the status that follows decides the page.
                if self.status_job {
                    return;
                }
                // Save sync was turned off in Settings while a conflict or a failed push was
                // showing: there is nothing left to send or keep, so leave both states.
                if matches!(result, Ok(Sync::Off)) {
                    self.conflict = None;
                    self.relay_card = None;
                    self.close_saves();
                    self.focus = FocusTarget::Play;
                    self.state = ContinueState::SyncOff;
                    self.play_action = Some(PlayAction::Play);
                    return;
                }
                let outcome = match result {
                    Ok(Sync::Done(_) | Sync::Resolved { .. }) => Ok(()),
                    Ok(Sync::Off | Sync::Offline) => Err("the relay did not answer".to_string()),
                    Ok(Sync::Held { .. }) => {
                        Err("the island is open on another device".to_string())
                    }
                    Ok(Sync::Conflict { .. }) => {
                        Err("the relay still reports a conflict".to_string())
                    }
                    Err(error) => Err(self.reason(&error)),
                };
                if self.resolving() {
                    self.finish_resolving(outcome);
                } else {
                    // A push tried again.
                    self.focus = FocusTarget::Play;
                    match outcome {
                        Ok(()) => {
                            self.state = ContinueState::Ready;
                            self.play_action = Some(PlayAction::Play);
                        }
                        Err(reason) => self.fail(ContinueState::PushFailed(reason)),
                    }
                }
            }
            PlayEvent::BuildProgress(stage) => {
                if stage.contains("; skipped") {
                    self.status_message = Some(stage.clone());
                }
                self.state = ContinueState::Updating(stage);
            }
            PlayEvent::Updated(result) => {
                self.focus = FocusTarget::Play;
                match result {
                    Ok(()) => {
                        self.state = ContinueState::Ready;
                        self.play_action = Some(PlayAction::Play);
                    }
                    Err(error) => {
                        self.status_message = None;
                        let reason = self.reason(&error);
                        self.fail(ContinueState::UpdateFailed(reason));
                    }
                }
            }
        }
    }

    /// Whether a relay status may change the page now: the page's own check, a waiting push,
    /// a sync now, or a push that was sent after the game. Never during a play or a conflict.
    fn accepts_status(&self) -> bool {
        matches!(
            self.state,
            ContinueState::Ready
                | ContinueState::NoIsland
                | ContinueState::CheckingStatus
                | ContinueState::Syncing(_)
                | ContinueState::Saving
        )
    }

    /// Enter a failed state: its reason is shown and the one button reads Retry.
    fn fail(&mut self, state: ContinueState) {
        self.state = state;
        self.play_action = Some(PlayAction::Retry);
    }
}

#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;
