//! This machine's own name, one rule for the app and the command line.

/// This machine's name for save-relay's device slug and the hub's device label: the host-name variables, then the
/// `hostname` command (macOS and most Linux shells do not export `HOSTNAME`), and only when
/// both are empty a literal "device" with a short random suffix, so two such machines never
/// share a name. The result is stored in the config at setup, so the suffix stays stable.
/// A Mac's `hostname` ends in `.local` (`Name.local`): only the part before the first dot is
/// kept, so the relay does not list the device as `name-local`.
pub fn machine_name() -> String {
    device_name_from(
        ["HOSTNAME", "COMPUTERNAME"]
            .iter()
            .find_map(|name| std::env::var(name).ok()),
        || {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .and_then(|out| String::from_utf8(out.stdout).ok())
        },
        random_suffix,
    )
}

fn device_name_from(
    env: Option<String>,
    command: impl FnOnce() -> Option<String>,
    suffix: impl FnOnce() -> String,
) -> String {
    let usable = |name: String| Some(short_host_name(&name)).filter(|name| !name.is_empty());
    env.and_then(usable)
        .or_else(|| command().and_then(usable))
        .unwrap_or_else(|| format!("device-{}", suffix()))
}

/// A host name without its domain: `Name.local` and `name.example.org` give `Name` and `name`.
fn short_host_name(name: &str) -> String {
    let name = name.trim();
    name.split('.').next().unwrap_or(name).trim().to_owned()
}

/// Six hex digits from the standard library's randomly keyed hasher.
fn random_suffix() -> String {
    use std::hash::{BuildHasher, Hasher};
    let value = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    format!("{:06x}", value & 0xff_ffff)
}

#[cfg(test)]
mod tests;
