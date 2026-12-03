//! The flags every command's parser shares: the scanner, the flags a command may know, and the
//! `sync` options (the one command's parser that lives here, beside the scanner).

use acnh_core::launch::Keep;

use crate::USAGE;

/// What `fail` needs of every command's own options.
pub(crate) trait Common {
    fn json(&self) -> bool;
}

macro_rules! common {
    ($($type:ty),* $(,)?) => {
        $(impl crate::options::Common for $type {
            fn json(&self) -> bool {
                self.json
            }
        })*
    };
}

/// `sync setup|sign-in|status|off|push`; `sync.rs` reads these fields.
#[derive(Default)]
pub(crate) struct SyncOptions {
    pub(crate) hub_action: Option<String>,
    pub(crate) sync_arg: Option<String>,
    pub(crate) server: Option<String>,
    pub(crate) user: Option<String>,
    pub(crate) device: Option<String>,
    pub(crate) keep: Option<Keep>,
    pub(crate) json: bool,
    pub(crate) help: bool,
}

/// The name `sync.rs` knows the `sync` command's options by.
pub(crate) type Options = SyncOptions;

common!(SyncOptions);

/// Every flag a command may know, so one given to the wrong command can be named.
pub(crate) const VALUE_FLAGS: &[&str] = &[
    "--game",
    "--target",
    "--out",
    "--profile",
    "--address",
    "--name",
    "--peer",
    "--hub",
    "--prepared",
    "--version",
    "--commit",
    "--build-id",
    "--abi",
    "--last-sync",
    "--free",
    "--keep",
    "--server",
    "--user",
    "--device",
    "--os",
    "--install",
    "--package",
    "--sizes",
    "--part",
    "--day",
    "--place",
    "--result",
    "--fps",
    "--note",
];
pub(crate) const BOOL_FLAGS: &[&str] = &["--anyway", "--pair", "--with-prepared", "--android"];

/// What one command accepts: its flags, whether it takes an action, and how many more
/// positionals follow it.
pub(crate) struct Accepts<'a> {
    pub(crate) values: &'a [&'a str],
    pub(crate) bools: &'a [&'a str],
    pub(crate) action: bool,
    pub(crate) extra: usize,
}

/// The flags and positionals found, before they are put into a command's own struct.
#[derive(Default)]
pub(crate) struct Raw {
    pub(crate) json: bool,
    pub(crate) help: bool,
    pub(crate) action: Option<String>,
    pub(crate) positionals: Vec<String>,
    pub(crate) values: Vec<(String, String)>,
    pub(crate) bools: Vec<String>,
}

impl Raw {
    /// The last value given to `flag`, as the flat `set_value` took the last one.
    pub(crate) fn value(&self, flag: &str) -> Option<String> {
        self.values
            .iter()
            .rev()
            .find(|(name, _)| name == flag)
            .map(|(_, value)| value.clone())
    }

    pub(crate) fn has(&self, flag: &str) -> bool {
        self.bools.iter().any(|name| name == flag)
    }
}

pub(crate) fn scan(
    command: &str,
    args: &[String],
    accepts: Accepts<'_>,
) -> std::result::Result<Raw, String> {
    let mut raw = Raw::default();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if !arg.starts_with('-') {
            if accepts.action && raw.action.is_none() {
                raw.action = Some(arg.clone());
                index += 1;
                continue;
            }
            if raw.positionals.len() < accepts.extra {
                raw.positionals.push(arg.clone());
                index += 1;
                continue;
            }
            return Err(format!("unknown option {arg}\n{USAGE}"));
        }

        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_owned())),
            None => (arg.as_str(), None),
        };
        if flag == "--json" {
            if inline.is_some() {
                return Err(format!("unknown option {arg}\n{USAGE}"));
            }
            raw.json = true;
            index += 1;
            continue;
        }
        if flag == "--help" || flag == "-h" {
            if inline.is_some() {
                return Err(format!("unknown option {arg}\n{USAGE}"));
            }
            raw.help = true;
            index += 1;
            continue;
        }
        if accepts.bools.contains(&flag) {
            if inline.is_some() {
                return Err(format!("unknown option {arg}\n{USAGE}"));
            }
            raw.bools.push(flag.to_owned());
            index += 1;
            continue;
        }
        if accepts.values.contains(&flag) {
            let value = match inline {
                Some(value) => {
                    index += 1;
                    value
                }
                None => {
                    let value = args
                        .get(index + 1)
                        .ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))?
                        .clone();
                    index += 2;
                    value
                }
            };
            if flag == "--keep" && !matches!(value.as_str(), "relay" | "here") {
                return Err(format!(
                    "--keep takes relay or here
{USAGE}"
                ));
            }
            raw.values.push((flag.to_owned(), value));
            continue;
        }
        if VALUE_FLAGS.contains(&flag) || BOOL_FLAGS.contains(&flag) {
            return Err(format!("{command} does not take {flag}\n{USAGE}"));
        }
        return Err(format!("unknown option {arg}\n{USAGE}"));
    }
    Ok(raw)
}

pub(crate) fn keep(raw: &Raw) -> std::result::Result<Option<Keep>, String> {
    let mut chosen = None;
    for (flag, value) in &raw.values {
        if flag == "--keep" {
            chosen = Some(match value.as_str() {
                "relay" => Keep::Server,
                "here" => Keep::Local,
                _ => return Err(format!("--keep takes relay or here\n{USAGE}")),
            });
        }
    }
    Ok(chosen)
}

pub(crate) fn parse_sync(
    command: &str,
    args: &[String],
) -> std::result::Result<SyncOptions, String> {
    let raw = scan(
        command,
        args,
        Accepts {
            values: &["--server", "--user", "--device", "--keep"],
            bools: &[],
            action: true,
            extra: 1,
        },
    )?;
    Ok(SyncOptions {
        server: raw.value("--server"),
        user: raw.value("--user"),
        device: raw.value("--device"),
        keep: keep(&raw)?,
        hub_action: raw.action,
        sync_arg: raw.positionals.into_iter().next(),
        json: raw.json,
        help: raw.help,
    })
}
