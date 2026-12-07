//! The Settings page's view model (SPEC.md M2): the device profile and the `config.ini`
//! values it writes, the text size, the data folder and the save sync rows. Writing keeps
//! every line of the player's file that is not changed, comments and unknown keys included.
//! The first run's profile only fills keys the player has not set; a profile chosen in
//! Settings writes its three video values over the current ones, because the player asked.

use crate::vm::layout::{TextSize, WindowMode};
use acnh_core::{
    config::Config, platform::Os, prepare::FanMods, profile, profile::DeviceProfile, Error, Result,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

mod links;
pub use links::{steam_folder, HubRows, SettingsLinks, SteamState, STEAM_NAME};

/// A control on the launcher Settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsFocus {
    /// The device profile; Accept moves to the next one.
    Profile,
    /// `video.window`; Accept moves to the next resolution the profiles use.
    Resolution,
    /// `video.frame_cap`; Accept moves between 30 and 60.
    FrameCap,
    Ptbr,
    Speedfix,
    /// Small, Normal, Large, Larger (`launcher.ini` `text_size`).
    TextSize,
    /// "Open data folder", only in a window: full screen shows the folder without a row.
    DataFolder,
    /// Add to Steam (Try again while Steam runs), where a Steam install is found.
    Steam,
    /// Pair with a hub: opens the pairing overlay.
    HubPair,
    /// Forget this hub, only while a hub is paired; pressed twice.
    HubForget,
    /// Start the hub when the launcher opens, only on a device that can be a hub.
    HubAutostart,
    /// "Change account" while save sync is on, or "Set up save sync" when it is off.
    RelaySignIn,
    /// "Turn off save sync", only while save sync is set up.
    RelayOff,
    Back,
}

/// Which save sync controls the page has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayRows {
    /// This build has no save sync setup.
    Hidden,
    /// Save sync is off: only the setup row.
    SignIn,
    /// Save sync is set up: change account and turn off.
    SignInAndOff,
}

/// What Accept on one of the Steam and hub rows does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkAction {
    /// Write the shortcut with artwork (again when it is there, which refreshes the artwork).
    AddToSteam,
    /// Open the pairing overlay over Settings.
    OpenPairing,
    /// Forget this hub (its first press asks again).
    ForgetHub,
    ToggleAutostart,
}

impl SettingsFocus {
    /// The Steam or hub action Accept on this row does; `None` for the other rows.
    pub fn link_action(self) -> Option<LinkAction> {
        match self {
            Self::Steam => Some(LinkAction::AddToSteam),
            Self::HubPair => Some(LinkAction::OpenPairing),
            Self::HubForget => Some(LinkAction::ForgetHub),
            Self::HubAutostart => Some(LinkAction::ToggleAutostart),
            _ => None,
        }
    }
}

/// Which of the Steam and hub rows the page has (Pair with a hub is always there).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkRows {
    /// A Steam install was found (`SteamState::shown`).
    pub steam: bool,
    /// A hub is paired: Forget this hub.
    pub hub_paired: bool,
    /// This device can be a hub: Start the hub when the launcher opens.
    pub hub_capable: bool,
}

/// The controls in focus order. The data folder is a row only in a window, where it opens
/// the system file manager; full screen (Game Mode) only shows the folder. Add to Steam and
/// the hub rows come after it, before the save sync rows.
pub fn settings_rows(relay: RelayRows, mode: WindowMode, links: LinkRows) -> Vec<SettingsFocus> {
    use SettingsFocus::{
        Back, DataFolder, FrameCap, HubAutostart, HubForget, HubPair, Profile, Ptbr, RelayOff,
        RelaySignIn, Resolution, Speedfix, Steam, TextSize,
    };
    let mut rows = vec![Profile, Resolution, FrameCap, Ptbr, Speedfix, TextSize];
    if mode == WindowMode::Window {
        rows.push(DataFolder);
    }
    if links.steam {
        rows.push(Steam);
    }
    rows.push(HubPair);
    if links.hub_paired {
        rows.push(HubForget);
    }
    if links.hub_capable {
        rows.push(HubAutostart);
    }
    match relay {
        RelayRows::Hidden => {}
        RelayRows::SignIn => rows.push(RelaySignIn),
        RelayRows::SignInAndOff => rows.extend([RelaySignIn, RelayOff]),
    }
    rows.push(Back);
    rows
}

/// Move among `rows` with a navigation action; the ends hold.
pub fn move_in(rows: &[SettingsFocus], focus: SettingsFocus, nav: crate::vm::Nav) -> SettingsFocus {
    use crate::vm::Nav;
    let Some(at) = rows.iter().position(|row| *row == focus) else {
        return rows.first().copied().unwrap_or(focus);
    };
    match nav {
        Nav::Down | Nav::Right => rows[(at + 1).min(rows.len() - 1)],
        Nav::Up | Nav::Left => rows[at.saturating_sub(1)],
        _ => focus,
    }
}

/// The save sync rows of Settings: what is set up, and the actions on it. The account comes
/// from `RelaySetup::account`; Change account opens the same pages as the first run's step 5.
#[derive(Debug, Clone)]
pub struct SettingsRelay {
    pub available: bool,
    pub account: Option<crate::vm::relay_setup::Account>,
    /// "Turn off save sync" was pressed once and waits for a second press.
    pub confirming_off: bool,
    /// The sign-in pages, while they are open.
    pub flow: Option<crate::vm::relay_setup::RelaySetupVm>,
    pub message: String,
}

impl SettingsRelay {
    pub fn new(available: bool, account: Option<crate::vm::relay_setup::Account>) -> SettingsRelay {
        SettingsRelay {
            available,
            account,
            confirming_off: false,
            flow: None,
            message: String::new(),
        }
    }

    pub fn rows(&self) -> RelayRows {
        match (self.available, &self.account) {
            (false, _) => RelayRows::Hidden,
            (true, None) => RelayRows::SignIn,
            (true, Some(_)) => RelayRows::SignInAndOff,
        }
    }

    /// The one status line of save sync: on with the service and account, or off.
    pub fn summary(&self) -> String {
        match &self.account {
            Some(account) => format!("Save sync: on ({})", account.summary()),
            None => "Save sync: off. This device plays without syncing.".into(),
        }
    }

    /// The sign-in row. While save sync is on it is the secondary action that says why
    /// someone would press it, not a sign-in that looks pending (#706).
    pub fn sign_in_label(&self) -> &'static str {
        if self.account.is_some() {
            "Change account"
        } else {
            "Set up save sync"
        }
    }

    pub fn turn_off_label(&self) -> &'static str {
        if self.confirming_off {
            "Press again to turn off save sync"
        } else {
            "Turn off save sync"
        }
    }

    /// Open the sign-in pages (Cancel instead of Skip).
    pub fn open_sign_in(&mut self) {
        self.confirming_off = false;
        self.message.clear();
        self.flow = Some(crate::vm::relay_setup::RelaySetupVm::new(false));
    }

    /// How the pages were left: set up shows the new account; Cancel and Back change nothing.
    pub fn flow_outcome(&mut self, outcome: crate::vm::relay_setup::Outcome) {
        use crate::vm::relay_setup::Outcome;
        match outcome {
            Outcome::Open => {}
            // The status line shows the new account; no second line repeats it.
            Outcome::Done(account) => {
                self.message.clear();
                self.account = Some(account);
                self.flow = None;
            }
            Outcome::Skipped | Outcome::Back => self.flow = None,
        }
    }
}

/// The runtime's settings file, in the data root.
pub const CONFIG_FILE: &str = "config.ini";
/// The launcher's settings file, in the launcher's settings folder (`AppDirs::config`).
pub const LAUNCHER_FILE: &str = "launcher.ini";
/// `launcher.ini`'s key for the device profile's id; the first run writes it too.
pub const PROFILE_KEY: &str = "profile";

/// The `config.ini` keys a device profile sets.
pub const FULLSCREEN_KEY: &str = "video.fullscreen";
pub const RESOLUTION_KEY: &str = "video.window";
pub const FRAME_CAP_KEY: &str = "video.frame_cap";

/// The resolutions the Resolution row cycles through: the profiles' and the common desktop
/// ones, smallest first.
pub const RESOLUTIONS: [&str; 5] = [
    "1280x720",
    "1280x800",
    "1920x1080",
    "1920x1200",
    "2560x1600",
];
/// The frame caps the Frame cap row cycles through.
pub const FRAME_CAPS: [&str; 2] = ["30", "60"];

/// What a profile chosen in Settings writes for a key it does not set (the Desktop profile
/// sets none): a computer's window at 1080p and 60 frames a second.
const COMPUTER_VALUES: [(&str, &str); 3] = [
    (FULLSCREEN_KEY, "0"),
    (RESOLUTION_KEY, "1920x1080"),
    (FRAME_CAP_KEY, "60"),
];

/// The three video values choosing `profile` in Settings writes: its own, and the computer
/// value for a key it leaves unset, so a profile chosen after another never keeps the other's
/// full screen or frame cap.
pub fn profile_values(profile: &DeviceProfile) -> [(&'static str, &'static str); 3] {
    COMPUTER_VALUES.map(|(key, fallback)| {
        let own = profile
            .settings
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| *value);
        (key, own.unwrap_or(fallback))
    })
}

/// The profile `launcher.ini` names, or `detected` when it names none or one this build does
/// not have.
pub fn saved_profile(
    config_dir: &Path,
    detected: &'static DeviceProfile,
) -> &'static DeviceProfile {
    let text = fs::read_to_string(config_dir.join(LAUNCHER_FILE)).unwrap_or_default();
    Config::parse(&text)
        .ok()
        .and_then(|config| config.get(PROFILE_KEY).and_then(profile::by_id))
        .unwrap_or(detected)
}

/// This device's profile as its CPU names it (`profile::detect`); a CPU that cannot be read
/// is a desktop.
pub fn detect_this_device() -> &'static DeviceProfile {
    profile::detect(&fs::read_to_string("/proc/cpuinfo").unwrap_or_default())
}

/// `folder` for the screen, with the home folder written as `~` (principle 4: no full home
/// path on screen or in a capture).
pub fn folder_text(folder: &Path, home: &Path) -> String {
    let shown = match folder.strip_prefix(home) {
        Ok(rest) if !home.as_os_str().is_empty() => {
            let rest = rest.display().to_string();
            if rest.is_empty() {
                "~".to_owned()
            } else {
                format!("~{}{rest}", std::path::MAIN_SEPARATOR)
            }
        }
        _ => folder.display().to_string(),
    };
    let home = home.display().to_string();
    if home.is_empty() {
        shown
    } else {
        shown.replace(&home, "~")
    }
}

/// The program that opens a folder in the system file manager.
pub fn file_manager(os: Os) -> &'static str {
    match os {
        Os::Windows => "explorer",
        Os::Mac => "open",
        _ => "xdg-open",
    }
}

/// The next of `values` after `current`; a value not in the list (or none) starts at the
/// first.
fn next_of(values: &[&'static str], current: Option<&str>) -> &'static str {
    let at = current.and_then(|current| values.iter().position(|value| *value == current.trim()));
    match at {
        Some(at) => values[(at + 1) % values.len()],
        None => values[0],
    }
}

/// The Settings page for one data root and one device profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsVm {
    data_root: PathBuf,
    profile: &'static DeviceProfile,
    /// The launcher's settings folder, where `launcher.ini` is; `None` writes no choice there
    /// (the first run's own `SettingsVm`, which writes `profile` itself).
    config_dir: Option<PathBuf>,
    /// The profile this device's CPU names.
    detected: &'static DeviceProfile,
    text_size: TextSize,
    home: PathBuf,
}

impl SettingsVm {
    pub fn new(data_root: impl Into<PathBuf>, profile: &'static DeviceProfile) -> Self {
        Self {
            data_root: data_root.into(),
            profile,
            config_dir: None,
            detected: profile,
            text_size: TextSize::default(),
            home: PathBuf::new(),
        }
    }

    /// The launcher's Settings page: the profile and text size saved in
    /// `<config_dir>/launcher.ini` (the detected profile when none is saved).
    pub fn for_device(
        data_root: impl Into<PathBuf>,
        config_dir: impl Into<PathBuf>,
        detected: &'static DeviceProfile,
        home: impl Into<PathBuf>,
    ) -> Self {
        let config_dir = config_dir.into();
        Self {
            data_root: data_root.into(),
            profile: saved_profile(&config_dir, detected),
            text_size: TextSize::load(&config_dir),
            config_dir: Some(config_dir),
            detected,
            home: home.into(),
        }
    }

    pub fn profile(&self) -> &'static DeviceProfile {
        self.profile
    }

    /// The Device profile row's value: its name, and "(detected)" when it is the profile this
    /// device's CPU names (the first run's choice).
    pub fn profile_label(&self) -> String {
        if self.profile.id == self.detected.id {
            format!("{} (detected)", self.profile.name)
        } else {
            self.profile.name.to_owned()
        }
    }

    /// Choose `profile`: its three video values go into `config.ini` over the current ones,
    /// every other line kept, and its id into `launcher.ini`.
    pub fn choose_profile(&mut self, profile: &'static DeviceProfile) -> Result<()> {
        let mut config = self.config()?;
        for (key, value) in profile_values(profile) {
            config.set(key, value);
        }
        write_config(&self.config_path(), &config)?;
        if let Some(dir) = &self.config_dir {
            let path = dir.join(LAUNCHER_FILE);
            let mut launcher = read_config(&path)?;
            launcher.set(PROFILE_KEY, profile.id);
            write_config(&path, &launcher)?;
        }
        self.profile = profile;
        Ok(())
    }

    /// Accept on Device profile: the next built-in profile, after the last the first.
    pub fn next_profile(&mut self) -> Result<()> {
        let all = profile::builtin();
        let at = all.iter().position(|item| item.id == self.profile.id);
        let next = &all[at.map_or(0, |at| (at + 1) % all.len())];
        self.choose_profile(next)
    }

    /// `video.window` as `config.ini` has it.
    pub fn resolution(&self) -> Result<Option<String>> {
        Ok(self.config()?.get(RESOLUTION_KEY).map(str::to_owned))
    }

    /// `video.frame_cap` as `config.ini` has it.
    pub fn frame_cap(&self) -> Result<Option<String>> {
        Ok(self.config()?.get(FRAME_CAP_KEY).map(str::to_owned))
    }

    /// The Resolution row's value.
    pub fn resolution_label(&self) -> String {
        match self.resolution() {
            Ok(Some(value)) => value,
            Ok(None) => "Game default".into(),
            Err(_) => "Cannot read config.ini".into(),
        }
    }

    /// The Frame cap row's value.
    pub fn frame_cap_label(&self) -> String {
        match self.frame_cap() {
            Ok(Some(value)) => format!("{value} FPS"),
            Ok(None) => "Game default".into(),
            Err(_) => "Cannot read config.ini".into(),
        }
    }

    /// Accept on Resolution: the next of `RESOLUTIONS`, written as `video.window`.
    pub fn next_resolution(&self) -> Result<&'static str> {
        let next = next_of(&RESOLUTIONS, self.resolution()?.as_deref());
        self.set_value(RESOLUTION_KEY, next)?;
        Ok(next)
    }

    /// Accept on Frame cap: 30 and 60 in turn, written as `video.frame_cap`.
    pub fn next_frame_cap(&self) -> Result<&'static str> {
        let next = next_of(&FRAME_CAPS, self.frame_cap()?.as_deref());
        self.set_value(FRAME_CAP_KEY, next)?;
        Ok(next)
    }

    pub fn text_size(&self) -> TextSize {
        self.text_size
    }

    /// The Text size row's value.
    pub fn text_size_label(&self) -> &'static str {
        match self.text_size {
            TextSize::Small => "Small",
            TextSize::Normal => "Normal",
            TextSize::Large => "Large",
            TextSize::Larger => "Larger",
        }
    }

    /// Accept on Text size: the next size (after Larger, Small), saved in `launcher.ini`.
    /// The shell lays the window out again with it.
    pub fn next_text_size(&mut self) -> Result<TextSize> {
        let all = TextSize::ALL;
        let next = all[(self.text_size.index() + 1) % all.len()];
        if let Some(dir) = &self.config_dir {
            next.save(dir)?;
        }
        self.text_size = next;
        Ok(next)
    }

    /// The data root, where `config.ini`, the saves and the backups are.
    pub fn data_folder(&self) -> &Path {
        &self.data_root
    }

    /// The data folder as the page shows it: the home folder written as `~`.
    pub fn data_folder_text(&self) -> String {
        folder_text(&self.data_root, &self.home)
    }

    /// `<data root>/config.ini`.
    pub fn config_path(&self) -> PathBuf {
        self.data_root.join(CONFIG_FILE)
    }

    /// The file as parsed; a missing file is an empty one.
    pub fn config(&self) -> Result<Config> {
        read_config(&self.config_path())
    }

    /// The effective fan mod switches for this machine: pt-BR is opt-in; SpeedFix is on by
    /// default on a computer when the setting is absent.
    pub fn fan_mods(&self) -> Result<(bool, bool)> {
        let config = self.config()?;
        let mods = FanMods::for_target(&config, Os::current());
        Ok((mods.ptbr, mods.speedfix))
    }

    /// Write the profile's settings for keys the player has not set; keys already in the file
    /// keep their values.
    pub fn apply_profile(&self) -> Result<()> {
        let mut config = self.config()?;
        for (key, value) in self.profile.settings {
            if config.get(key).is_none() {
                config.set(key, value);
            }
        }
        write_config(&self.config_path(), &config)
    }

    /// Set one value in `config.ini`, leaving every other line as it is.
    pub fn set_value(&self, key: &str, value: &str) -> Result<()> {
        if key.trim().is_empty() || key.contains(['=', '\n', '\r']) {
            return Err(Error::Config(format!("not a setting name: {key}")));
        }
        if value.contains(['\n', '\r']) {
            return Err(Error::Config(format!(
                "the value of {key} has a line break"
            )));
        }
        let mut config = self.config()?;
        config.set(key.trim(), value.trim());
        write_config(&self.config_path(), &config)
    }
}

fn read_config(path: &Path) -> Result<Config> {
    match fs::read_to_string(path) {
        Ok(text) => Config::parse(&text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
        Err(error) => Err(Error::Io(format!(
            "cannot read {}: {error}",
            path.display()
        ))),
    }
}

fn write_config(path: &Path, config: &Config) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| Error::Io(format!("cannot create {}: {error}", parent.display())))?;
    }
    acnh_core::platform::atomic_write(path, config.to_text().as_bytes())
        .map_err(|error| Error::Io(format!("cannot write {}: {error}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::{
        file_manager, folder_text, saved_profile, RelayRows, SettingsRelay, SettingsVm,
        CONFIG_FILE, LAUNCHER_FILE, RESOLUTIONS,
    };
    use crate::vm::layout::TextSize;
    use crate::vm::scratch;
    use acnh_core::profile;
    use std::fs;

    #[test]
    fn fan_mod_switches_show_the_computer_default_and_persist_independently() {
        let root = scratch("fan-mod-settings");
        let vm = SettingsVm::new(&root, &profile::builtin()[2]);
        let speedfix_default = acnh_core::platform::Os::current().is_computer();
        assert_eq!(vm.fan_mods().unwrap(), (false, speedfix_default));
        vm.set_value("mods.ptbr", "1").unwrap();
        assert_eq!(vm.fan_mods().unwrap(), (true, speedfix_default));
        vm.set_value("mods.speedfix", "0").unwrap();
        vm.set_value("mods.ptbr", "0").unwrap();
        assert_eq!(vm.fan_mods().unwrap(), (false, false));
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn changing_a_setting_keeps_my_own_lines() {
        let root = scratch("settings-keep-lines");
        fs::create_dir_all(&root).ok();
        let original = "# my notes\n[video]\nmy.key = 7\nvideo.window = 800x600\n";
        fs::write(root.join(CONFIG_FILE), original).ok();

        let vm = SettingsVm::new(
            &root,
            profile::by_id("desktop").unwrap_or(&profile::builtin()[2]),
        );
        assert!(vm.set_value("video.frame_cap", "45").is_ok());

        let text = fs::read_to_string(root.join(CONFIG_FILE)).unwrap_or_default();
        assert!(text.starts_with("# my notes\n[video]\nmy.key = 7\nvideo.window = 800x600\n"));
        assert!(text.ends_with("video.frame_cap = 45\n"));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn profile_fills_unset_keys_and_keeps_mine() {
        let root = scratch("settings-profile");
        fs::create_dir_all(&root).ok();
        fs::write(root.join(CONFIG_FILE), "video.window = 800x600\n").ok();

        let profile = profile::by_id("amd-handheld").unwrap_or(&profile::builtin()[0]);
        let vm = SettingsVm::new(&root, profile);
        assert!(vm.apply_profile().is_ok());

        let config = vm.config().ok();
        let get = |key: &str| config.as_ref().and_then(|c| c.get(key).map(str::to_owned));
        assert_eq!(get("video.window").as_deref(), Some("800x600"));
        assert_eq!(get("video.fullscreen").as_deref(), Some("1"));
        assert_eq!(get("video.frame_cap").as_deref(), Some("30"));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn setting_rejects_a_line_break_in_the_value() {
        let root = scratch("settings-reject");
        let vm = SettingsVm::new(&root, &profile::builtin()[2]);
        assert!(vm.set_value("video.frame_cap", "30\nx = 1").is_err());
        assert!(!root.join(CONFIG_FILE).exists());
    }

    fn dropbox() -> crate::vm::relay_setup::Account {
        crate::vm::relay_setup::Account {
            service: crate::vm::relay_setup::Service::Dropbox,
            name: "name@example.test".into(),
            address: None,
        }
    }

    #[test]
    fn save_sync_off_offers_set_up_only() {
        let relay = SettingsRelay::new(true, None);
        assert_eq!(relay.rows(), RelayRows::SignIn);
        assert_eq!(
            relay.summary(),
            "Save sync: off. This device plays without syncing."
        );
        assert_eq!(relay.sign_in_label(), "Set up save sync");
    }

    #[test]
    fn save_sync_on_shows_one_status_line_and_no_pending_sign_in() {
        let mut relay = SettingsRelay::new(true, Some(dropbox()));
        assert_eq!(relay.rows(), RelayRows::SignInAndOff);
        assert_eq!(
            relay.summary(),
            "Save sync: on (Dropbox, name@example.test)"
        );
        assert_eq!(relay.sign_in_label(), "Change account");
        assert_eq!(relay.turn_off_label(), "Turn off save sync");
        for label in [relay.summary().as_str(), relay.sign_in_label()] {
            assert!(!label.contains("Sign in"), "{label}");
        }

        // Finishing the sign-in pages leaves the status line as the only line.
        relay.open_sign_in();
        relay.flow_outcome(crate::vm::relay_setup::Outcome::Done(dropbox()));
        assert!(relay.flow.is_none());
        assert_eq!(relay.message, "");
        assert_eq!(
            relay.summary(),
            "Save sync: on (Dropbox, name@example.test)"
        );
    }

    #[test]
    fn turn_off_asks_before_it_turns_off() {
        let mut relay = SettingsRelay::new(true, Some(dropbox()));
        relay.confirming_off = true;
        assert_eq!(relay.turn_off_label(), "Press again to turn off save sync");
        assert_eq!(relay.sign_in_label(), "Change account");
        assert_eq!(
            relay.summary(),
            "Save sync: on (Dropbox, name@example.test)"
        );
        relay.open_sign_in();
        assert!(!relay.confirming_off);
        assert_eq!(relay.turn_off_label(), "Turn off save sync");
    }

    #[test]
    fn choosing_a_profile_writes_its_three_values_and_keeps_my_lines() {
        let root = scratch("settings-choose-profile");
        let config_dir = root.join("config");
        fs::create_dir_all(&root).ok();
        let original = "# my notes\n[video]\nwindow = 800x600\nmy.key = 7\n; end\n";
        fs::write(root.join(CONFIG_FILE), original).unwrap();
        let desktop = profile::by_id("desktop").unwrap();
        let mut vm = SettingsVm::for_device(&root, &config_dir, desktop, "/fake-home");

        let handheld = profile::by_id("amd-handheld").unwrap();
        vm.choose_profile(handheld).unwrap();
        let text = fs::read_to_string(root.join(CONFIG_FILE)).unwrap();
        assert!(text.starts_with("# my notes\n[video]\nwindow = 1280x800\nmy.key = 7\n; end\n"));
        let config = vm.config().unwrap();
        assert_eq!(config.get("video.window"), Some("1280x800"));
        assert_eq!(config.get("video.fullscreen"), Some("1"));
        assert_eq!(config.get("video.frame_cap"), Some("30"));
        assert_eq!(config.get("video.my.key"), None);
        assert_eq!(config.get("my.key"), Some("7"));
        assert_eq!(vm.profile_label(), "AMD handheld");

        // Desktop sets none of the three: the computer values replace the handheld's.
        vm.next_profile().unwrap();
        vm.next_profile().unwrap();
        assert_eq!(vm.profile().id, "desktop");
        assert_eq!(vm.profile_label(), "Desktop (detected)");
        let config = vm.config().unwrap();
        assert_eq!(config.get("video.window"), Some("1920x1080"));
        assert_eq!(config.get("video.fullscreen"), Some("0"));
        assert_eq!(config.get("video.frame_cap"), Some("60"));
        // After the last profile, the first.
        vm.next_profile().unwrap();
        assert_eq!(vm.profile().id, "amd-handheld");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_profile_round_trips_through_launcher_ini() {
        let root = scratch("settings-profile-saved");
        let config_dir = root.join("config");
        fs::create_dir_all(&config_dir).ok();
        fs::write(
            config_dir.join(LAUNCHER_FILE),
            "# mine\ngame_folder = /example/game\n",
        )
        .unwrap();
        let desktop = profile::by_id("desktop").unwrap();
        // Nothing saved: the detected profile.
        assert_eq!(saved_profile(&config_dir, desktop).id, "desktop");

        let mut vm = SettingsVm::for_device(&root, &config_dir, desktop, "");
        vm.choose_profile(profile::by_id("strix-halo-tablet").unwrap())
            .unwrap();
        let text = fs::read_to_string(config_dir.join(LAUNCHER_FILE)).unwrap();
        assert!(
            text.starts_with("# mine\ngame_folder = /example/game\n"),
            "{text}"
        );
        assert!(text.contains("profile = strix-halo-tablet\n"), "{text}");

        // The shell's next start builds Settings with the saved profile, not the detected one.
        assert_eq!(saved_profile(&config_dir, desktop).id, "strix-halo-tablet");
        let again = SettingsVm::for_device(&root, &config_dir, desktop, "");
        assert_eq!(again.profile().id, "strix-halo-tablet");
        assert_eq!(again.profile_label(), "Strix Halo tablet");

        // An id this build does not have is the detected profile.
        fs::write(config_dir.join(LAUNCHER_FILE), "profile = toaster\n").unwrap();
        assert_eq!(saved_profile(&config_dir, desktop).id, "desktop");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn resolution_and_frame_cap_cycle_and_write_one_key_each() {
        let root = scratch("settings-cycle");
        fs::create_dir_all(&root).ok();
        fs::write(root.join(CONFIG_FILE), "# keep\nother = 1\n").unwrap();
        let vm = SettingsVm::new(&root, profile::by_id("desktop").unwrap());
        assert_eq!(vm.resolution_label(), "Game default");
        assert_eq!(vm.frame_cap_label(), "Game default");

        let mut seen = Vec::new();
        for _ in 0..RESOLUTIONS.len() + 1 {
            seen.push(vm.next_resolution().unwrap());
        }
        assert_eq!(&seen[..RESOLUTIONS.len()], RESOLUTIONS);
        assert_eq!(seen[RESOLUTIONS.len()], RESOLUTIONS[0]);
        assert_eq!(vm.resolution_label(), "1280x720");
        assert_eq!(
            fs::read_to_string(root.join(CONFIG_FILE)).unwrap(),
            "# keep\nother = 1\nvideo.window = 1280x720\n"
        );

        assert_eq!(vm.next_frame_cap().unwrap(), "30");
        assert_eq!(vm.next_frame_cap().unwrap(), "60");
        assert_eq!(vm.frame_cap_label(), "60 FPS");
        assert_eq!(vm.next_frame_cap().unwrap(), "30");
        assert_eq!(
            fs::read_to_string(root.join(CONFIG_FILE)).unwrap(),
            "# keep\nother = 1\nvideo.window = 1280x720\nvideo.frame_cap = 30\n"
        );

        // A value not in the list starts the cycle again.
        vm.set_value("video.window", "800x600").unwrap();
        assert_eq!(vm.next_resolution().unwrap(), "1280x720");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn text_size_cycles_and_is_saved() {
        let root = scratch("settings-text-size");
        let config_dir = root.join("config");
        let mut vm = SettingsVm::for_device(&root, &config_dir, &profile::builtin()[2], "");
        assert_eq!(vm.text_size(), TextSize::Normal);
        let mut seen = Vec::new();
        for _ in 0..4 {
            let size = vm.next_text_size().unwrap();
            assert_eq!(TextSize::load(&config_dir), size);
            seen.push(vm.text_size_label());
        }
        assert_eq!(seen, ["Large", "Larger", "Small", "Normal"]);
        vm.next_text_size().unwrap();
        let again = SettingsVm::for_device(&root, &config_dir, &profile::builtin()[2], "");
        assert_eq!(again.text_size(), TextSize::Large);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_data_folder_never_shows_the_home_path() {
        let home = std::env::temp_dir().join("fake-home-for-settings");
        let root = home.join("data").join("acnh-universal").join("root");
        let vm = SettingsVm::for_device(&root, home.join("config"), &profile::builtin()[2], &home);
        let text = vm.data_folder_text();
        let home_text = home.display().to_string();
        assert!(!text.contains(&home_text), "{text}");
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(text, format!("~{sep}data{sep}acnh-universal{sep}root"));
        assert_eq!(folder_text(&home, &home), "~");
        // A folder outside home is shown as it is.
        let elsewhere = std::path::Path::new("/srv/acnh");
        assert_eq!(
            folder_text(elsewhere, &home),
            elsewhere.display().to_string()
        );
    }

    #[test]
    fn the_file_manager_follows_the_system() {
        use acnh_core::platform::Os;
        assert_eq!(file_manager(Os::Windows), "explorer");
        assert_eq!(file_manager(Os::Mac), "open");
        assert_eq!(file_manager(Os::Linux), "xdg-open");
    }

    #[test]
    fn the_data_folder_is_a_row_only_in_a_window() {
        use super::{settings_rows, SettingsFocus};
        use crate::vm::layout::WindowMode;
        for relay in [
            RelayRows::Hidden,
            RelayRows::SignIn,
            RelayRows::SignInAndOff,
        ] {
            let links = super::LinkRows::default();
            let window = settings_rows(relay, WindowMode::Window, links);
            let full = settings_rows(relay, WindowMode::FullScreen, links);
            assert!(window.contains(&SettingsFocus::DataFolder));
            assert!(!full.contains(&SettingsFocus::DataFolder));
            assert_eq!(window.len(), full.len() + 1);
            assert_eq!(window[0], SettingsFocus::Profile);
            assert_eq!(window.last(), Some(&SettingsFocus::Back));
        }
    }
}
