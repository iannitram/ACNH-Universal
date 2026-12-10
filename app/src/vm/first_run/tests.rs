//! Unit tests for the pure [`FirstRunVm`] setup wizard state machine.
#![cfg(test)]

use super::*;
use crate::vm::relay_setup;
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
