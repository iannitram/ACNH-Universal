//! `acnh-universal playlog --part <a|b|c|d> --day <n> --place <text> --result ok|fail`, the M12 evidence log writer.

use acnh_core::Result;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::options::{scan, Accepts};
use crate::Context;

/// Parsed flags for `playlog --part <a|b|c|d> --day <n> --place <text> --result ok|fail [--fps <n>]
/// [--note <text>] [--out <file>]`.
#[derive(Default)]
pub(crate) struct PlaylogOptions {
    /// M12 milestone playthrough segment (`a`, `b`, `c`, or `d`).
    pub(crate) part: Option<String>,
    /// In-game or campaign day index (`0..=99`).
    pub(crate) day: Option<String>,
    /// Location or scene tested (`--place`).
    pub(crate) place: Option<String>,
    /// Outcome token (`ok` or `fail`).
    pub(crate) result: Option<String>,
    /// Optional observed whole-number frame rate (`--fps`).
    pub(crate) fps: Option<String>,
    /// Optional free-text observation note (`--note`).
    pub(crate) note: Option<String>,
    /// Destination JSONL file (`--out`, defaults to `playlog.jsonl`).
    pub(crate) out: Option<PathBuf>,
    /// Emit machine-readable JSON error codes on failure (`--json`).
    pub(crate) json: bool,
    /// Print CLI usage and exit 0 (`--help` / `-h`).
    pub(crate) help: bool,
}

common!(PlaylogOptions);

/// Parse arguments for `playlog`, accepting only M12 evidence flags so stray options exit 2.
pub(crate) fn parse_playlog(
    command: &str,
    args: &[String],
) -> std::result::Result<PlaylogOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: &[
                "--part", "--day", "--place", "--result", "--fps", "--note", "--out",
            ],
            bools: &[],
            action: false,
            extra: 0,
        },
    )?;
    Ok(PlaylogOptions {
        part: raw.value("--part"),
        day: raw.value("--day"),
        place: raw.value("--place"),
        result: raw.value("--result"),
        fps: raw.value("--fps"),
        note: raw.value("--note"),
        out: raw.value("--out").map(PathBuf::from),
        json: raw.json,
        help: raw.help,
    })
}

/// A checked `playlog` line's parts: what the writer needs, with the clock kept out.
struct PlaylogInput {
    part: String,
    day: u32,
    place: String,
    result: String,
    fps: Option<u32>,
    note: String,
}

/// Require a non-empty `playlog` string flag, returning a usage diagnostic naming `label` when missing.
fn required_playlog<'a>(
    value: Option<&'a str>,
    label: &str,
) -> std::result::Result<&'a str, String> {
    value
        .filter(|text| !text.is_empty())
        .ok_or_else(|| format!("{label} is required"))
}

/// Checks a `playlog` command line's values, refusing what M12's log cannot hold.
fn playlog_input(
    part: Option<&str>,
    day: Option<&str>,
    place: Option<&str>,
    result: Option<&str>,
    fps: Option<&str>,
    note: Option<&str>,
) -> std::result::Result<PlaylogInput, String> {
    let part = required_playlog(part, "--part <a|b|c|d>")?;
    if !matches!(part, "a" | "b" | "c" | "d") {
        return Err(format!("--part takes a, b, c or d (got {part})"));
    }
    let day_text = required_playlog(day, "--day <n>")?;
    let day = day_text
        .parse::<u32>()
        .map_err(|_| format!("--day takes a whole number from 0 to 99 (got {day_text})"))?;
    if day > 99 {
        return Err(format!(
            "--day takes a whole number from 0 to 99 (got {day_text})"
        ));
    }
    let place = required_playlog(place, "--place <text>")?;
    let result = required_playlog(result, "--result ok|fail")?;
    if !matches!(result, "ok" | "fail") {
        return Err(format!("--result takes ok or fail (got {result})"));
    }
    let fps = match fps {
        Some(text) => Some(text.parse::<u32>().map_err(|_| {
            format!("--fps takes a whole number of frames per second (got {text})")
        })?),
        None => None,
    };
    Ok(PlaylogInput {
        part: part.to_owned(),
        day,
        place: place.to_owned(),
        result: result.to_owned(),
        fps,
        note: note.unwrap_or("").to_owned(),
    })
}

/// A JSON string in quotes, with quotes, backslashes and control characters escaped.
fn playlog_json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// One `playlog.jsonl` line, without its newline: the clock is passed in so this is pure.
fn playlog_line(
    time: &str,
    part: &str,
    day: u32,
    place: &str,
    result: &str,
    fps: Option<u32>,
    note: &str,
) -> String {
    let fps = match fps {
        Some(fps) => fps.to_string(),
        None => "null".to_owned(),
    };
    format!(
        "{{\"time\":{},\"part\":{},\"day\":{},\"place\":{},\"result\":{},\"fps\":{},\"note\":{}}}",
        playlog_json_string(time),
        playlog_json_string(part),
        day,
        playlog_json_string(place),
        playlog_json_string(result),
        fps,
        playlog_json_string(note)
    )
}

/// The UTC calendar day for a count of days since 1970-01-01 (Howard Hinnant's civil algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year + if month <= 2 { 1 } else { 0 };
    (year, month as u32, day as u32)
}

/// The system clock as RFC 3339 UTC to the second, e.g. `2026-01-01T12:00:00Z`.
fn utc_rfc3339(time: SystemTime) -> String {
    let seconds = match time.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_secs() as i64,
        Err(error) => -(error.duration().as_secs() as i64),
    };
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = of_day / 3_600;
    let minute = (of_day % 3_600) / 60;
    let second = of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// `playlog`: appends one M12 evidence line to the log (SPEC.md M12), never rewriting it.
pub(crate) fn playlog_command(options: &PlaylogOptions, cx: &mut Context<'_>) -> Result<i32> {
    let input = match playlog_input(
        options.part.as_deref(),
        options.day.as_deref(),
        options.place.as_deref(),
        options.result.as_deref(),
        options.fps.as_deref(),
        options.note.as_deref(),
    ) {
        Ok(input) => input,
        Err(message) => {
            writeln!(cx.err, "{message}")?;
            return Ok(2);
        }
    };
    let line = playlog_line(
        &utc_rfc3339(SystemTime::now()),
        &input.part,
        input.day,
        &input.place,
        &input.result,
        input.fps,
        &input.note,
    );
    let out = options
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from("playlog.jsonl"));
    let mut file = OpenOptions::new().create(true).append(true).open(&out)?;
    writeln!(file, "{line}")?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlog_lines_keep_the_keys_in_order() {
        let line = playlog_line(
            "2026-01-01T12:00:00Z",
            "b",
            3,
            "Nook's Cranny",
            "ok",
            Some(30),
            "",
        );
        assert_eq!(
            line,
            "{\"time\":\"2026-01-01T12:00:00Z\",\"part\":\"b\",\"day\":3,\"place\":\"Nook's Cranny\",\"result\":\"ok\",\"fps\":30,\"note\":\"\"}"
        );
    }

    #[test]
    fn playlog_lines_write_a_null_fps_when_absent() {
        let line = playlog_line("2026-01-01T12:00:00Z", "a", 1, "Tent", "ok", None, "");
        assert!(line.contains("\"fps\":null,"), "{line}");
        assert!(!line.contains("\"fps\":0,"), "{line}");
    }

    #[test]
    fn playlog_lines_escape_quotes_backslashes_and_newlines() {
        let line = playlog_line(
            "2026-01-01T12:00:00Z",
            "c",
            7,
            "Concert",
            "ok",
            Some(30),
            "a \"quote\", a \\ and a\nnewline",
        );
        assert!(
            line.contains("\"note\":\"a \\\"quote\\\", a \\\\ and a\\nnewline\""),
            "{line}"
        );
        assert!(!line.contains("a\nnewline"), "{line}");
    }

    #[test]
    fn playlog_refuses_a_part_outside_a_to_d() {
        let error = playlog_input(Some("e"), Some("1"), Some("Tent"), Some("ok"), None, None)
            .err()
            .unwrap();
        assert!(error.contains("--part"), "{error}");
    }

    #[test]
    fn playlog_refuses_a_day_that_is_not_a_whole_number() {
        for day in ["1.5", "-1", "later", "100"] {
            let error = playlog_input(Some("a"), Some(day), Some("Tent"), Some("ok"), None, None)
                .err()
                .unwrap_or_else(|| panic!("{day} was accepted"));
            assert!(error.contains("--day"), "{error}");
        }
    }

    #[test]
    fn playlog_refuses_an_empty_place() {
        let error = playlog_input(Some("a"), Some("1"), Some(""), Some("ok"), None, None)
            .err()
            .unwrap();
        assert!(error.contains("--place"), "{error}");
    }

    #[test]
    fn playlog_refuses_a_result_other_than_ok_or_fail() {
        let error = playlog_input(
            Some("a"),
            Some("1"),
            Some("Tent"),
            Some("maybe"),
            None,
            None,
        )
        .err()
        .unwrap();
        assert!(error.contains("--result"), "{error}");
    }

    #[test]
    fn the_time_is_rfc_3339_utc_to_the_second() {
        assert_eq!(
            utc_rfc3339(UNIX_EPOCH + std::time::Duration::from_secs(1_767_268_800)),
            "2026-01-01T12:00:00Z"
        );
    }
}
