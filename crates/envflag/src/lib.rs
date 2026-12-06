//! Boolean `NX_*` environment switches (issue #752).
//!
//! One rule for every on/off switch: `0`, `false`, `off`, `no` or an empty value mean off, any
//! other value means on, ignoring case and surrounding spaces. An unset switch takes the default
//! its caller passes, so each switch keeps the default it had when it only checked "is it set".
//! The C++ runtime reads its switches through `runtime/include/nx/env_flag.h`, which follows the
//! same rule and is tested with the same values (`tests/env_flag_test.cpp`).

use std::ffi::OsStr;

/// `true` unless `value` is one of the off words (`0`, `false`, `off`, `no`) or empty.
pub fn parse(value: &str) -> bool {
    let v = value.trim();
    !(v.is_empty()
        || v == "0"
        || v.eq_ignore_ascii_case("false")
        || v.eq_ignore_ascii_case("off")
        || v.eq_ignore_ascii_case("no"))
}

/// [`parse`] for a raw environment value; one that is not UTF-8 is not an off word, so it is on.
pub fn parse_os(value: &OsStr) -> bool {
    value.to_str().is_none_or(parse)
}

/// The switch `name`: `None` when it is unset, else its value through [`parse`].
pub fn get(name: &str) -> Option<bool> {
    std::env::var_os(name).map(|v| parse_os(&v))
}

/// The switch `name`, off when it is unset.
pub fn flag(name: &str) -> bool {
    flag_or(name, false)
}

/// The switch `name`, `unset` when it is not in the environment.
pub fn flag_or(name: &str, unset: bool) -> bool {
    get(name).unwrap_or(unset)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same values as `tests/env_flag_test.cpp`.
    const OFF: &[&str] = &[
        "", " ", "0", "false", "FALSE", "False", "off", "OFF", "Off", "no", "NO", "No", " 0 ",
        "off\n",
    ];
    const ON: &[&str] = &[
        "1", "true", "TRUE", "on", "On", "yes", "YES", "2", "00", "01", "10", "-1", "anything",
        "0x0", "nope", "offline", "learn",
    ];

    #[test]
    fn off_words_are_off() {
        for v in OFF {
            assert!(!parse(v), "{v:?} should be off");
        }
    }

    #[test]
    fn everything_else_is_on() {
        for v in ON {
            assert!(parse(v), "{v:?} should be on");
        }
    }

    #[test]
    fn unset_takes_the_default() {
        let name = "NX_ENVFLAG_TEST_UNSET_752";
        std::env::remove_var(name);
        assert_eq!(get(name), None);
        assert!(!flag(name));
        assert!(flag_or(name, true));
        assert!(!flag_or(name, false));
    }

    #[test]
    fn set_values_override_the_default() {
        let name = "NX_ENVFLAG_TEST_SET_752";
        std::env::set_var(name, "0");
        assert_eq!(get(name), Some(false));
        assert!(!flag_or(name, true));
        std::env::set_var(name, "1");
        assert_eq!(get(name), Some(true));
        assert!(flag_or(name, false));
        std::env::set_var(name, "");
        assert!(!flag_or(name, true));
        std::env::remove_var(name);
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_is_on() {
        use std::os::unix::ffi::OsStrExt;
        assert!(parse_os(OsStr::from_bytes(&[0xff, 0x30])));
    }
}
