//! Pure view projection (`ContinuePageVm::view`) for `app/ui/continue.slint` and `saves.slint`.
//!
//! Translates [`super::ContinueState`], focus targets, conflict cards, and drift notes into plain
//! [`super::PageView`] strings and booleans that `crate::ui::to_slint` copies into Slint structs.

use super::helpers::{card_lines, device_name};
use super::{ConflictPhase, ContinuePageVm, ContinueState, FocusTarget, PageView, Side, SyncStep};

impl ContinuePageVm {
    /// The relay line on the Saves page, in words.
    fn saves_relay_line(&self) -> String {
        match &self.state {
            ContinueState::SyncOff => "Save sync is off. Turn it on in Settings.".to_string(),
            ContinueState::RelayUnavailable => {
                "Save-relay could not be reached. Sync now tries again.".to_string()
            }
            ContinueState::RelayError(reason) => format!("Save sync error: {reason}"),
            ContinueState::PushFailed(_) | ContinueState::LocalNewer => {
                "Waiting to send: this device's island is not on the relay yet.".to_string()
            }
            ContinueState::RelayNewer => "Newer on another device. Sync now gets it.".to_string(),
            ContinueState::NoIsland => "No island yet, so nothing to sync.".to_string(),
            ContinueState::CheckingStatus | ContinueState::Syncing(_) => {
                "Checking save sync.".to_string()
            }
            _ => match &self.local_card {
                Some(card) => format!(
                    "Last sync: {}",
                    card_lines(card, String::new(), self.offset).saved
                ),
                None => String::new(),
            },
        }
    }

    fn button_text(&self) -> String {
        match &self.state {
            // The warning holds the buttons.
            ContinueState::Drift { .. } => String::new(),
            ContinueState::Held { .. } => "Wait".to_string(),
            ContinueState::CheckingStatus => "Checking save sync".to_string(),
            ContinueState::Syncing(step) => step.label().to_string(),
            ContinueState::Saving => SyncStep::Push.label().to_string(),
            ContinueState::Updating(stage) => stage.clone(),
            _ => match self.play_action {
                Some(action) => action.label().to_string(),
                None => String::new(),
            },
        }
    }

    fn message(&self) -> String {
        if let Some(toast) = &self.status_message {
            return toast.clone();
        }
        if self.state == ContinueState::BuildMissing {
            if let Some(note) = &self.build_note {
                return note.clone();
            }
        }
        if let Some(conflict) = &self.conflict {
            let from = |side: Side| device_name(conflict.side_card(side));
            return match &conflict.phase {
                ConflictPhase::Pending => format!(
                    "This device and the relay ({}) both have a newer island. Nothing was \
                     changed: choose which one to keep.",
                    from(Side::Relay)
                ),
                ConflictPhase::Choosing { .. } => {
                    "The other island is kept as a backup in Backups.".to_string()
                }
                ConflictPhase::Resolving { selected } => {
                    format!("Backing up, then keeping the one from {}.", from(*selected))
                }
                ConflictPhase::Failed { selected, reason } => {
                    format!("Could not keep the one from {}: {reason}", from(*selected))
                }
            };
        }
        match &self.state {
            ContinueState::Held { device, since } => {
                format!(
                    "{device} has the island open since {}. Wait, or play anyway.",
                    acnh_core::savecard::readable_stamp_with(since, &self.offset.0)
                )
            }
            ContinueState::NoIsland => "A new island starts when the game does.".to_string(),
            ContinueState::RelayUnavailable => {
                "Save-relay could not be reached. The game starts once the island has synced."
                    .to_string()
            }
            ContinueState::SyncOff => "Turn on save sync in Settings.".to_string(),
            ContinueState::RelayError(reason) => format!("The relay could not sync: {reason}"),
            ContinueState::PlayerFailed { exit, log_hint } if *exit < 0 => {
                format!("The game did not start: {log_hint}")
            }
            ContinueState::PlayerFailed { exit, log_hint } => {
                format!("The game stopped with an error (exit {exit}). {log_hint}")
            }
            ContinueState::PushFailed(reason) => {
                format!("The island is safe on this device but not on the relay yet: {reason}")
            }
            ContinueState::UpdateFailed(reason) => format!("The update did not finish: {reason}"),
            _ => String::new(),
        }
    }

    /// What the page draws now.
    pub fn view(&self) -> PageView {
        let chooser = match &self.conflict {
            Some(conflict) if conflict.phase != ConflictPhase::Pending => Some((
                card_lines(
                    &conflict.this_card,
                    conflict.badges(Side::This),
                    self.offset,
                ),
                card_lines(
                    &conflict.relay_card,
                    conflict.badges(Side::Relay),
                    self.offset,
                ),
            )),
            _ => None,
        };
        let in_drift = matches!(self.state, ContinueState::Drift { .. });
        PageView {
            status: self.card_status().to_string(),
            card: self
                .local_card
                .as_ref()
                .map(|card| card_lines(card, String::new(), self.offset)),
            message: self.message(),
            button: self.button_text(),
            button_enabled: self.available(FocusTarget::Play),
            chooser,
            keep_enabled: self.available(FocusTarget::Keep(Side::This)),
            warning: match &self.warning_text {
                Some(warning) if in_drift => warning.clone(),
                _ => String::new(),
            },
            play_anyway: (in_drift && self.available(FocusTarget::Play))
                || self.available(FocusTarget::PlayAnyway),
            update_available: self.available(FocusTarget::Update),
            held: matches!(self.state, ContinueState::Held { .. }),
            back: self.available(FocusTarget::Back),
            pages_enabled: self.available(FocusTarget::Saves),
            page: self.page,
            saves_relay: self.saves_relay_line(),
            sync_now: self.sync_now_enabled(),
            focus: self.focus,
        }
    }
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;
