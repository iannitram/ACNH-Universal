//! The launcher as a build hub: the Fleet page's hub row turns it on and off, shows a device
//! that asks to pair with the six digits both screens show (Codes match or Not mine, #822),
//! and who is paired, by name.

use acnh_core::fsutil::append_line_rotating;
use acnh_core::hub::{self, HostConfig, HubHost};
use acnh_core::platform::{AppDirs, Os};
use acnh_core::recipe;
use std::net::{IpAddr, SocketAddr, TcpListener};

/// #605's newest-five rule: rotate `hub.log` at 1 MiB, keeping the current file and four older.
const HUB_LOG_MAX_BYTES: u64 = 1024 * 1024;
const HUB_LOG_KEEP: usize = 5;

/// What the hub row of the Fleet page shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HubView {
    /// This machine can be a hub (a desktop; not a phone or tablet).
    pub available: bool,
    /// One line: whether the hub is on, and the paired devices by name.
    pub line: String,
    /// "<device> wants to pair: <digits>" while a device waits for Codes match or Not mine;
    /// empty otherwise.
    pub pairing: String,
    /// The label of the button that turns the hub on or off.
    pub button: String,
}

/// The hub this launcher can be, if any: the machine class decides which builds it serves.
pub fn role_for(os: Os) -> Option<recipe::Hub> {
    match os {
        Os::Linux | Os::Windows | Os::Mac => Some(recipe::hub_for(os)),
        Os::Ios | Os::Android => None,
    }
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

pub struct HubController {
    dirs: AppDirs,
    os: Os,
    address: Box<dyn Fn() -> Option<IpAddr>>,
    tailnet: Box<dyn Fn() -> Option<IpAddr>>,
    announce: bool,
    host: Option<HubHost>,
    message: String,
    /// The waiting attempt whose digits the hub row last showed: Codes match and Not mine
    /// answer only that one, never a device that arrived after the row was drawn.
    shown: std::cell::Cell<Option<u64>>,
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
        Self {
            dirs,
            os,
            address,
            tailnet,
            announce,
            host: None,
            message: String::new(),
            shown: std::cell::Cell::new(None),
        }
    }

    /// Where finished builds are published for this hub to serve.
    pub fn builds_dir(dirs: &AppDirs) -> std::path::PathBuf {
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
        match (&self.host, self.waiting()) {
            (Some(host), Some(waiting)) if self.shown.get() == Some(waiting.id) => {
                host.answer_pairing(waiting.id, accept)
            }
            _ => false,
        }
    }

    /// Accept on the Fleet page: Codes match while a device waits, else the hub on or off.
    pub fn accept(&mut self) {
        if !self.answer(true) {
            self.toggle();
        }
    }

    /// Turns the hub on (announces, serves, arms pairing) or off.
    pub fn toggle(&mut self) {
        self.message.clear();
        if self.host.take().is_some() {
            return;
        }
        if let Err(error) = self.start() {
            self.message = format!("Could not turn the hub on ({})", error.code());
        }
    }

    fn start(&mut self) -> acnh_core::Result<()> {
        let role = role_for(self.os)
            .ok_or_else(|| acnh_core::Error::Hub("this device cannot be a hub".into()))?;
        let ip = (self.address)()
            .ok_or_else(|| acnh_core::Error::Hub("this device is not on a home network".into()))?;
        let builds = Self::builds_dir(&self.dirs);
        std::fs::create_dir_all(&builds)?;
        // A free port on the home address; the announcement tells other devices which.
        let lan = TcpListener::bind((ip, 0))?;
        let port = lan.local_addr()?.port();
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
        self.host = Some(HubHost::start(
            self.dirs.clone(),
            listeners,
            HostConfig {
                name: role.key().to_owned(),
                role,
                builds,
                prepared: None,
                pair: true,
                announce: self.announce,
                on_request: Some(on_request),
            },
        )?);
        Ok(())
    }

    pub fn view(&self) -> HubView {
        if !self.available() {
            return HubView::default();
        }
        let names: Vec<String> = hub::read_peers(&self.dirs)
            .unwrap_or_default()
            .into_iter()
            .map(|peer| peer.device)
            .collect();
        let paired = paired_line(&names);
        let waiting = self.waiting();
        self.shown.set(waiting.as_ref().map(|waiting| waiting.id));
        match &self.host {
            Some(host) => HubView {
                available: true,
                line: format!("Hub on at {}; {paired}", listen_line(&host.addresses())),
                pairing: waiting
                    .map(|waiting| format!("{} wants to pair: {}", waiting.device, waiting.digits))
                    .unwrap_or_default(),
                button: "Turn hub off".into(),
            },
            None => HubView {
                available: true,
                line: if self.message.is_empty() {
                    format!("Hub off; {paired}")
                } else {
                    self.message.clone()
                },
                pairing: String::new(),
                button: "Turn hub on".into(),
            },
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
        let hub = HubController::new(dirs(root.path()), Os::Ios);
        assert!(!hub.available());
        assert_eq!(hub.view(), HubView::default());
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
        assert_eq!(hub.view().button, "Turn hub on");
        hub.toggle();
        assert!(hub.is_on());
        let view = hub.view();
        assert_eq!(view.pairing, "");
        assert_eq!(view.button, "Turn hub off");
        assert!(view.line.starts_with("Hub on at 127.0.0.1:"));
        // With nobody waiting, Accept still turns the hub off.
        hub.accept();
        assert!(!hub.is_on());
        assert_eq!(hub.view().pairing, "");
    }

    /// A device asks the hub to pair and presses Codes match; returns its digits and result.
    fn device_asks(
        hub: &HubController,
        root: &std::path::Path,
        owner: impl FnOnce(&HubView),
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
                let view = hub.view();
                if !view.pairing.is_empty() || start.elapsed().as_secs() > 10 {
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
            assert!(
                view.pairing.starts_with("deck wants to pair: "),
                "{}",
                view.pairing
            );
            *shown_on_hub.borrow_mut() = view.pairing.clone();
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
        assert_eq!(hub.view().pairing, "");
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
            hub.view();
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
        assert!(hub.view().line.starts_with("Could not turn the hub on"));
    }
}
