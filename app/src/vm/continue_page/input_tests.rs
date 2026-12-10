//! Unit tests for [`super::ContinuePageVm`] controller focus, page switching, and button clicks.
#![cfg(test)]

use acnh_core::launch::{Played, RelayStatus};

use crate::vm::continue_page::test_support::*;
use crate::vm::continue_page::{
    ContinuePageVm, ContinueState, FocusTarget, Page, PlayAction, PlayEvent, Request, Side,
    SyncStep,
};
use crate::vm::Nav;

#[test]
fn a_starts_the_flow_in_one_press() {
    let local = fake_card(100, "handheld", 1000, "3.0.2");
    let dev = fake_device("handheld", "3.0.2", "b1");
    let mut vm = ContinuePageVm::new(Some(local), Some(dev));
    assert_eq!(vm.state(), &ContinueState::Ready);
    assert_eq!(vm.focus(), FocusTarget::Play);
    assert_eq!(vm.play_action(), Some(PlayAction::Play));

    // One press of Accept (A button) starts the flow immediately!
    let started = vm.handle(Nav::Accept);
    assert!(started);
    assert_eq!(vm.state(), &ContinueState::Syncing(SyncStep::Pull));
    assert_eq!(vm.play_action(), Some(PlayAction::Syncing));
}

#[test]
fn drift_shows_the_warning_before_play() {
    let local = fake_card(1000, "handheld", 1000, "3.0.2");
    let this_dev = fake_device("handheld", "3.0.2", "b1");
    let mut vm = ContinuePageVm::new(Some(local), Some(this_dev));

    // Save was made on version 3.0.3 by "desktop"
    let saved_by = fake_device("desktop", "3.0.3", "b2");
    vm.saved_by = Some(saved_by);

    assert_eq!(vm.state(), &ContinueState::Ready);

    // Attempting to play with Accept: drift is detected and warning is shown BEFORE play starts!
    let started = vm.handle(Nav::Accept);
    assert!(!started); // Did NOT start play!
    assert_eq!(
        vm.state(),
        &ContinueState::Drift {
            newer_save_refused: true
        }
    );
    assert_eq!(
        vm.warning_text(),
        Some(
            "desktop made this save with version 3.0.3; this device has 3.0.2. \
                 Put the same version on both, or the game may refuse the island."
        )
    );
    // Because save was from a newer version, Play anyway is absent and focus is on Update:
    assert_eq!(vm.play_action(), Some(PlayAction::Update));
    assert_eq!(vm.focus(), FocusTarget::Update);

    // Now test build drift (same version 3.0.2, different build):
    let build_drift_saved_by = fake_device("desktop", "3.0.2", "b2");
    let mut vm2 = ContinuePageVm::new(
        Some(fake_card(1000, "handheld", 1000, "3.0.2")),
        Some(fake_device("handheld", "3.0.2", "b1")),
    );
    vm2.saved_by = Some(build_drift_saved_by);

    let started = vm2.handle(Nav::Accept);
    assert!(!started); // Did NOT start play immediately; warning shown first!
    assert_eq!(
        vm2.state(),
        &ContinueState::Drift {
            newer_save_refused: false
        }
    );
    assert_eq!(
        vm2.warning_text(),
        Some(
            "desktop made this save with another build of ACNH Universal. \
                 Update this device first, or play on."
        )
    );
    // Play anyway is available:
    assert_eq!(vm2.play_action(), Some(PlayAction::Play));
    assert_eq!(vm2.focus(), FocusTarget::Play);

    // Pressing Accept again plays anyway:
    let played_anyway = vm2.handle(Nav::Accept);
    assert!(played_anyway);
    assert_eq!(vm2.state(), &ContinueState::Syncing(SyncStep::Pull));
}

#[test]
fn navigation_between_play_and_page_buttons() {
    let mut vm = ContinuePageVm::new(Some(fake_card(1, "dev", 1, "3.0.2")), None);
    assert_eq!(vm.focus(), FocusTarget::Play);

    vm.handle(Nav::Down);
    assert_eq!(vm.focus(), FocusTarget::Saves);

    vm.handle(Nav::Right);
    assert_eq!(vm.focus(), FocusTarget::Settings);

    vm.handle(Nav::Right);
    assert_eq!(vm.focus(), FocusTarget::Fleet);

    vm.handle(Nav::Right);
    assert_eq!(vm.focus(), FocusTarget::About);

    vm.handle(Nav::Up);
    assert_eq!(vm.focus(), FocusTarget::Play);
}

#[test]
fn the_about_entry_opens_the_overlay_and_back_returns_to_continue() {
    let mut vm = ContinuePageVm::new(Some(fake_card(1, "dev", 1, "3.0.2")), None);
    for nav in [Nav::Down, Nav::Right, Nav::Right, Nav::Right] {
        vm.handle(nav);
    }
    assert_eq!(vm.focus(), FocusTarget::About);
    assert_eq!(vm.view().page, Page::Continue);

    // Accept on About opens the overlay; nothing is asked of the driver.
    assert!(!vm.handle(Nav::Accept));
    assert!(vm.about_open());
    let view = vm.view();
    assert!(view.page == Page::About && view.back && !view.pages_enabled);
    assert_eq!(view.message, "");

    // Under the overlay only Back works.
    vm.handle(Nav::Up);
    vm.handle(Nav::Left);
    vm.handle(Nav::Menu);
    assert!(!vm.click(FocusTarget::Settings));
    assert!(!vm.click(FocusTarget::Play));
    assert!(vm.about_open());
    assert_eq!(vm.focus(), FocusTarget::About);

    vm.handle(Nav::Back);
    assert!(!vm.about_open());
    let view = vm.view();
    assert!(view.page == Page::Continue && !view.back && view.pages_enabled);
    assert_eq!(vm.focus(), FocusTarget::About);
}

#[test]
fn fleet_opens_from_the_page_row_and_back_returns() {
    let mut vm = ContinuePageVm::default();
    assert_eq!(vm.view().page, Page::Continue);
    vm.click(FocusTarget::Fleet);
    assert_eq!(vm.view().page, Page::Fleet);
    vm.handle(Nav::Back);
    assert_eq!(vm.view().page, Page::Continue);
}

#[test]
fn a_click_on_about_opens_the_overlay_and_a_click_on_back_closes_it() {
    let mut vm = ContinuePageVm::new(Some(fake_card(1, "dev", 1, "3.0.2")), None);
    vm.click(FocusTarget::About);
    assert!(vm.about_open());
    assert!(!vm.click(FocusTarget::Back));
    assert!(!vm.about_open());
}

#[test]
fn a_ready_build_can_be_updated_using_the_controller() {
    let mut vm = ContinuePageVm::new(Some(fake_card(100, "handheld", 1000, "3.0.2")), None);
    vm.enable_build_actions();
    assert!(vm.view().update_available);
    vm.handle(Nav::Right);
    assert_eq!(vm.focus(), FocusTarget::Update);
    assert!(vm.handle(Nav::Accept));
    assert_eq!(vm.take_request(), Some(Request::Update));
    assert!(!vm.view().update_available);
}

#[test]
fn one_press_asks_for_the_play_flow_once_and_follows_it() {
    let mut vm = ContinuePageVm::new(Some(fake_card(100, "handheld", 1000, "3.0.2")), None);
    assert_eq!(vm.view().button, "Play");
    assert_eq!(vm.view().status, "Up to date");
    assert!(vm.handle(Nav::Accept));
    assert_eq!(vm.take_request(), Some(Request::Play));
    assert_eq!(vm.take_request(), None);

    // While the flow runs, a second press starts nothing.
    assert!(!vm.handle(Nav::Accept));
    assert!(!vm.click(FocusTarget::Play));
    assert_eq!(vm.take_request(), None);
    assert_eq!(vm.view().button, "Getting your island");
    assert!(!vm.view().button_enabled);
    assert!(!vm.view().pages_enabled);

    vm.on_play_event(PlayEvent::Step(SyncStep::Pull));
    vm.on_play_event(PlayEvent::Playing);
    assert_eq!(vm.state(), &ContinueState::Playing);
    assert_eq!(vm.view().button, "Playing");
    vm.on_play_event(PlayEvent::Step(SyncStep::Push));
    assert_eq!(vm.state(), &ContinueState::Saving);
    assert_eq!(vm.view().button, "Saving your island");
    vm.on_play_event(PlayEvent::Played(Ok(Played {
        pulled: done(),
        exit_code: 0,
        pushed: done(),
    })));
    assert_eq!(vm.state(), &ContinueState::Ready);
    assert_eq!(vm.view().button, "Play");
    assert!(vm.view().button_enabled);
    assert_eq!(vm.take_request(), None);
}

#[test]
fn a_click_on_play_is_the_same_one_press() {
    let mut vm = ContinuePageVm::new(None, None);
    assert_eq!(vm.state(), &ContinueState::NoIsland);
    assert_eq!(vm.view().card, None);
    assert!(vm.click(FocusTarget::Play));
    assert_eq!(vm.take_request(), Some(Request::Play));
    // Buttons that are not on the page now do nothing.
    assert!(!vm.click(FocusTarget::Keep(Side::This)));
    assert!(!vm.click(FocusTarget::Update));
}

#[test]
fn held_offers_wait_and_only_explicit_play_anyway_overrides() {
    let mut vm = ContinuePageVm::new(None, None);
    vm.on_play_event(PlayEvent::Held {
        device: "other".into(),
        since: "2026-11-17T10:00:00Z".into(),
    });
    assert_eq!(vm.view().button, "Wait");
    assert!(vm.view().play_anyway);
    assert!(vm.handle(Nav::Accept));
    assert_eq!(vm.take_request(), Some(Request::Status));
    vm.on_play_event(PlayEvent::Status(Ok(RelayStatus::Held {
        device: "other".into(),
        since: "2026-11-17T10:00:00Z".into(),
    })));
    assert!(vm.click(FocusTarget::PlayAnyway));
    assert_eq!(vm.take_request(), Some(Request::PlayAnyway));
}

#[test]
fn accept_on_the_saves_page_is_sync_now_and_only_when_it_can_run() {
    let mut vm = ContinuePageVm::new(Some(fake_card(100, "amd-handheld", 1000, "3.0.2")), None);
    vm.handle(Nav::Down);
    assert_eq!(vm.focus(), FocusTarget::Saves);
    assert!(!vm.handle(Nav::Accept));
    assert_eq!(vm.view().page, Page::Saves);
    assert!(vm.view().sync_now);
    assert!(vm.handle(Nav::Accept));
    assert_eq!(vm.take_request(), Some(Request::SyncNow));

    // Off: there is nothing to sync, so Sync now does not start.
    let mut off = with_status(Ok(RelayStatus::Off));
    off.handle(Nav::Down);
    off.handle(Nav::Accept);
    assert!(!off.view().sync_now);
    assert!(!off.handle(Nav::Accept));
    assert_eq!(off.take_request(), None);
}

/// The four pages, each opened from its Continue button.
fn on_page(page: Page) -> ContinuePageVm {
    let mut vm = ContinuePageVm::new(Some(fake_card(100, "amd-handheld", 1000, "3.0.2")), None);
    vm.click(page.button().unwrap());
    assert_eq!(vm.page(), page);
    vm
}

#[test]
fn next_and_prev_move_between_the_four_pages_and_wrap() {
    for (from, next, prev) in [
        (Page::Saves, Page::Settings, Page::About),
        (Page::Settings, Page::Fleet, Page::Saves),
        (Page::Fleet, Page::About, Page::Settings),
        (Page::About, Page::Saves, Page::Fleet),
    ] {
        let mut vm = on_page(from);
        assert!(!vm.handle(Nav::Next));
        assert_eq!(vm.page(), next, "Next from {from:?}");
        assert_eq!(vm.focus(), next.button().unwrap());
        assert!(!vm.handle(Nav::Prev));
        assert_eq!(vm.page(), from, "Prev back to {from:?}");

        let mut vm = on_page(from);
        vm.handle(Nav::Prev);
        assert_eq!(vm.page(), prev, "Prev from {from:?}");
        assert_eq!(vm.take_request(), None);
    }

    // Four presses either way come round to the start.
    let mut vm = on_page(Page::Fleet);
    for _ in 0..4 {
        vm.handle(Nav::Next);
    }
    assert_eq!(vm.page(), Page::Fleet);
    for _ in 0..4 {
        vm.handle(Nav::Prev);
    }
    assert_eq!(vm.page(), Page::Fleet);
}

#[test]
fn prev_and_next_do_nothing_on_continue() {
    let mut vm = ContinuePageVm::new(Some(fake_card(100, "amd-handheld", 1000, "3.0.2")), None);
    let before = vm.clone();
    for nav in [Nav::Next, Nav::Prev] {
        assert!(!vm.handle(nav));
        assert_eq!(vm, before);
    }
    vm.handle(Nav::Down);
    assert_eq!(vm.focus(), FocusTarget::Saves);
    vm.handle(Nav::Next);
    assert_eq!(
        (vm.page(), vm.focus()),
        (Page::Continue, FocusTarget::Saves)
    );
}

#[test]
fn a_running_job_holds_the_page() {
    // Sync now from Saves is running: Prev/Next wait for it like every other press.
    let mut vm = on_page(Page::Saves);
    assert!(vm.handle(Nav::Accept));
    assert_eq!(vm.take_request(), Some(Request::SyncNow));
    assert!(vm.busy());
    for nav in [Nav::Next, Nav::Prev] {
        vm.handle(nav);
        assert_eq!(vm.page(), Page::Saves);
    }

    // Any running job (the game, a sync, a restore's status check) holds it the same way.
    let mut vm = on_page(Page::Fleet);
    vm.state = ContinueState::Playing;
    vm.handle(Nav::Next);
    assert_eq!(vm.page(), Page::Fleet);
    vm.state = ContinueState::Ready;
    vm.handle(Nav::Next);
    assert_eq!(vm.page(), Page::About);
}

#[test]
fn back_after_switching_returns_to_continue_on_the_last_pages_button() {
    let mut vm = on_page(Page::Saves);
    vm.handle(Nav::Next);
    vm.handle(Nav::Next);
    assert_eq!(vm.page(), Page::Fleet);
    vm.handle(Nav::Back);
    assert_eq!(vm.page(), Page::Continue);
    assert_eq!(vm.focus(), FocusTarget::Fleet);
    let view = vm.view();
    assert!(view.pages_enabled && !view.back);

    let mut vm = on_page(Page::Saves);
    vm.handle(Nav::Prev);
    assert_eq!(vm.page(), Page::About);
    vm.handle(Nav::Back);
    assert_eq!(vm.focus(), FocusTarget::About);
}

#[test]
fn the_page_switched_to_works_as_when_opened_from_continue() {
    // Saves reached with Next: Accept is its Sync now, as when opened from Continue.
    let mut vm = on_page(Page::About);
    vm.handle(Nav::Next);
    assert_eq!(vm.page(), Page::Saves);
    assert!(vm.view().sync_now);
    assert!(vm.handle(Nav::Accept));
    assert_eq!(vm.take_request(), Some(Request::SyncNow));

    // Leaving Saves turns Sync now off for the next page.
    let mut vm = on_page(Page::Saves);
    vm.handle(Nav::Next);
    assert!(!vm.view().sync_now);
    assert!(!vm.handle(Nav::Accept));
    assert_eq!(vm.take_request(), None);
}
