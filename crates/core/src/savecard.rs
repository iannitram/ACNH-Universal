//! The island card on the Continue screen (SPEC.md M10): when the island was saved, on which
//! device, for how long it has been played, and a picture. Shape from
//! iannitram/totk-universal's `savecard` (MIT). The island's name is after 1.0: it needs a
//! save reader of our own (NHSE's format notes, ideas only, since NHSE is GPL-3.0).

use crate::error::{Error, Result};
use std::path::{Path, PathBuf};

/// One island, as the Continue screen shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveCard {
    /// Seconds since the Unix epoch of `main.dat`'s last write.
    pub saved_unix: u64,
    /// The device that made it ("AMD handheld"); "" when not known.
    pub device: String,
    /// Play time in seconds as the launcher counted it; 0 when not known.
    pub play_seconds: u64,
    /// The game version that made it ("3.0.2"); "" when not known.
    pub version: String,
    /// The picture: the game folder's icon when the hub sent one, else the project's own
    /// `assets/acnhrecomp.png`.
    pub picture: PathBuf,
}

/// The sidecar the launcher writes beside the island after each play,
/// `<save_dir>/../launcher-card.txt` (outside `device_save`, so it does not sync as game data
/// but travels with the save-relay metadata): lines `device <name>`, `play <seconds>`,
/// `version <name>`, in any order; unknown lines, and a `play` value that is not a number, are
/// ignored; a later line wins. Relay-written cards also carry `saved` and `file_modified_ns`:
/// when the file still matches that stamp, `saved` is the relay card time; when it changed,
/// device and play time are unknown. No sidecar leaves `device` and `version` "" and
/// `play_seconds` 0. Otherwise `saved_unix` is `<save_dir>/main.dat`'s modified time; with no `main.dat` the card is
/// `Error::Saves("no island at <save_dir>")`. `picture` is copied into the card as given.
pub fn read_card(save_dir: &Path, picture: &Path) -> Result<SaveCard> {
    let main_dat = save_dir.join("main.dat");
    let meta = match std::fs::metadata(&main_dat) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return Err(Error::Saves(format!("no island at {}", save_dir.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::Saves(format!("no island at {}", save_dir.display())));
        }
        Err(e) => return Err(Error::from(e)),
    };
    let modified = meta.modified()?;
    let mut saved_unix = match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs(),
        Err(_) => 0,
    };

    let mut device = String::new();
    let mut play_seconds = 0u64;
    let mut version = String::new();
    let mut card_saved = None;
    let mut file_stamp = None;

    let sidecar = save_dir.join("..").join("launcher-card.txt");
    if let Ok(content) = std::fs::read_to_string(&sidecar) {
        for line in content.lines() {
            if let Some((key, val)) = line.split_once(' ') {
                match key {
                    "device" => device = val.to_string(),
                    "saved" => card_saved = val.parse::<u64>().ok(),
                    "file_modified_ns" => file_stamp = val.parse::<u128>().ok(),
                    "play" => {
                        if let Ok(secs) = val.parse::<u64>() {
                            play_seconds = secs;
                        }
                    }
                    "version" => version = val.to_string(),
                    _ => {}
                }
            }
        }
    }

    if let Some(stamp) = file_stamp {
        let actual = modified
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_nanos());
        if actual == Some(stamp) {
            if let Some(time) = card_saved {
                saved_unix = time;
            }
        } else {
            device.clear();
            play_seconds = 0;
        }
    }

    Ok(SaveCard {
        saved_unix,
        device,
        play_seconds,
        version,
        picture: picture.to_path_buf(),
    })
}

/// The newer of two cards by `saved_unix`; `a` on a tie.
pub fn latest<'a>(a: &'a SaveCard, b: &'a SaveCard) -> &'a SaveCard {
    if b.saved_unix > a.saved_unix {
        b
    } else {
        a
    }
}

/// The two lines the conflict screen shows under each card, in this order:
/// `"{device}, {date}"` (date `YYYY-MM-DD HH:MM UTC`; `"unknown device"` when `device` is empty)
/// and `"{h} h {mm} min played"` (`play_seconds`; `"play time unknown"` when `0`).
pub fn side_by_side(card: &SaveCard) -> [String; 2] {
    let [mut line1, line2] = side_by_side_with(card, &|_| 0);
    line1.push_str(" UTC");
    [line1, line2]
}

/// `side_by_side` with the date shown at the UTC offset `offset(saved_unix)` (seconds; daylight
/// saving can differ per instant). The date is `YYYY-MM-DD HH:MM`, with no "UTC" suffix.
pub fn side_by_side_with(card: &SaveCard, offset: &dyn Fn(u64) -> i32) -> [String; 2] {
    let device_part = if card.device.is_empty() {
        "unknown device"
    } else {
        card.device.as_str()
    };
    let date_part = format_local_datetime(card.saved_unix, offset(card.saved_unix));
    let line1 = format!("{device_part}, {date_part}");

    let line2 = if card.play_seconds == 0 {
        "play time unknown".to_string()
    } else {
        let hours = card.play_seconds / 3600;
        let minutes = (card.play_seconds % 3600) / 60;
        format!("{hours} h {minutes:02} min played")
    };

    [line1, line2]
}

fn format_local_datetime(unix: u64, offset: i32) -> String {
    let (year, m, d, hour, minute, _) = civil_at_offset(unix, offset);
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02}")
}

fn civil_at_offset(unix: u64, offset: i32) -> (i64, u32, u32, u32, u32, u32) {
    let shifted = if offset < 0 {
        unix.saturating_sub(offset.unsigned_abs() as u64)
    } else {
        unix.saturating_add(offset as u64)
    };
    crate::backup::civil_utc(shifted)
}

/// An RFC 3339 UTC stamp as save-relay writes it (`2026-11-24T17:39:43Z`) the way the cards
/// show times (`2026-11-24 17:39 UTC`); anything else comes back unchanged.
pub fn readable_stamp(stamp: &str) -> String {
    if stamp_shaped(stamp) {
        format!("{} {} UTC", &stamp[0..10], &stamp[11..16])
    } else {
        stamp.to_owned()
    }
}

/// `readable_stamp` at the UTC offset `offset(unix)` (seconds), as `YYYY-MM-DD HH:MM` with no
/// "UTC" suffix; anything it cannot parse comes back unchanged.
pub fn readable_stamp_with(stamp: &str, offset: &dyn Fn(u64) -> i32) -> String {
    match parsed_unix(stamp) {
        Some(unix) => format_local_datetime(unix, offset(unix)),
        None => stamp.to_owned(),
    }
}

/// Whether `stamp` has the shape `readable_stamp` accepts (`YYYY-MM-DDTHH:MMZ`, seconds optional).
fn stamp_shaped(stamp: &str) -> bool {
    let b = stamp.as_bytes();
    let digits = |from: usize, to: usize| {
        b.get(from..to)
            .is_some_and(|d| d.iter().all(u8::is_ascii_digit))
    };
    b.len() >= 17
        && digits(0, 4)
        && b[4] == b'-'
        && digits(5, 7)
        && b[7] == b'-'
        && digits(8, 10)
        && b[10] == b'T'
        && digits(11, 13)
        && b[13] == b':'
        && digits(14, 16)
        && stamp.ends_with('Z')
}

fn parsed_unix(stamp: &str) -> Option<u64> {
    if !stamp_shaped(stamp) {
        return None;
    }
    let b = stamp.as_bytes();
    let digits = |from: usize, to: usize| {
        b.get(from..to)
            .is_some_and(|d| d.iter().all(u8::is_ascii_digit))
    };
    let num = |from: usize, to: usize| stamp[from..to].parse::<i64>().unwrap_or(0);
    let year = num(0, 4);
    let month = num(5, 7) as u32;
    let day = num(8, 10) as u32;
    let hour = num(11, 13);
    let minute = num(14, 16);
    let second = if b.len() >= 19 && b[16] == b':' && digits(17, 19) {
        num(17, 19)
    } else {
        0
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month_days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=12).contains(&month)
        || !(1..=month_days).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let unix = unix_from_civil(year, month, day, hour, minute, second);
    Some(unix.max(0) as u64)
}

fn unix_from_civil(year: i64, month: u32, day: u32, hour: i64, minute: i64, second: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + hour * 3_600 + minute * 60 + second
}
