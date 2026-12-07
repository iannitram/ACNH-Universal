//! Settings' last rows (#825): Add to Steam, and the hub choices (the paired hub with Pair with
//! a hub and Forget this hub, and Start the hub when the launcher opens).

use super::{read_config, write_config, LAUNCHER_FILE};
use acnh_core::platform::{AppDirs, Os, Vars};
use acnh_core::{hub, steam, vdf, Error, Result};
use std::fs;
use std::path::{Path, PathBuf};

/// The name the launcher's Steam shortcut has (the first run's step 6 uses the same).
pub const STEAM_NAME: &str = "Animal Crossing: New Horizons";
/// `launcher.ini`'s keys for the paired hub, written by pairing.
pub const HUB_NAME_KEY: &str = "hub_name";
pub const HUB_ADDRESS_KEY: &str = "hub_address";
/// What Forget this hub says once it is done.
pub const FORGOTTEN: &str = "Builds will not be pulled until a hub is paired";

/// The Add to Steam row, as the brief names its states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteamState {
    /// No Steam here (not Linux or Windows, or no Steam user folder): no row.
    NotApplicable,
    NotAdded,
    Added,
    /// Steam is running, so its shortcuts file cannot be written.
    NeedsSteamClosed,
    /// The redacted reason.
    Failed(String),
}

/// The Steam user folder Add to Steam writes into: on Linux (SteamOS included) and Windows, the
/// first of `steam::userdata_roots` that is there.
pub fn steam_folder(os: Os, vars: &Vars) -> Option<PathBuf> {
    if !matches!(os, Os::Linux | Os::Windows) {
        return None;
    }
    steam::userdata_roots(vars)
        .into_iter()
        .find(|path| path.is_dir())
}

fn has_launcher_entry(doc: &[(String, vdf::Value)]) -> bool {
    use vdf::Value;
    let Some((_, Value::Map(entries))) = doc.iter().find(|(key, _)| key == "shortcuts") else {
        return false;
    };
    entries.iter().any(|(_, entry)| {
        matches!(entry, Value::Map(fields) if fields.iter().any(|(key, value)| {
            key == "AppName" && matches!(value, Value::Str(name) if name == STEAM_NAME)
        }))
    })
}

/// Whether a Steam user under `userdata` has the launcher's shortcut.
pub fn steam_has_launcher(userdata: &Path) -> bool {
    let Ok(users) = fs::read_dir(userdata) else {
        return false;
    };
    users.flatten().any(|user| {
        fs::read(user.path().join("config").join("shortcuts.vdf"))
            .ok()
            .and_then(|bytes| vdf::read(&bytes).ok())
            .is_some_and(|doc| has_launcher_entry(&doc))
    })
}

impl SteamState {
    /// The row as the Steam folder found (`steam_folder`) has it.
    pub fn detect(userdata: Option<&Path>) -> Self {
        match userdata {
            None => Self::NotApplicable,
            Some(folder) if steam_has_launcher(folder) => Self::Added,
            Some(_) => Self::NotAdded,
        }
    }

    /// The row after Add to Steam ran: a running Steam asks for it to be closed; any other
    /// failure shows its reason with the home folder taken out.
    pub fn after_add(result: Result<()>, home: &Path) -> Self {
        match result {
            Ok(()) => Self::Added,
            Err(Error::Steam(reason)) if reason == steam::CLOSE_STEAM => Self::NeedsSteamClosed,
            Err(error) => Self::Failed(acnh_core::prepare::redact(&error.to_string(), home)),
        }
    }

    pub fn shown(&self) -> bool {
        *self != Self::NotApplicable
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::NeedsSteamClosed => "Try again",
            _ => "Add to Steam",
        }
    }

    pub fn value(&self) -> &'static str {
        match self {
            Self::NotApplicable => "",
            Self::NotAdded | Self::Failed(_) => "Not added",
            Self::Added => "In Steam",
            Self::NeedsSteamClosed => "Close Steam first",
        }
    }

    /// The line under the row: how to close Steam, or why adding failed.
    pub fn message(&self) -> String {
        match self {
            Self::NeedsSteamClosed => {
                format!("To add this to Steam, {}", steam::CLOSE_STEAM_STEPS)
            }
            Self::Failed(reason) => format!("Could not add to Steam: {reason}"),
            _ => String::new(),
        }
    }
}

/// The hub rows: the paired hub, Forget this hub's second press, and Start the hub when the
/// launcher opens on a device that can be a hub.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HubRows {
    /// `hub_name` and `hub_address` from `launcher.ini`.
    pub paired: Option<(String, String)>,
    /// This device can be a hub (`hub_host::role_for`): it has the autostart row.
    pub capable: bool,
    pub autostart: bool,
    pub confirming_forget: bool,
    pub message: String,
}

/// The paired hub as `<config_dir>/launcher.ini` has it; none without a name.
pub fn paired_hub(config_dir: &Path) -> Option<(String, String)> {
    let config = read_config(&config_dir.join(LAUNCHER_FILE)).ok()?;
    let name = config.get(HUB_NAME_KEY).filter(|name| !name.is_empty())?;
    let address = config.get(HUB_ADDRESS_KEY).unwrap_or_default();
    Some((name.to_owned(), address.to_owned()))
}

/// Drop every `key = ...` line of `keys` from the file at `path`, keeping every other line as
/// it is. A file that is not there has nothing to drop.
pub fn remove_keys(path: &Path, keys: &[&str]) -> Result<()> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let kept: String = text
        .split_inclusive('\n')
        .filter(|line| {
            let line = line.trim();
            line.starts_with(['#', ';'])
                || !line
                    .split_once('=')
                    .is_some_and(|(key, _)| keys.contains(&key.trim()))
        })
        .collect();
    acnh_core::platform::atomic_write(path, kept.as_bytes())
}

impl HubRows {
    pub fn load(dirs: &AppDirs, os: Os) -> Self {
        Self {
            paired: paired_hub(&dirs.config),
            capable: crate::hub_host::role_for(os).is_some(),
            autostart: crate::hub_host::load_autostart(dirs),
            confirming_forget: false,
            message: String::new(),
        }
    }

    /// Read the paired hub again (after the pairing overlay closed).
    pub fn reload(&mut self, dirs: &AppDirs) {
        self.paired = paired_hub(&dirs.config);
        self.confirming_forget = false;
        if self.paired.is_some() {
            self.message.clear();
        }
    }

    pub fn line(&self) -> String {
        match &self.paired {
            Some((name, address)) if !address.is_empty() => format!("Hub: {name} at {address}"),
            Some((name, _)) => format!("Hub: {name}"),
            None => "No hub paired".into(),
        }
    }

    pub fn forget_label(&self) -> &'static str {
        if self.confirming_forget {
            "Press again to forget this hub"
        } else {
            "Forget this hub"
        }
    }

    /// Forget this hub: the first press asks again; the second removes `hub_name` and
    /// `hub_address` from `launcher.ini` and the hub from this device's peers.
    pub fn press_forget(&mut self, dirs: &AppDirs) {
        let Some((name, _)) = self.paired.clone() else {
            return;
        };
        if !self.confirming_forget {
            self.confirming_forget = true;
            return;
        }
        self.confirming_forget = false;
        let result = remove_keys(
            &dirs.config.join(LAUNCHER_FILE),
            &[HUB_NAME_KEY, HUB_ADDRESS_KEY],
        )
        .and_then(|()| hub::remove_peer(dirs, &name).map(|_| ()));
        match result {
            Ok(()) => {
                self.paired = None;
                self.message = FORGOTTEN.into();
            }
            Err(error) => {
                self.message = format!("Could not forget the hub ({})", error.code());
            }
        }
    }

    /// Any other press: a pending Forget is no longer asked.
    pub fn cancel_confirm(&mut self) {
        self.confirming_forget = false;
    }

    /// Start the hub when the launcher opens: on or off, kept in `launcher.ini`.
    pub fn toggle_autostart(&mut self, dirs: &AppDirs) -> Result<()> {
        let path = dirs.config.join(LAUNCHER_FILE);
        let mut config = read_config(&path)?;
        let on = !self.autostart;
        config.set(crate::hub_host::AUTOSTART_KEY, if on { "1" } else { "0" });
        write_config(&path, &config)?;
        self.autostart = on;
        Ok(())
    }
}

/// The Steam and hub rows of one Settings page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsLinks {
    pub steam: SteamState,
    pub hub: HubRows,
}

impl SettingsLinks {
    /// The rows as this device has them now: its Steam folder and `launcher.ini`.
    pub fn load(vars: &Vars, dirs: &AppDirs, os: Os) -> Self {
        Self {
            steam: SteamState::detect(steam_folder(os, vars).as_deref()),
            hub: HubRows::load(dirs, os),
        }
    }

    pub fn rows(&self) -> super::LinkRows {
        super::LinkRows {
            steam: self.steam.shown(),
            hub_paired: self.hub.paired.is_some(),
            hub_capable: self.hub.capable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acnh_core::steam::{launcher_shortcut, write_shortcut};

    fn dirs(root: &Path) -> AppDirs {
        AppDirs {
            config: root.join("config"),
            data: root.join("data"),
        }
    }

    /// A Steam user folder with one user, as Steam leaves it.
    fn steam_user(root: &Path) -> PathBuf {
        let userdata = root.join("userdata");
        fs::create_dir_all(userdata.join("1234").join("config")).unwrap();
        userdata
    }

    #[test]
    fn steam_row_states_follow_the_steam_folder() {
        let root = tempfile::tempdir().unwrap();
        // Not found: no row.
        assert_eq!(SteamState::detect(None), SteamState::NotApplicable);
        assert!(!SteamState::NotApplicable.shown());
        let home = root.path().join("home");
        let vars = Vars {
            home: home.clone(),
            data: root.path().join("data"),
            config: root.path().join("config"),
        };
        for os in [Os::Mac, Os::Android, Os::Ios] {
            assert_eq!(steam_folder(os, &vars), None, "{os:?}");
        }
        let userdata = steam_user(root.path());
        let state = SteamState::detect(Some(&userdata));
        assert_eq!(state, SteamState::NotAdded);
        assert_eq!(
            (state.label(), state.value()),
            ("Add to Steam", "Not added")
        );

        // Steam running: nothing written, Close Steam first and Try again.
        let shortcut = launcher_shortcut(
            Path::new("/opt/ACNH-Universal/acnh-app"),
            None,
            STEAM_NAME,
            Path::new("icon.png"),
        );
        let running = write_shortcut(&userdata, &shortcut, &[], &|| true).map(|_| ());
        let state = SteamState::after_add(running, &home);
        assert_eq!(state, SteamState::NeedsSteamClosed);
        assert_eq!(
            (state.label(), state.value()),
            ("Try again", "Close Steam first")
        );
        assert!(
            state.message().contains("quit Steam"),
            "{}",
            state.message()
        );
        assert_eq!(SteamState::detect(Some(&userdata)), SteamState::NotAdded);

        // Try again with Steam closed: In Steam, and Accept writes it again.
        let added = write_shortcut(&userdata, &shortcut, &[], &|| false).map(|_| ());
        assert_eq!(SteamState::after_add(added, &home), SteamState::Added);
        assert_eq!(SteamState::detect(Some(&userdata)), SteamState::Added);
        assert_eq!(SteamState::Added.value(), "In Steam");
        assert_eq!(SteamState::Added.label(), "Add to Steam");
        let again = write_shortcut(&userdata, &shortcut, &[], &|| false).map(|_| ());
        assert_eq!(SteamState::after_add(again, &home), SteamState::Added);

        // A failure shows its reason without the home folder.
        let failed = Err(Error::Io(format!("cannot write {}/x", home.display())));
        let state = SteamState::after_add(failed, &home);
        assert!(matches!(state, SteamState::Failed(_)));
        assert_eq!(state.value(), "Not added");
        assert!(state.message().starts_with("Could not add to Steam"));
        assert!(
            !state.message().contains(&home.display().to_string()),
            "{}",
            state.message()
        );
    }

    #[test]
    fn hub_row_with_and_without_a_paired_hub() {
        let root = tempfile::tempdir().unwrap();
        let dirs = dirs(root.path());
        let rows = HubRows::load(&dirs, Os::Linux);
        assert_eq!(rows.line(), "No hub paired");
        assert!(rows.capable);
        assert!(!rows.autostart, "off by default");
        assert!(!HubRows::load(&dirs, Os::Android).capable);

        fs::create_dir_all(&dirs.config).unwrap();
        fs::write(
            dirs.config.join(LAUNCHER_FILE),
            "hub_name = desktop\nhub_address = 192.168.1.5:7000\n",
        )
        .unwrap();
        let rows = HubRows::load(&dirs, Os::Linux);
        assert_eq!(rows.line(), "Hub: desktop at 192.168.1.5:7000");
    }

    #[test]
    fn forget_needs_two_presses_and_keeps_the_other_lines() {
        let root = tempfile::tempdir().unwrap();
        let dirs = dirs(root.path());
        fs::create_dir_all(&dirs.config).unwrap();
        let launcher = dirs.config.join(LAUNCHER_FILE);
        fs::write(
            &launcher,
            "# my notes\nprofile = desktop\nhub_name = desktop\nhub_address = 192.168.1.5:7000\ntext_size = large\n",
        )
        .unwrap();
        let key = "ab".repeat(32);
        fs::write(
            dirs.config.join("peers.json"),
            format!(
                r#"[{{"device":"desktop","key_hex":"{key}"}},{{"device":"deck","key_hex":"{key}"}}]"#
            ),
        )
        .unwrap();
        let mut rows = HubRows::load(&dirs, Os::Linux);

        rows.press_forget(&dirs);
        assert_eq!(rows.forget_label(), "Press again to forget this hub");
        assert!(rows.paired.is_some());
        assert!(fs::read_to_string(&launcher).unwrap().contains("hub_name"));
        // Another press in between asks again from the start.
        rows.cancel_confirm();
        rows.press_forget(&dirs);
        assert!(rows.paired.is_some());
        rows.press_forget(&dirs);

        assert_eq!(rows.paired, None);
        assert_eq!(rows.message, FORGOTTEN);
        assert_eq!(rows.line(), "No hub paired");
        assert_eq!(
            fs::read_to_string(&launcher).unwrap(),
            "# my notes\nprofile = desktop\ntext_size = large\n"
        );
        let peers: Vec<String> = hub::read_peers(&dirs)
            .unwrap()
            .into_iter()
            .map(|peer| peer.device)
            .collect();
        assert_eq!(peers, ["deck"]);
    }

    #[test]
    fn autostart_round_trips_through_launcher_ini() {
        let root = tempfile::tempdir().unwrap();
        let dirs = dirs(root.path());
        fs::create_dir_all(&dirs.config).unwrap();
        fs::write(
            dirs.config.join(LAUNCHER_FILE),
            "# kept\nprofile = desktop\n",
        )
        .unwrap();
        let mut rows = HubRows::load(&dirs, Os::Windows);
        rows.toggle_autostart(&dirs).unwrap();
        assert!(HubRows::load(&dirs, Os::Windows).autostart);
        let text = fs::read_to_string(dirs.config.join(LAUNCHER_FILE)).unwrap();
        assert!(
            text.contains("# kept") && text.contains("hub_autostart = 1"),
            "{text}"
        );
        rows.toggle_autostart(&dirs).unwrap();
        assert!(!HubRows::load(&dirs, Os::Windows).autostart);
    }
}
