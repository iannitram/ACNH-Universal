//! The device's local UTC offset, for the launcher's times: UTC in the core, local in the app.

use chrono::{Local, TimeZone};

/// The local UTC offset in seconds at `unix` (daylight saving included).
pub fn local_offset(unix: u64) -> i32 {
    Local
        .timestamp_opt(unix as i64, 0)
        .single()
        .map(|t| t.offset().local_minus_utc())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offset_is_within_a_day() {
        let offset = local_offset(1_793_620_799);
        assert!((-86_400..=86_400).contains(&offset));
    }
}
