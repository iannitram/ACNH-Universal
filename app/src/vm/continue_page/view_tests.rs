//! Unit tests verifying [`super::ContinuePageVm::view`] text, button visibility, and drift labels.
#![cfg(test)]

use acnh_core::launch::{Played, RelayStatus, Sync};
use acnh_core::Error;

use crate::vm::continue_page::test_support::*;
use crate::vm::continue_page::{
    ContinuePageVm, ContinueState, FocusTarget, OffsetFn, PlayEvent, Request,
};
use crate::vm::Nav;

#[test]
fn a_build_from_a_newer_cpu_asks_for_prepare_again_on_the_page() {
    let mut vm = ContinuePageVm::default();
    vm.set_build_missing(true);
    vm.set_build_note(acnh_core::prepare::PREPARE_AGAIN);
    assert_eq!(vm.state(), &ContinueState::BuildMissing);
    assert_eq!(vm.view().button, "Prepare");
    assert!(vm.view().message.contains("Prepare again"));
    // Preparing (or any later build-missing state without a note) does not keep it.
    vm.set_build_missing(true);
    assert_eq!(vm.view().message, "");
}

#[test]
fn the_drift_view_holds_the_warning_and_its_buttons() {
    let mut vm = ContinuePageVm::new(
        Some(fake_card(1000, "handheld", 1000, "3.0.2")),
        Some(fake_device("handheld", "3.0.2", "b1")),
    );
    vm.saved_by = Some(fake_device("desktop", "3.0.2", "b2"));
    assert!(!vm.click(FocusTarget::Play));
    // The warning is on the page and nothing was started.
    assert_eq!(vm.take_request(), None);
    let view = vm.view();
    assert_eq!(
        view.warning,
        "desktop made this save with another build of ACNH Universal. \
             Update this device first, or play on."
    );
    assert!(view.play_anyway);
    assert!(view.back);
    assert_eq!(view.button, "");
    assert!(!view.pages_enabled);

    // Update is one move away, and Accept on it asks for the update.
    vm.handle(Nav::Right);
    assert_eq!(vm.focus(), FocusTarget::Update);
    assert!(vm.handle(Nav::Accept));
    assert_eq!(vm.take_request(), Some(Request::Update));
    vm.on_play_event(PlayEvent::Updated(Err(Error::Hub(
        "no hub is paired".to_string(),
    ))));
    assert!(matches!(vm.state(), ContinueState::UpdateFailed(_)));
    assert_eq!(vm.view().button, "Retry");

    // A save from a newer version: no Play anyway; Back leaves the warning.
    let mut vm = ContinuePageVm::new(
        Some(fake_card(1000, "handheld", 1000, "3.0.2")),
        Some(fake_device("handheld", "3.0.2", "b1")),
    );
    vm.set_saved_by(fake_device("desktop", "3.0.3", "b2"));
    let view = vm.view();
    assert!(!view.warning.is_empty());
    assert!(!view.play_anyway);
    assert!(!vm.click(FocusTarget::Play));
    assert_eq!(vm.take_request(), None);
    assert!(!vm.click(FocusTarget::Back));
    assert_eq!(vm.state(), &ContinueState::Ready);
    assert_eq!(vm.view().warning, "");
}

#[test]
fn cards_and_the_held_message_show_local_time() {
    let mut vm = ContinuePageVm::new(
        Some(fake_card(1_793_620_799, "AMD handheld", 0, "3.0.2")),
        None,
    );
    vm.offset = OffsetFn(plus_one_hour);
    let saved = vm.view().card.expect("a card is shown").saved;
    assert_eq!(saved, "AMD handheld, 2026-11-02 12:59");
    assert!(!saved.contains("UTC"));

    vm.on_play_event(PlayEvent::Held {
        device: "other".into(),
        since: "2026-11-17T10:00:00Z".into(),
    });
    let message = vm.view().message;
    assert!(message.contains("since 2026-11-17 11:00."));
    assert!(!message.contains("UTC"));
}

#[test]
fn the_saves_page_says_the_relay_state_in_words() {
    assert!(with_status(Ok(RelayStatus::Off))
        .view()
        .saves_relay
        .contains("Save sync is off"));
    assert!(with_status(Ok(RelayStatus::Unavailable))
        .view()
        .saves_relay
        .contains("could not be reached"));
    assert!(
        with_status(Err(Error::Saves("the credential store is locked".into())))
            .view()
            .saves_relay
            .contains("credential store is locked")
    );
    assert!(with_status(Ok(RelayStatus::Ready))
        .view()
        .saves_relay
        .starts_with("Last sync: amd-handheld"));
    let newer = with_status(Ok(RelayStatus::RelayNewer(fake_card(
        2000,
        "strix-tablet",
        7200,
        "3.0.2",
    ))));
    assert!(newer.view().saves_relay.contains("Newer on another device"));

    // A waiting push: the game quit and the push could not reach the relay.
    let mut waiting = with_status(Ok(RelayStatus::Ready));
    waiting.on_play_event(PlayEvent::Played(Ok(Played {
        pulled: done(),
        exit_code: 0,
        pushed: Sync::Offline,
    })));
    assert!(waiting.view().saves_relay.contains("Waiting to send"));
}
