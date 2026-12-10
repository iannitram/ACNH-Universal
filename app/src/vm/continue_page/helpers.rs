//! Pure formatting and version-comparison helpers for [`super::ContinuePageVm`].
//!
//! Formats save-card device labels, relative/local timestamps, and semantic version ordering used
//! to detect fleet version drift without touching the filesystem or system clock directly.

use acnh_core::savecard::{self, SaveCard};

use super::{CardLines, OffsetFn};

pub(super) fn device_name(card: &SaveCard) -> &str {
    if card.device.is_empty() {
        "unknown device"
    } else {
        &card.device
    }
}

pub(super) fn card_lines(card: &SaveCard, badges: String, offset: OffsetFn) -> CardLines {
    let [saved, played] = savecard::side_by_side_with(card, &offset.0);
    CardLines {
        saved: if card.saved_unix == 0 {
            device_name(card).to_string()
        } else {
            saved
        },
        played,
        version: if card.version.is_empty() {
            "Version unknown".to_string()
        } else {
            format!("Version {}", card.version)
        },
        badges,
    }
}

pub(super) fn is_version_newer(theirs: &str, ours: &str) -> bool {
    let parse_parts =
        |s: &str| -> Vec<u32> { s.split('.').filter_map(|p| p.parse::<u32>().ok()).collect() };
    let theirs_parts = parse_parts(theirs);
    let ours_parts = parse_parts(ours);
    theirs_parts > ours_parts
}
