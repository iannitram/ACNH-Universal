//! The launcher as a build hub: the Fleet page turns it on and off, pairs a device from the page
//! (the device and its six digits, Codes match or Not mine, #822), shares this device's
//! prepared game with paired devices (Share this build), and says who is paired, by name.

use crate::vm::fleet::{HubRole, HubState, Pairing, ShareRow};
use acnh_core::config::Config;
use acnh_core::fsutil::append_line_rotating;
use acnh_core::hub::{self, HostConfig, HubHost};
use acnh_core::platform::{AppDirs, Os};
use acnh_core::{bundle, prepare, recipe};
use std::cell::RefCell;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::time::Instant;

/// #605's newest-five rule: rotate `hub.log` at 1 MiB, keeping the current file and four older.
const HUB_LOG_MAX_BYTES: u64 = 1024 * 1024;
const HUB_LOG_KEEP: usize = 5;

/// `launcher.ini`'s key for Share this build: `1` on, anything else (or none) off.
pub const SHARE_KEY: &str = "hub_share_prepared";
/// `launcher.ini`'s key for Start the hub when the launcher opens: `1` on, else off.
pub const AUTOSTART_KEY: &str = "hub_autostart";

/// The hub this launcher can be, if any: the machine class decides which builds it serves.
pub fn role_for(os: Os) -> Option<recipe::Hub> {
    match os {
        Os::Linux | Os::Windows | Os::Mac => Some(recipe::hub_for(os)),
        Os::Ios | Os::Android => None,
    }
}

/// Whether this device's hub can share its prepared game: the Strix Halo tablet and the
/// desktop. A Mac hub cannot serve prepared data (`hub/host.rs`), so it has no Share row.
pub fn can_share(os: Os) -> bool {
    role_for(os).is_some_and(|role| role != recipe::Hub::Mac)
}

/// The paired devices as one phrase: "no devices paired yet" or "paired: a, b".
pub fn paired_line(names: &[String]) -> String {
    if names.is_empty() {
        "no devices paired yet".into()
    } else {
        format!("paired: {}", names.join(", "))
    }
}

/// The listening addresses as one phrase, the LAN one first and the tailnet ones marked.
fn listen_line(addresses: &[SocketAddr]) -> String {
    let mut line = String::new();
    for (index, address) in addresses.iter().enumerate() {
        if index > 0 {
            line.push_str(" and ");
        }
        line.push_str(&address.to_string());
        if index > 0 {
            line.push_str(" (tailnet)");
        }
    }
    line
}

fn launcher_config(dirs: &AppDirs) -> acnh_core::Result<Config> {
    match std::fs::read_to_string(dirs.config.join("launcher.ini")) {
        Ok(text) => Config::parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(e.into()),
    }
}

/// Share this build as `launcher.ini` has it; off when the file or the key is missing.
pub fn load_share(dirs: &AppDirs) -> bool {
    launcher_config(dirs)
        .ok()
        .is_some_and(|config| config.get(SHARE_KEY) == Some("1"))
}

/// Start the hub when the launcher opens, as `launcher.ini` has it; off when the file or the
/// key is missing.
pub fn load_autostart(dirs: &AppDirs) -> bool {
    launcher_config(dirs)
        .ok()
        .is_some_and(|config| config.get(AUTOSTART_KEY) == Some("1"))
}

/// Writes Share this build into `launcher.ini`, keeping every other line as it was.
pub fn save_share(dirs: &AppDirs, on: bool) -> acnh_core::Result<()> {
    let mut config = launcher_config(dirs)?;
    config.set(SHARE_KEY, if on { "1" } else { "0" });
    std::fs::create_dir_all(&dirs.config)?;
    acnh_core::platform::atomic_write(
        &dirs.config.join("launcher.ini"),
        config.to_text().as_bytes(),
    )
}

/// The game version of the build this device can share: a prepared game here and a known
/// installed build. `None` when there is nothing to share yet.
pub fn shareable_version(dirs: &AppDirs, os: Os) -> Option<String> {
    let prepared = prepare::prepared_folder(os, dirs);
    if !prepared.join("analysis/main.bin").is_file() {
        return None;
    }
    crate::fleet_report::installed_build(dirs, os).map(|(version, _)| version)
}

/// Publishes the build in the install folder for `os` unless a build of that version is
/// published already (`hub::publish_build`, as Prepare does).
pub fn publish_if_needed(dirs: &AppDirs, os: Os, version: &str) -> acnh_core::Result<()> {
    let builds = HubController::builds_dir(dirs);
    let published = std::fs::read_dir(&builds)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| std::fs::read_to_string(entry.path().join("bundle.txt")).ok())
        .filter_map(|text| bundle::from_text(&text).ok())
        .any(|b| b.target == os && b.version == version);
    if !published {
        hub::publish_build(
            &builds,
            &dirs.install(),
            os,
            version,
            env!("CARGO_PKG_VERSION"),
        )?;
    }
    Ok(())
}

/// Codes match was pressed for this device; it is paired once the hub records a new key.
struct Answered {
    device: String,
    key_before: Option<String>,
    at: Instant,
}

pub struct HubController {
    dirs: AppDirs,
    os: Os,
    address: Box<dyn Fn() -> Option<IpAddr>>,
    tailnet: Box<dyn Fn() -> Option<IpAddr>>,
    announce: bool,
    host: Option<HubHost>,
    /// The port the hub last listened on: a restart (Share this build) keeps it when it can.
    port: Option<u16>,
    message: String,
    /// Share this build (`hub_share_prepared` in `launcher.ini`).
    share: bool,
    /// The waiting attempt whose digits the hub row last showed: Codes match and Not mine
    /// answer only that one, never a device that arrived after the row was drawn.
    shown: std::cell::Cell<Option<u64>>,
    /// The device whose digits were last shown, to say so if it stops.
    shown_device: RefCell<Option<String>>,
    pairing: RefCell<Pairing>,
    answered: RefCell<Option<Answered>>,
}

impl HubController {
    pub fn new(dirs: AppDirs, os: Os) -> Self {
        Self::with(
            dirs,
            os,
            Box::new(hub::local_home_address),
            Box::new(hub::local_tailnet_address),
            true,
        )
    }

    /// With the address finders and the announcement given (tests use the loopback and no mDNS).
    pub fn with(
        dirs: AppDirs,
        os: Os,
        address: Box<dyn Fn() -> Option<IpAddr>>,
        tailnet: Box<dyn Fn() -> Option<IpAddr>>,
        announce: bool,
    ) -> Self {
        let share = load_share(&dirs);
        Self {
            dirs,
            os,
            address,
            tailnet,
            announce,
            host: None,
            port: None,
            message: String::new(),
            share,
            shown: std::cell::Cell::new(None),
            shown_device: RefCell::new(None),
            pairing: RefCell::new(Pairing::Idle),
            answered: RefCell::new(None),
        }
    }

    /// Where finished builds are published for this hub to serve.
    pub fn builds_dir(dirs: &AppDirs) -> PathBuf {
        dirs.data.join("builds")
    }

    pub fn available(&self) -> bool {
        role_for(self.os).is_some()
    }

    pub fn is_on(&self) -> bool {
        self.host.is_some()
    }

    /// The first address the hub listens on, while it is on.
    pub fn address(&self) -> Option<SocketAddr> {
        self.host.as_ref().map(HubHost::address)
    }

    /// The device waiting for the owner's answer, with its six digits.
    pub fn waiting(&self) -> Option<hub::WaitingDevice> {
        self.host.as_ref().and_then(|host| host.status().waiting)
    }

    /// Codes match (`true`) or Not mine (`false`) for the waiting device: the hub records it
    /// only after Codes match here and its own Accept. False when no device waits, or when the
    /// waiting one is not the one the row last showed (the person has not seen its digits).
    pub fn answer(&self, accept: bool) -> bool {
        let (Some(host), Some(waiting)) = (&self.host, self.waiting()) else {
            return false;
        };
        if self.shown.get() != Some(waiting.id) || !host.answer_pairing(waiting.id, accept) {
            return false;
        }
        if accept {
            let key_before = self.peer_key(&waiting.device);
            *self.answered.borrow_mut() = Some(Answered {
                device: waiting.device,
                key_before,
                at: Instant::now(),
            });
            *self.pairing.borrow_mut() = Pairing::Code;
        } else {
            *self.pairing.borrow_mut() = Pairing::Failed(format!(
                "Not paired with {}: nothing was saved",
                waiting.device
            ));
        }
        true
    }

    fn peer_key(&self, device: &str) -> Option<String> {
        hub::read_peers(&self.dirs)
            .unwrap_or_default()
            .into_iter()
            .find(|peer| peer.device == device)
            .map(|peer| peer.key_hex)
    }

    /// Pair a device on a hub: turns the hub on if it is off and waits for a device. False on
    /// a device that cannot be a hub: the shell opens the device side of pairing instead.
    pub fn pair_a_device(&mut self) -> bool {
        if !self.available() {
            return false;
        }
        if !self.is_on() {
            self.toggle();
        }
        if self.is_on() {
            *self.answered.borrow_mut() = None;
            *self.pairing.borrow_mut() = Pairing::Searching;
        }
        true
    }

    /// The device side of pairing (the overlay) paired this device with `hub`.
    pub fn paired_with(&self, hub: &str) {
        *self.pairing.borrow_mut() = Pairing::Paired(hub.to_owned());
    }

    /// Turns the hub on (announces, serves, arms pairing) or off.
    pub fn toggle(&mut self) {
        self.message.clear();
        if self.host.take().is_some() {
            *self.answered.borrow_mut() = None;
            let mut pairing = self.pairing.borrow_mut();
            if matches!(*pairing, Pairing::Searching | Pairing::Code) {
                *pairing = Pairing::Idle;
            }
            return;
        }
        if let Err(error) = self.start() {
            self.message = format!("Could not turn the hub on ({})", error.code());
        }
    }

    /// Share this build on or off: kept in `launcher.ini`; on publishes the installed build if
    /// it is not published yet, and a running hub starts again serving the prepared game.
    pub fn toggle_share(&mut self) {
        self.message.clear();
        if !can_share(self.os) {
            return;
        }
        let on = !self.share;
        let version = shareable_version(&self.dirs, self.os);
        if on && version.is_none() {
            return;
        }
        let result = (|| {
            if let (true, Some(version)) = (on, &version) {
                publish_if_needed(&self.dirs, self.os, version)?;
            }
            save_share(&self.dirs, on)
        })();
        if let Err(error) = result {
            self.message = format!("Could not share this build ({})", error.code());
            return;
        }
        self.share = on;
        if self.host.take().is_some() {
            if let Err(error) = self.start() {
                self.message = format!("Could not turn the hub on ({})", error.code());
            }
        }
    }

    /// The prepared game the hub serves to paired devices: this device's prepared folder while
    /// Share this build is on and there is one, else `None`.
    pub fn prepared_to_serve(&self) -> Option<PathBuf> {
        if !self.share || !can_share(self.os) {
            return None;
        }
        let prepared = prepare::prepared_folder(self.os, &self.dirs);
        prepared
            .join("analysis/main.bin")
            .is_file()
            .then_some(prepared)
    }

    /// What the hub serves and how it presents itself.
    fn host_config(&self, role: recipe::Hub, builds: PathBuf) -> HostConfig {
        HostConfig {
            name: role.key().to_owned(),
            role,
            builds,
            prepared: self.prepared_to_serve(),
            pair: true,
            announce: self.announce,
            on_request: None,
        }
    }

    fn start(&mut self) -> acnh_core::Result<()> {
        let role = role_for(self.os)
            .ok_or_else(|| acnh_core::Error::Hub("this device cannot be a hub".into()))?;
        let ip = (self.address)()
            .ok_or_else(|| acnh_core::Error::Hub("this device is not on a home network".into()))?;
        let builds = Self::builds_dir(&self.dirs);
        std::fs::create_dir_all(&builds)?;
        // A free port on the home address (the one it had, when it starts again); the
        // announcement tells other devices which.
        let lan = self
            .port
            .and_then(|port| TcpListener::bind((ip, port)).ok())
            .map_or_else(|| TcpListener::bind((ip, 0)), Ok)?;
        let port = lan.local_addr()?.port();
        self.port = Some(port);
        let mut listeners = vec![lan];
        // The tailnet listener uses the same port when it can, so one typed address works.
        let tailnet = hub::pick_listen_addresses(None, (self.tailnet)())
            .into_iter()
            .next()
            .filter(|tailnet| *tailnet != ip);
        if let Some(tailnet) = tailnet {
            // The tailnet is a bonus: if it cannot be bound, the hub still serves the LAN.
            if let Ok(listener) =
                TcpListener::bind((tailnet, port)).or_else(|_| TcpListener::bind((tailnet, 0)))
            {
                listeners.push(listener);
            }
        }
        let logs = self.dirs.logs();
        // Requests run on several threads: one lock per controller keeps two from rotating at once.
        let log_lock = std::sync::Mutex::new(());
        let on_request = std::sync::Arc::new(move |record: &hub::RequestRecord| {
            let _guard = log_lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let _ = append_line_rotating(
                &logs.join("hub.log"),
                &record.to_string(),
                HUB_LOG_MAX_BYTES,
                HUB_LOG_KEEP,
            );
        });
        let mut config = self.host_config(role, builds);
        config.on_request = Some(on_request);
        self.host = Some(HubHost::start(self.dirs.clone(), listeners, config)?);
        Ok(())
    }

    /// Where Pair a device is: a waiting device shows as `Code`; after Codes match, `Paired`
    /// once the hub has recorded it, `Failed` if it never is.
    fn pairing_now(&self, waiting: Option<&hub::WaitingDevice>) -> Pairing {
        if let Some(waiting) = waiting {
            *self.shown_device.borrow_mut() = Some(waiting.device.clone());
            *self.pairing.borrow_mut() = Pairing::Code;
            return Pairing::Code;
        }
        let mut answered = self.answered.borrow_mut();
        if let Some(done) = answered.as_ref() {
            let key = self.peer_key(&done.device);
            if key.is_some() && key != done.key_before {
                *self.pairing.borrow_mut() = Pairing::Paired(done.device.clone());
                *answered = None;
            } else if done.at.elapsed() > hub::PAIR_WAIT + std::time::Duration::from_secs(10) {
                *self.pairing.borrow_mut() = Pairing::Failed(format!(
                    "Not paired with {}: it did not press Codes match",
                    done.device
                ));
                *answered = None;
            }
        } else if *self.pairing.borrow() == Pairing::Code {
            // The device stopped (Back, or its two minutes ran out) before an answer here.
            let device = self.shown_device.borrow().clone().unwrap_or_default();
            *self.pairing.borrow_mut() =
                Pairing::Failed(format!("{device} stopped pairing: nothing was saved"));
        }
        self.pairing.borrow().clone()
    }

    /// What the Fleet page shows of this device as a hub.
    pub fn state(&self) -> HubState {
        let pairing_only = HubState {
            pairing: self.pairing.borrow().clone(),
            ..HubState::default()
        };
        if !self.available() {
            return pairing_only;
        }
        let names: Vec<String> = hub::read_peers(&self.dirs)
            .unwrap_or_default()
            .into_iter()
            .map(|peer| peer.device)
            .collect();
        let paired = paired_line(&names);
        let waiting = self.waiting();
        self.shown.set(waiting.as_ref().map(|waiting| waiting.id));
        let pairing = self.pairing_now(waiting.as_ref());
        let share = can_share(self.os).then(|| ShareRow {
            on: self.share,
            version: shareable_version(&self.dirs, self.os),
        });
        let line = match &self.host {
            _ if !self.message.is_empty() => self.message.clone(),
            Some(host) => format!("Hub on at {}; {paired}", listen_line(&host.addresses())),
            None => format!("Hub off; {paired}"),
        };
        HubState {
            available: true,
            line,
            on: self.is_on(),
            role: match (&self.host, waiting) {
                (Some(_), Some(waiting)) => HubRole::Pairing {
                    device: waiting.device,
                    digits: waiting.digits,
                },
                (Some(_), None) => HubRole::Serving,
                (None, _) => HubRole::None,
            },
            pairing,
            share,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acnh_core::platform::Vars;

    fn dirs(root: &std::path::Path) -> AppDirs {
        AppDirs::new(&Vars {
            home: root.to_owned(),
            data: root.join("data"),
            config: root.join("config"),
        })
    }

    #[test]
    fn only_desktops_can_be_hubs_and_serve_their_own_builds() {
        assert_eq!(role_for(Os::Mac), Some(recipe::Hub::Mac));
        assert_eq!(role_for(Os::Linux), Some(recipe::Hub::StrixHalo));
        assert_eq!(role_for(Os::Windows), Some(recipe::Hub::Desktop));
        assert_eq!(role_for(Os::Ios), None);
        assert_eq!(role_for(Os::Android), None);
    }

    #[test]
    fn paired_devices_are_listed_by_name() {
        assert_eq!(paired_line(&[]), "no devices paired yet");
        assert_eq!(
            paired_line(&["deck".into(), "phone".into()]),
            "paired: deck, phone"
        );
    }

    #[test]
    fn a_phone_has_no_hub_row() {
        let root = tempfile::tempdir().unwrap();
        let mut hub = HubController::new(dirs(root.path()), Os::Ios);
        assert!(!hub.available());
        assert_eq!(hub.state(), HubState::default());
        // Pair a device is the device side here: the shell opens the overlay.
        assert!(!hub.pair_a_device());
        assert!(!hub.is_on());
    }

    fn loopback_hub(root: &std::path::Path) -> HubController {
        HubController::with(
            dirs(root),
            Os::Mac,
            Box::new(|| Some("127.0.0.1".parse().unwrap())),
            Box::new(|| None),
            false,
        )
    }

    #[test]
    fn turning_the_hub_on_and_off_shows_no_pairing_until_a_device_asks() {
        let root = tempfile::tempdir().unwrap();
        let mut hub = loopback_hub(root.path());
        assert!(!hub.state().on);
        hub.toggle();
        assert!(hub.is_on());
        let view = hub.state();
        assert_eq!(view.role, HubRole::Serving);
        assert_eq!(view.waiting_line(), "");
        assert!(view.on);
        assert!(view.line.starts_with("Hub on at 127.0.0.1:"));
        // With nobody waiting, the hub button turns it off.
        hub.toggle();
        assert!(!hub.is_on());
        assert_eq!(hub.state().role, HubRole::None);
    }

    /// A device asks the hub to pair and presses Codes match; returns its digits and result.
    fn device_asks(
        hub: &HubController,
        root: &std::path::Path,
        owner: impl FnOnce(&HubState),
    ) -> (String, acnh_core::Result<hub::Peer>) {
        let addr = hub.address().unwrap();
        let client = dirs(&root.join("client"));
        std::thread::scope(|s| {
            let device = s.spawn(move || {
                let mut shown = String::new();
                let result = hub::pair_hub(addr, &client, "deck", "mac", Os::Linux, &mut |d| {
                    shown = d.to_owned();
                    true
                });
                (shown, result)
            });
            let start = std::time::Instant::now();
            let view = loop {
                let view = hub.state();
                if !view.waiting_line().is_empty() || start.elapsed().as_secs() > 10 {
                    break view;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            };
            owner(&view);
            device.join().unwrap()
        })
    }

    #[test]
    fn a_waiting_device_and_its_digits_show_and_it_is_recorded_only_after_codes_match() {
        let root = tempfile::tempdir().unwrap();
        let mut hub = loopback_hub(root.path());
        hub.toggle();
        let peers = dirs(root.path());
        let shown_on_hub = std::cell::RefCell::new(String::new());
        let (digits, result) = device_asks(&hub, root.path(), |view| {
            let line = view.waiting_line();
            assert!(line.starts_with("deck wants to pair: "), "{line}");
            assert_eq!(view.pairing, Pairing::Code);
            *shown_on_hub.borrow_mut() = line;
            // Not recorded while only the device has said yes.
            assert!(hub::read_peers(&peers).unwrap().is_empty());
            assert!(hub.answer(true));
        });
        result.unwrap();
        assert_eq!(digits.len(), 6);
        assert_eq!(
            *shown_on_hub.borrow(),
            format!("deck wants to pair: {digits}")
        );
        assert_eq!(hub::read_peers(&peers).unwrap()[0].device, "deck");
        let view = hub.state();
        assert_eq!(view.waiting_line(), "");
        assert_eq!(view.pairing, Pairing::Paired("deck".into()));
        assert!(hub.is_on(), "Codes match does not turn the hub off");
    }

    #[test]
    fn an_answer_lands_only_on_the_device_whose_digits_the_row_showed() {
        let root = tempfile::tempdir().unwrap();
        let mut hub = loopback_hub(root.path());
        hub.toggle();
        let (_, result) = device_asks(&hub, root.path(), |_| {
            // A device the row has not drawn yet (it came after the last refresh) is not
            // confirmed by an Accept meant for the hub button.
            hub.shown.set(None);
            assert!(!hub.answer(true));
            assert!(hub::read_peers(&dirs(root.path())).unwrap().is_empty());
            hub.state();
            assert!(hub.answer(true));
        });
        result.unwrap();
    }

    #[test]
    fn not_mine_refuses_the_waiting_device_and_records_nothing() {
        let root = tempfile::tempdir().unwrap();
        let mut hub = loopback_hub(root.path());
        hub.toggle();
        let (_, result) = device_asks(&hub, root.path(), |_| assert!(hub.answer(false)));
        assert_eq!(
            hub::pair_failure(&result.unwrap_err()),
            hub::PairFailure::Mismatch
        );
        assert!(hub::read_peers(&dirs(root.path())).unwrap().is_empty());
        assert!(!hub.answer(true), "nobody waits any more");
        assert!(
            matches!(hub.state().pairing, Pairing::Failed(ref why) if why.contains("nothing was saved"))
        );
    }

    #[test]
    fn a_device_off_the_home_network_says_so_instead_of_serving() {
        let root = tempfile::tempdir().unwrap();
        let mut hub = HubController::with(
            dirs(root.path()),
            Os::Linux,
            Box::new(|| None),
            Box::new(|| None),
            false,
        );
        hub.toggle();
        assert!(!hub.is_on());
        assert!(hub.state().line.starts_with("Could not turn the hub on"));
    }

    /// A hub machine with a synthetic installed build and prepared game (no game data): the
    /// player, its bundle record and the prepared folder's marker file.
    fn with_build(root: &std::path::Path, os: Os) -> AppDirs {
        let dirs = dirs(root);
        let install = dirs.install();
        std::fs::create_dir_all(&install).unwrap();
        std::fs::write(install.join("player.bin"), b"synthetic player").unwrap();
        let manifest = bundle::manifest(&install, os, "3.0.2", "synthetic").unwrap();
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(
            dirs.config.join("installed-bundle.txt"),
            bundle::to_text(&manifest),
        )
        .unwrap();
        let prepared = prepare::prepared_folder(os, &dirs);
        std::fs::create_dir_all(prepared.join("analysis")).unwrap();
        std::fs::write(prepared.join("analysis/main.bin"), b"synthetic").unwrap();
        dirs
    }

    fn loopback(dirs: AppDirs, os: Os) -> HubController {
        HubController::with(
            dirs,
            os,
            Box::new(|| Some("127.0.0.1".parse().unwrap())),
            Box::new(|| None),
            false,
        )
    }

    #[test]
    fn pair_a_device_turns_the_hub_on_and_waits_for_a_device() {
        let root = tempfile::tempdir().unwrap();
        let mut hub = loopback_hub(root.path());
        assert!(hub.pair_a_device());
        assert!(hub.is_on());
        let view = hub.state();
        assert_eq!(view.pairing, Pairing::Searching);
        assert_eq!(
            view.pairing.line(),
            "On the other device, choose Pull from a hub"
        );
        // Codes match on the page records the device: "Paired with deck".
        let (_, result) = device_asks(&hub, root.path(), |view| {
            assert_eq!(view.pairing, Pairing::Code);
            assert!(
                matches!(view.role, HubRole::Pairing { ref device, ref digits }
                if device == "deck" && digits.len() == 6)
            );
            assert!(hub.answer(true));
        });
        result.unwrap();
        assert_eq!(hub.state().pairing.line(), "Paired with deck");
        // Pressed again while on, it stays on and waits for the next device.
        assert!(hub.pair_a_device());
        assert!(hub.is_on());
        assert_eq!(hub.state().pairing, Pairing::Searching);
        hub.toggle();
        assert_eq!(hub.state().pairing, Pairing::Idle);
    }

    #[test]
    fn the_overlay_s_pairing_shows_on_the_page() {
        let root = tempfile::tempdir().unwrap();
        let hub = HubController::new(dirs(root.path()), Os::Android);
        hub.paired_with("desktop");
        let state = hub.state();
        assert!(!state.available);
        assert_eq!(state.pairing.line(), "Paired with desktop");
    }

    #[test]
    fn share_this_build_serves_the_prepared_game_and_publishes_the_build() {
        let root = tempfile::tempdir().unwrap();
        let dirs = with_build(root.path(), Os::Linux);
        let mut hub = loopback(dirs.clone(), Os::Linux);
        let share = hub.state().share.unwrap();
        assert!(!share.on, "off by default");
        assert_eq!(share.line(), "Not sharing 3.0.2");
        assert_eq!(hub.prepared_to_serve(), None);
        hub.toggle();
        assert!(hub.is_on());
        let port = hub.address().unwrap().port();

        hub.toggle_share();
        let share = hub.state().share.unwrap();
        assert!(share.on);
        assert_eq!(share.line(), "Sharing 3.0.2 with paired devices");
        let prepared = prepare::prepared_folder(Os::Linux, &dirs);
        assert_eq!(hub.prepared_to_serve(), Some(prepared.clone()));
        assert_eq!(
            hub.host_config(recipe::Hub::StrixHalo, PathBuf::new())
                .prepared,
            Some(prepared)
        );
        // The hub started again, serving it, on the port it had.
        assert!(hub.is_on());
        assert_eq!(hub.address().unwrap().port(), port);
        // The installed build is published once.
        let published: Vec<_> = std::fs::read_dir(HubController::builds_dir(&dirs))
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().join("bundle.txt").is_file())
            .collect();
        assert_eq!(published.len(), 1);
        publish_if_needed(&dirs, Os::Linux, "3.0.2").unwrap();
        assert_eq!(
            std::fs::read_dir(HubController::builds_dir(&dirs))
                .unwrap()
                .count(),
            1
        );

        // Kept in launcher.ini: a new launcher starts sharing.
        let text = std::fs::read_to_string(dirs.config.join("launcher.ini")).unwrap();
        assert!(text.contains("hub_share_prepared = 1"), "{text}");
        assert!(loopback(dirs.clone(), Os::Linux).share);

        hub.toggle_share();
        assert!(!hub.state().share.unwrap().on);
        assert_eq!(hub.prepared_to_serve(), None);
        assert_eq!(
            hub.host_config(recipe::Hub::StrixHalo, PathBuf::new())
                .prepared,
            None
        );
        assert!(!load_share(&dirs));
    }

    /// The bug of #834, end to end: a game `acnh-universal build` made in its old folder
    /// (`<data root>/prepared`) was invisible to Share this build. Moved into the one prepared
    /// folder (as the launcher does at start), it is shared, and a paired Linux PC pulls it.
    #[test]
    fn a_paired_pc_pulls_the_game_build_made_through_share_this_build() {
        let root = tempfile::tempdir().unwrap();
        let dirs = with_build(root.path(), Os::Linux);
        let prepared = prepare::prepared_folder(Os::Linux, &dirs);
        std::fs::write(prepared.join("romfs.pak"), b"synthetic romfs").unwrap();
        std::fs::write(prepared.join("spirv.pak"), b"synthetic spirv").unwrap();
        let old = dirs.data_root().join("prepared");
        std::fs::create_dir_all(dirs.data_root()).unwrap();
        std::fs::rename(&prepared, &old).unwrap();
        assert_eq!(shareable_version(&dirs, Os::Linux), None, "the old folder");

        assert!(prepare::adopt_old_build_folder(Os::Linux, &dirs).unwrap());
        assert_eq!(
            shareable_version(&dirs, Os::Linux).as_deref(),
            Some("3.0.2")
        );
        let mut hub = loopback(dirs.clone(), Os::Linux);
        hub.toggle();
        hub.toggle_share();
        assert!(hub.state().share.unwrap().on);
        assert_eq!(hub.prepared_to_serve(), Some(prepared));
        let addr = hub.address().unwrap();

        let client = dirs_for_client(root.path());
        std::thread::scope(|s| {
            let device = s.spawn(|| {
                hub::pair_hub(addr, &client, "deck", "strix-halo", Os::Linux, &mut |_| {
                    true
                })
            });
            let start = std::time::Instant::now();
            while hub.state().waiting_line().is_empty() && start.elapsed().as_secs() < 10 {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(hub.answer(true));
            device.join().unwrap().unwrap();
        });
        let game = hub::pull_hub_prepared_desktop(
            addr,
            &client,
            "deck",
            "strix-halo",
            Os::Linux,
            u64::MAX,
            &|| false,
        )
        .unwrap();
        assert_eq!(
            std::fs::read(game.join("analysis/main.bin")).unwrap(),
            b"synthetic"
        );
        assert_eq!(
            std::fs::read(game.join("romfs.pak")).unwrap(),
            b"synthetic romfs"
        );
    }

    fn dirs_for_client(root: &std::path::Path) -> AppDirs {
        let client = dirs(&root.join("client"));
        std::fs::create_dir_all(client.install()).unwrap();
        std::fs::create_dir_all(&client.config).unwrap();
        client
    }

    #[test]
    fn nothing_to_share_says_prepare_first_and_a_mac_hub_has_no_share_row() {
        let root = tempfile::tempdir().unwrap();
        let mut hub = loopback(dirs(root.path()), Os::Windows);
        let share = hub.state().share.unwrap();
        assert_eq!(share.line(), "No build to share yet: Prepare first");
        hub.toggle_share();
        assert!(!hub.state().share.unwrap().on);
        assert!(!load_share(&dirs(root.path())));

        let mac = tempfile::tempdir().unwrap();
        let mac_dirs = with_build(mac.path(), Os::Mac);
        save_share(&mac_dirs, true).unwrap();
        let mut hub = loopback(mac_dirs, Os::Mac);
        assert_eq!(hub.state().share, None);
        assert_eq!(hub.prepared_to_serve(), None);
        hub.toggle_share();
        assert!(!can_share(Os::Mac) && can_share(Os::Linux) && can_share(Os::Windows));
    }

    #[test]
    fn the_share_flag_round_trips_through_launcher_ini_and_keeps_other_lines() {
        let root = tempfile::tempdir().unwrap();
        let dirs = dirs(root.path());
        assert!(!load_share(&dirs));
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(
            dirs.config.join("launcher.ini"),
            "# kept
hub_name = desktop
",
        )
        .unwrap();
        save_share(&dirs, true).unwrap();
        assert!(load_share(&dirs));
        let text = std::fs::read_to_string(dirs.config.join("launcher.ini")).unwrap();
        assert!(
            text.contains("# kept") && text.contains("hub_name = desktop"),
            "{text}"
        );
        save_share(&dirs, false).unwrap();
        assert!(!load_share(&dirs));
    }
}
