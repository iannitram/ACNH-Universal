//! Shared synthetic `SaveCard`, `DeviceRecord`, and clock helpers for `continue_page` unit tests.
#![cfg(test)]

use std::path::PathBuf;

use acnh_core::fleet::DeviceRecord;
use acnh_core::launch::{RelayStatus, Sync};
use acnh_core::platform::Os;
use acnh_core::savecard::SaveCard;
use acnh_core::Result;

use super::{ContinuePageVm, PlayEvent, SyncStep};

pub(super) fn fake_card(
    saved_unix: u64,
    device: &str,
    play_seconds: u64,
    version: &str,
) -> SaveCard {
    SaveCard {
        saved_unix,
        device: device.to_string(),
        play_seconds,
        version: version.to_string(),
        picture: PathBuf::from("assets/acnhrecomp.png"),
    }
}

pub(super) fn fake_device(device: &str, version: &str, build_id: &str) -> DeviceRecord {
    DeviceRecord {
        device: device.to_string(),
        os: Os::Linux,
        version: version.to_string(),
        build_id: build_id.to_string(),
        last_sync_unix: 1_700_000_000,
        free_bytes: 1_000_000,
    }
}

pub(super) fn done() -> Sync {
    Sync::Done("ok".to_string())
}

pub(super) fn relay_conflict(vm: &mut ContinuePageVm, step: SyncStep) {
    vm.on_play_event(PlayEvent::Conflict {
        step,
        server: fake_card(2000, "Strix Halo tablet", 7200, "3.0.2"),
        local: fake_card(1000, "AMD handheld", 3600, "3.0.2"),
    });
}

pub(super) fn plus_one_hour(_: u64) -> i32 {
    3_600
}

pub(super) fn with_status(status: Result<RelayStatus>) -> ContinuePageVm {
    let mut vm = ContinuePageVm::new(Some(fake_card(100, "amd-handheld", 1000, "3.0.2")), None);
    vm.begin_status();
    vm.on_play_event(PlayEvent::Status(status));
    vm
}
