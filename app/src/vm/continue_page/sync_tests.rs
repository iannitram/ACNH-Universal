//! Unit tests for [`super::ContinuePageVm`] save-sync transitions, conflict resolution, and errors.
#![cfg(test)]

use std::path::PathBuf;

use acnh_core::launch::{Keep, Played, RelayStatus, Sync};
use acnh_core::savecard;
use acnh_core::Error;

use crate::vm::continue_page::test_support::*;
use crate::vm::continue_page::{
    ConflictPhase, ContinuePageVm, ContinueState, FocusTarget, OffsetFn, PlayAction, PlayEvent,
    Request, Side, SyncStep,
};
use crate::vm::Nav;

#[test]
fn forced_conflict_shows_two_cards_and_keeps_the_one_picked() {
    let this_card = fake_card(1000, "AMD handheld", 3600, "3.0.2");
    let relay_card = fake_card(2000, "Strix Halo tablet", 7200, "3.0.2");
    let mut vm = ContinuePageVm::new(Some(this_card.clone()), None);

    // Force conflict:
    vm.set_conflict(this_card.clone(), relay_card.clone());
    assert_eq!(vm.state(), &ContinueState::Conflict);
    assert_eq!(vm.play_action(), Some(PlayAction::ResolveConflict));
    let conflict = vm.conflict().expect("conflict view exists");
    assert_eq!(conflict.phase, ConflictPhase::Pending);
    assert_eq!(conflict.newer, Side::Relay);
    assert_eq!(conflict.longer_play, Side::Relay);
    assert!(!conflict.versions_differ);

    // Accept opens the chooser:
    assert!(!vm.handle(Nav::Accept));
    assert_eq!(vm.play_action(), None);
    let conflict = vm.conflict().expect("conflict view exists");
    assert_eq!(
        conflict.phase,
        ConflictPhase::Choosing {
            focused: Side::Relay
        }
    );
    // Shows both cards side by side:
    assert_eq!(conflict.this_card, this_card);
    assert_eq!(conflict.relay_card, relay_card);

    // Switch focus to This:
    assert!(!vm.handle(Nav::Left));
    let conflict = vm.conflict().expect("conflict view exists");
    assert_eq!(
        conflict.phase,
        ConflictPhase::Choosing {
            focused: Side::This
        }
    );

    // Commit choice of This:
    assert!(vm.handle(Nav::Accept));
    assert_eq!(vm.state(), &ContinueState::Ready);
    assert_eq!(vm.play_action(), Some(PlayAction::Play));
    assert_eq!(vm.focus(), FocusTarget::Play);
    assert_eq!(vm.local_card(), Some(&this_card));
    assert_eq!(
        vm.status_message(),
        Some("Kept the one from AMD handheld. The other is in Backups.")
    );

    // Now test picking Relay instead:
    vm.set_conflict(this_card.clone(), relay_card.clone());
    vm.handle(Nav::Accept); // Open chooser, default focused on newer (Relay)
    assert!(vm.handle(Nav::Accept)); // Commit choice of Relay
    assert_eq!(vm.state(), &ContinueState::Ready);
    assert_eq!(vm.local_card(), Some(&relay_card));
    assert_eq!(
        vm.status_message(),
        Some("Kept the one from Strix Halo tablet. The other is in Backups.")
    );
}

#[test]
fn back_from_chooser_returns_to_pending_without_writes() {
    let this_card = fake_card(1000, "AMD handheld", 3600, "3.0.2");
    let relay_card = fake_card(2000, "Strix Halo tablet", 7200, "3.0.2");
    let mut vm = ContinuePageVm::new(Some(this_card.clone()), None);

    vm.set_conflict(this_card.clone(), relay_card.clone());
    vm.handle(Nav::Accept); // Open chooser
    assert!(matches!(
        vm.conflict().unwrap().phase,
        ConflictPhase::Choosing { .. }
    ));

    // Back returns to Pending:
    vm.handle(Nav::Back);
    assert_eq!(vm.conflict().unwrap().phase, ConflictPhase::Pending);
    assert_eq!(vm.play_action(), Some(PlayAction::ResolveConflict));
    assert_eq!(vm.focus(), FocusTarget::Play);
    assert_eq!(vm.local_card(), Some(&this_card));
}

#[test]
fn conflict_failure_and_retry_flow() {
    let this_card = fake_card(1000, "AMD handheld", 3600, "3.0.2");
    let relay_card = fake_card(2000, "Strix Halo tablet", 7200, "3.0.2");
    let mut vm = ContinuePageVm::new(Some(this_card.clone()), None);
    vm.auto_resolve = false; // test manual resolution transitions

    vm.set_conflict(this_card.clone(), relay_card.clone());
    vm.handle(Nav::Accept); // Open chooser
    vm.handle(Nav::Accept); // Choose Side::Relay -> enters Resolving
    assert_eq!(
        vm.conflict().unwrap().phase,
        ConflictPhase::Resolving {
            selected: Side::Relay
        }
    );

    // Simulate failure:
    vm.finish_resolving(Err("disk full".to_string()));
    assert_eq!(
        vm.conflict().unwrap().phase,
        ConflictPhase::Failed {
            selected: Side::Relay,
            reason: "disk full".to_string()
        }
    );

    // Retry re-enters Resolving:
    vm.handle(Nav::Accept);
    assert_eq!(
        vm.conflict().unwrap().phase,
        ConflictPhase::Resolving {
            selected: Side::Relay
        }
    );

    // Now succeed:
    vm.finish_resolving(Ok(()));
    assert_eq!(vm.state(), &ContinueState::Ready);
    assert_eq!(vm.local_card(), Some(&relay_card));
}

#[test]
fn a_relay_conflict_shows_two_cards_and_sends_the_pick_to_the_relay() {
    let this_card = fake_card(1000, "AMD handheld", 3600, "3.0.2");
    let relay_card = fake_card(2000, "Strix Halo tablet", 7200, "3.0.2");
    let mut vm = ContinuePageVm::new(Some(this_card.clone()), None);
    vm.offset = OffsetFn(|_| 0);
    assert!(vm.handle(Nav::Accept));
    assert_eq!(vm.take_request(), Some(Request::Play));

    relay_conflict(&mut vm, SyncStep::Pull);
    assert_eq!(vm.state(), &ContinueState::Conflict);
    assert_eq!(vm.relay_card(), Some(&relay_card));
    // No answer was chosen for the player.
    assert_eq!(vm.take_request(), None);
    let view = vm.view();
    assert_eq!(view.button, "Resolve conflict");
    assert_eq!(view.status, "Unresolved conflict");
    assert_eq!(view.chooser, None);

    // Accept opens the chooser on the newer save and picks nothing.
    assert!(!vm.handle(Nav::Accept));
    assert_eq!(vm.take_request(), None);
    let view = vm.view();
    let (this, relay) = view.chooser.expect("both cards are shown");
    assert_eq!(
        this.saved,
        savecard::side_by_side_with(&this_card, &|_| 0)[0]
    );
    assert_eq!(
        this.played,
        savecard::side_by_side_with(&this_card, &|_| 0)[1]
    );
    assert_eq!(this.version, "Version 3.0.2");
    assert_eq!(this.badges, "");
    assert_eq!(
        relay.saved,
        savecard::side_by_side_with(&relay_card, &|_| 0)[0]
    );
    assert_eq!(
        relay.played,
        savecard::side_by_side_with(&relay_card, &|_| 0)[1]
    );
    assert_eq!(relay.badges, "Newer, Longer play");
    assert_eq!(view.focus, FocusTarget::Keep(Side::Relay));
    assert_eq!(view.button, "");
    assert!(view.keep_enabled);
    assert!(view.back);
    assert!(!view.pages_enabled);

    // The pick goes to the relay, at the step that found the conflict.
    assert!(vm.handle(Nav::Accept));
    assert_eq!(
        vm.take_request(),
        Some(Request::Sync {
            step: SyncStep::Pull,
            keep: Some(Keep::Server)
        })
    );
    // Not settled until the relay answers; a second press sends nothing.
    assert_eq!(vm.state(), &ContinueState::Conflict);
    assert!(!vm.view().keep_enabled);
    assert!(!vm.handle(Nav::Accept));
    assert!(!vm.click(FocusTarget::Keep(Side::This)));
    assert_eq!(vm.take_request(), None);
    vm.on_play_event(PlayEvent::Step(SyncStep::Backup));
    vm.on_play_event(PlayEvent::Step(SyncStep::Pull));
    assert_eq!(vm.state(), &ContinueState::Conflict);

    vm.on_play_event(PlayEvent::Synced(Ok(done())));
    assert_eq!(vm.state(), &ContinueState::Ready);
    assert_eq!(vm.conflict(), None);
    assert_eq!(vm.focus(), FocusTarget::Play);
    assert_eq!(
        vm.status_message(),
        Some("Kept the one from Strix Halo tablet. The other is in Backups.")
    );
    assert_eq!(
        vm.view().message,
        "Kept the one from Strix Halo tablet. The other is in Backups."
    );
    // Keeping an island does not start the game.
    assert_eq!(vm.take_request(), None);
}

#[test]
fn keeping_this_one_sends_keep_local_and_a_failure_offers_retry_and_back() {
    let mut vm = ContinuePageVm::new(Some(fake_card(1000, "AMD handheld", 3600, "3.0.2")), None);
    vm.handle(Nav::Accept);
    vm.take_request();
    // Found after the game, at the push.
    relay_conflict(&mut vm, SyncStep::Push);
    assert!(!vm.click(FocusTarget::Play)); // opens the chooser
    assert!(vm.click(FocusTarget::Keep(Side::This)));
    let keep_this = Some(Request::Sync {
        step: SyncStep::Push,
        keep: Some(Keep::Local),
    });
    assert_eq!(vm.take_request(), keep_this);

    vm.on_play_event(PlayEvent::Synced(Ok(Sync::Offline)));
    assert_eq!(
        vm.conflict().map(|conflict| conflict.phase.clone()),
        Some(ConflictPhase::Failed {
            selected: Side::This,
            reason: "the relay did not answer".to_string()
        })
    );
    let view = vm.view();
    assert_eq!(view.button, "Retry");
    assert_eq!(
        view.message,
        "Could not keep the one from AMD handheld: the relay did not answer"
    );
    assert!(view.back);
    assert!(!view.keep_enabled);

    // Retry sends the same choice again.
    assert!(vm.handle(Nav::Accept));
    assert_eq!(vm.take_request(), keep_this);
    vm.on_play_event(PlayEvent::Synced(Err(Error::Saves(
        "no room in /home/user/backups".to_string(),
    ))));
    assert!(matches!(
        vm.conflict().map(|conflict| &conflict.phase),
        Some(ConflictPhase::Failed { .. })
    ));

    // Back leaves the conflict unresolved, with nothing sent.
    assert!(!vm.click(FocusTarget::Back));
    assert_eq!(
        vm.conflict().map(|conflict| conflict.phase.clone()),
        Some(ConflictPhase::Pending)
    );
    assert_eq!(vm.view().button, "Resolve conflict");
    assert_eq!(vm.take_request(), None);
}

#[test]
fn a_pending_conflict_does_not_trap_focus_or_open_from_another_button() {
    let mut vm = ContinuePageVm::new(Some(fake_card(1000, "AMD handheld", 3600, "3.0.2")), None);
    vm.set_conflict(
        fake_card(1000, "AMD handheld", 3600, "3.0.2"),
        fake_card(2000, "Strix Halo tablet", 7200, "3.0.2"),
    );
    vm.handle(Nav::Down);
    assert_eq!(vm.focus(), FocusTarget::Saves);
    assert!(!vm.handle(Nav::Accept));
    assert_eq!(
        vm.conflict().map(|conflict| conflict.phase.clone()),
        Some(ConflictPhase::Pending)
    );
    assert_eq!(vm.view().page, crate::vm::continue_page::Page::Saves);
    vm.handle(Nav::Back);
    vm.handle(Nav::Up);
    assert_eq!(vm.focus(), FocusTarget::Play);
    // Back while the conflict is pending does nothing.
    assert!(!vm.handle(Nav::Back));
    assert_eq!(vm.state(), &ContinueState::Conflict);
}

#[test]
fn missing_build_requests_preparation_and_reports_progress() {
    let mut vm = ContinuePageVm::default();
    vm.set_build_missing(true);
    assert_eq!(vm.state(), &ContinueState::BuildMissing);
    assert_eq!(vm.view().button, "Prepare");
    assert!(vm.handle(Nav::Accept));
    assert_eq!(vm.take_request(), Some(Request::Build));
    vm.on_play_event(PlayEvent::BuildProgress("build".into()));
    assert_eq!(vm.view().button, "build");
    vm.on_play_event(PlayEvent::BuildProgress(
        "ios is not supported yet; skipped".into(),
    ));
    vm.on_play_event(PlayEvent::Updated(Ok(())));
    assert_eq!(vm.state(), &ContinueState::Ready);
    assert!(vm.view().message.contains("ios is not supported"));
}

#[test]
fn a_failed_push_is_tried_again_without_the_game() {
    let mut vm = ContinuePageVm::new(Some(fake_card(100, "handheld", 1000, "3.0.2")), None);
    vm.home = PathBuf::from("/home/user");
    vm.handle(Nav::Accept);
    vm.take_request();
    vm.on_play_event(PlayEvent::Playing);
    vm.on_play_event(PlayEvent::Step(SyncStep::Push));
    vm.on_play_event(PlayEvent::Played(Err(Error::Io(
        "cannot read /home/user/island".to_string(),
    ))));
    assert!(matches!(vm.state(), ContinueState::PushFailed(_)));
    let view = vm.view();
    assert_eq!(view.status, "Not synced yet");
    assert_eq!(view.button, "Retry");
    // The home folder is not shown.
    assert!(view.message.contains("~/island"));
    assert!(!view.message.contains("/home/user"));

    assert!(vm.handle(Nav::Accept));
    assert_eq!(
        vm.take_request(),
        Some(Request::Sync {
            step: SyncStep::Push,
            keep: None
        })
    );
    assert_eq!(vm.state(), &ContinueState::Saving);
    vm.on_play_event(PlayEvent::Synced(Ok(done())));
    assert_eq!(vm.state(), &ContinueState::Ready);
}

#[test]
fn errors_before_and_in_the_game_and_an_absent_relay_are_told_apart() {
    let mut vm = ContinuePageVm::new(Some(fake_card(100, "handheld", 1000, "3.0.2")), None);
    vm.handle(Nav::Accept);
    vm.on_play_event(PlayEvent::Step(SyncStep::Pull));
    vm.on_play_event(PlayEvent::Played(Err(Error::Saves(
        "bad manifest".to_string(),
    ))));
    assert!(matches!(vm.state(), ContinueState::RelayError(_)));
    assert_eq!(vm.play_action(), Some(PlayAction::Retry));

    vm.handle(Nav::Accept);
    assert_eq!(vm.take_request(), Some(Request::Play));
    vm.on_play_event(PlayEvent::Playing);
    vm.on_play_event(PlayEvent::Played(Err(Error::Io("no player".to_string()))));
    assert!(matches!(
        vm.state(),
        ContinueState::PlayerFailed { exit: -1, .. }
    ));

    vm.handle(Nav::Accept);
    vm.on_play_event(PlayEvent::Played(Ok(Played {
        pulled: done(),
        exit_code: 3,
        pushed: done(),
    })));
    assert!(matches!(
        vm.state(),
        ContinueState::PlayerFailed { exit: 3, .. }
    ));

    vm.handle(Nav::Accept);
    vm.on_play_event(PlayEvent::Played(Ok(Played {
        pulled: Sync::Offline,
        exit_code: 0,
        pushed: Sync::Offline,
    })));
    assert!(matches!(vm.state(), ContinueState::PushFailed(_)));
    assert_eq!(vm.view().status, "Not synced yet");
    assert_eq!(vm.view().button, "Retry");
}

#[test]
fn a_waiting_push_is_shown_before_a_failed_exit() {
    let mut vm = ContinuePageVm::new(Some(fake_card(100, "amd-handheld", 1000, "3.0.2")), None);
    vm.handle(Nav::Accept);
    vm.take_request();
    vm.on_play_event(PlayEvent::Played(Ok(Played {
        pulled: done(),
        exit_code: 3,
        pushed: Sync::Offline,
    })));
    assert!(matches!(vm.state(), ContinueState::PushFailed(_)));
    // Retry sends the push, not Play.
    assert!(vm.handle(Nav::Accept));
    assert_eq!(
        vm.take_request(),
        Some(Request::Sync {
            step: SyncStep::Push,
            keep: None
        })
    );
}

#[test]
fn sync_turned_off_leaves_a_failed_push() {
    let mut vm = ContinuePageVm::new(Some(fake_card(100, "amd-handheld", 1000, "3.0.2")), None);
    vm.handle(Nav::Accept);
    vm.take_request();
    vm.on_play_event(PlayEvent::Played(Ok(Played {
        pulled: done(),
        exit_code: 0,
        pushed: Sync::Offline,
    })));
    assert!(matches!(vm.state(), ContinueState::PushFailed(_)));
    assert!(vm.handle(Nav::Accept));
    vm.take_request();
    vm.on_play_event(PlayEvent::Synced(Ok(Sync::Off)));
    assert_eq!(vm.state(), &ContinueState::SyncOff);
    assert_eq!(vm.view().button, "Play");
}

#[test]
fn sync_turned_off_leaves_a_conflict() {
    let mut vm = ContinuePageVm::new(Some(fake_card(1000, "AMD handheld", 3600, "3.0.2")), None);
    vm.handle(Nav::Accept);
    vm.take_request();
    relay_conflict(&mut vm, SyncStep::Push);
    assert!(!vm.click(FocusTarget::Play));
    assert!(vm.click(FocusTarget::Keep(Side::This)));
    vm.take_request();
    vm.on_play_event(PlayEvent::Synced(Ok(Sync::Off)));
    assert!(vm.conflict().is_none());
    assert_eq!(vm.state(), &ContinueState::SyncOff);
}

#[test]
fn a_waiting_push_at_open_is_sent_before_play_is_enabled() {
    let mut vm = with_status(Ok(RelayStatus::LocalNewer));
    assert_eq!(vm.state(), &ContinueState::Syncing(SyncStep::Push));
    assert!(!vm.view().button_enabled);
    assert_eq!(vm.take_request(), Some(Request::Retry));

    // The push and the status after it: now Play is enabled.
    vm.on_play_event(PlayEvent::Status(Ok(RelayStatus::Ready)));
    assert_eq!(vm.state(), &ContinueState::Ready);
    assert!(vm.view().button_enabled);
    assert_eq!(vm.take_request(), None);
}

#[test]
fn retry_while_the_relay_is_unreachable_never_asks_for_play() {
    let mut vm = with_status(Ok(RelayStatus::Unavailable));
    assert_eq!(vm.state(), &ContinueState::RelayUnavailable);
    assert_eq!(vm.view().button, "Retry");
    assert_eq!(vm.view().status, "Not synced yet");
    assert!(vm.view().message.contains("could not be reached"));

    assert!(vm.handle(Nav::Accept));
    assert_eq!(vm.take_request(), Some(Request::Retry));
    assert_ne!(vm.take_request(), Some(Request::Play));
}

#[test]
fn a_device_with_no_island_that_pulls_one_with_sync_now_is_ready() {
    let mut vm = ContinuePageVm::new(None, None);
    assert_eq!(vm.state(), &ContinueState::NoIsland);
    vm.handle(Nav::Down);
    assert!(!vm.handle(Nav::Accept));
    assert!(vm.sync_now());
    assert_eq!(vm.take_request(), Some(Request::SyncNow));

    // The pull's transfer report, then the island is read again (as `Session::pump` does),
    // then the status that follows the pull.
    vm.on_play_event(PlayEvent::Synced(Ok(done())));
    vm.set_local_card(Some(fake_card(2000, "strix-tablet", 7200, "3.0.2")));
    assert_eq!(vm.state(), &ContinueState::Syncing(SyncStep::Pull));
    vm.on_play_event(PlayEvent::Status(Ok(RelayStatus::Ready)));
    assert_eq!(vm.state(), &ContinueState::Ready);
    assert_eq!(
        vm.local_card().map(|card| card.device.as_str()),
        Some("strix-tablet")
    );
    // The Saves page is still open over the page: Play waits until it is closed.
    assert!(!vm.view().button_enabled);
    vm.handle(Nav::Back);
    assert!(vm.view().button_enabled);
}

#[test]
fn a_transfer_report_during_sync_now_does_not_decide_the_page() {
    let mut vm = ContinuePageVm::new(Some(fake_card(100, "amd-handheld", 1000, "3.0.2")), None);
    vm.handle(Nav::Down);
    vm.handle(Nav::Accept);
    assert!(vm.sync_now());
    vm.take_request();
    // A failed transfer report is ignored: the status after it says what happened.
    vm.on_play_event(PlayEvent::Synced(Err(Error::Saves("disk full".into()))));
    assert_eq!(vm.state(), &ContinueState::Syncing(SyncStep::Pull));
    vm.on_play_event(PlayEvent::Status(Ok(RelayStatus::Unavailable)));
    assert_eq!(vm.state(), &ContinueState::RelayUnavailable);
}
