//! The runtime's settings file, `<data root>/config.ini`, and the launcher's `launcher.ini`
//! (SPEC.md M2: device profiles write their settings here). Same format as upstream's
//! `runtime/src/config.cpp`: one `section.key = value` per line; the runtime turns each
//! setting it maps into its `NX_*` environment variable unless that is already set.
//!
//! `launcher.ini` lives in the launcher's settings folder (`platform::AppDirs::config`).
//!
//! Rules: a line splits at its first `=`; spaces around the key and the value are trimmed;
//! an empty line, or a line whose first non-space character is `#` or `;`, is a comment; a
//! line `[name]` starts a section, so a bare key under it is `name.key` (a key that already
//! has a dot keeps its spelling, as the runtime reads it). Unknown keys are kept. Writing
//! keeps every line in place and changes only the value of a key that is set, under its
//! section when it has one.

use crate::error::{Error, Result};

/// One line of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// `key = value`, trimmed.
    Entry { key: String, value: String },
    /// A comment, a blank line or a `[section]` header, kept exactly as it was.
    Other(String),
}

/// A parsed settings file, lines in file order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Config {
    pub lines: Vec<Line>,
}

/// The name inside a `[name]` line, or `None` for any other line.
fn section_name(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    Some(trimmed.strip_prefix('[')?.strip_suffix(']')?.trim())
}

/// The key an entry has in the file: a bare key under `[section]` is `section.key`; a key
/// that already names its section, or that has no section above it, keeps its spelling.
fn full_key<'a>(key: &'a str, section: &str) -> std::borrow::Cow<'a, str> {
    if !section.is_empty() && !key.contains('.') {
        std::borrow::Cow::Owned(format!("{section}.{key}"))
    } else {
        std::borrow::Cow::Borrowed(key)
    }
}

impl Config {
    /// Parse `text` (lines split on `\n`, a trailing `\r` dropped; the empty piece after a
    /// final `\n` is not a line, so "" and "a=1\n" have 0 and 1 lines). A line that is not a
    /// comment, blank or `[section]` and has no `=` is
    /// `Error::Config("line <n> has no '=': <line>")` (n from 1); an empty key is
    /// `Error::Config("line <n> has no key")`.
    pub fn parse(text: &str) -> Result<Config> {
        if text.is_empty() {
            return Ok(Config::default());
        }

        let mut lines = Vec::new();
        let text = text.strip_suffix('\n').unwrap_or(text);

        for (index, raw_line) in text.split('\n').enumerate() {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            let trimmed = line.trim();

            if trimmed.is_empty()
                || trimmed.starts_with('#')
                || trimmed.starts_with(';')
                || (trimmed.starts_with('[') && trimmed.ends_with(']'))
            {
                lines.push(Line::Other(line.to_owned()));
                continue;
            }

            let Some((key, value)) = line.split_once('=') else {
                return Err(Error::Config(format!(
                    "line {} has no '=': {line}",
                    index + 1
                )));
            };
            let key = key.trim();
            if key.is_empty() {
                return Err(Error::Config(format!("line {} has no key", index + 1)));
            }
            lines.push(Line::Entry {
                key: key.to_owned(),
                value: value.trim().to_owned(),
            });
        }

        Ok(Config { lines })
    }

    /// Whether an opt-in switch is enabled. Missing values are off.
    pub fn enabled(&self, key: &str) -> bool {
        matches!(self.get(key), Some("1" | "true" | "on"))
    }

    /// The value of the last entry for `key`, or `None`. An entry under `[section]` is
    /// found as `section.key`, and the flat `section.key` form still works.
    pub fn get(&self, key: &str) -> Option<&str> {
        let mut section = String::new();
        let mut found = None;
        for line in &self.lines {
            match line {
                Line::Other(text) => {
                    if let Some(name) = section_name(text) {
                        section.clear();
                        section.push_str(name);
                    }
                }
                Line::Entry {
                    key: entry_key,
                    value,
                } => {
                    if full_key(entry_key, &section).as_ref() == key {
                        found = Some(value.as_str());
                    }
                }
            }
        }
        found
    }

    /// Set `key` to `value`: every entry with that key gets the value, the one under its
    /// section changed in place; with none, one entry is added at the end.
    pub fn set(&mut self, key: &str, value: &str) {
        let mut found = false;
        let mut section = String::new();
        for line in &mut self.lines {
            match line {
                Line::Other(text) => {
                    if let Some(name) = section_name(text) {
                        section.clear();
                        section.push_str(name);
                    }
                }
                Line::Entry {
                    key: entry_key,
                    value: entry_value,
                } => {
                    let matches = full_key(entry_key, &section).as_ref() == key;
                    if matches {
                        entry_value.clear();
                        entry_value.push_str(value);
                        found = true;
                    }
                }
            }
        }
        if !found {
            let entry = Line::Entry {
                key: key.to_owned(),
                value: value.to_owned(),
            };
            // A bare key added after a `[section]` would be read as `section.key`: it goes
            // above the first section header instead, where it stays flat.
            let first_section = self
                .lines
                .iter()
                .position(|line| matches!(line, Line::Other(text) if section_name(text).is_some()));
            match first_section {
                Some(at) if !key.contains('.') => self.lines.insert(at, entry),
                _ => self.lines.push(entry),
            }
        }
    }

    /// The file text: each `Entry` as `key = value`, each `Other` as it was, every line ending
    /// in `\n`. `parse(&c.to_text())` equals `c`.
    pub fn to_text(&self) -> String {
        let mut text = String::new();
        for line in &self.lines {
            match line {
                Line::Entry { key, value } => {
                    text.push_str(key);
                    text.push_str(" = ");
                    text.push_str(value);
                }
                Line::Other(line) => text.push_str(line),
            }
            text.push('\n');
        }
        text
    }
}
