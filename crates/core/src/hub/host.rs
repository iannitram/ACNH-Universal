//! A running hub: announces itself, answers pairing, bundle, prepared-data and report requests,
//! and shows the owner the device waiting to pair with its six digits, for Codes match or Not
//! mine. Both `hub serve` and the launcher's hub page run it.
use super::*;
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

/// What a hub serves and how it presents itself.
pub struct HostConfig {
    /// The name other devices pair with and pull from.
    pub name: String,
    pub role: crate::recipe::Hub,
    /// Published builds: `<name>/bundle.txt` beside each build's files (`publish_build`).
    pub builds: PathBuf,
    /// Prepared Android data, for the Strix Halo hub only.
    pub prepared: Option<PathBuf>,
    /// Arm pairing. A window that is used up or has expired is armed again.
    pub pair: bool,
    /// Announce on the home network (mDNS). Tests that only use the port turn it off.
    pub announce: bool,
    /// Called once per finished request, for the hub's log.
    pub on_request: Option<RequestHook>,
}

/// Called with each finished request, for the hub's log.
pub type RequestHook = std::sync::Arc<dyn Fn(&RequestRecord) + Send + Sync>;

/// One finished request, as the hub writes it to its log.
pub struct RequestRecord {
    pub addr: Option<SocketAddr>,
    pub device: Option<String>,
    pub op: Option<&'static str>,
    pub bytes_sent: u64,
    pub elapsed: Duration,
    pub result: std::result::Result<(), String>,
}

impl std::fmt::Display for RequestRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let addr = self
            .addr
            .map(|addr| addr.to_string())
            .unwrap_or_else(|| "unknown".into());
        let device = self.device.as_deref().unwrap_or("unknown");
        let op = self.op.unwrap_or("?");
        let bytes = self.bytes_sent;
        match &self.result {
            Ok(()) => write!(
                f,
                "hub: {addr} {device} {op} sent {bytes} bytes in {} s: ok",
                self.elapsed.as_secs()
            ),
            Err(text) => write!(
                f,
                "hub: {addr} {device} {op} sent {bytes} bytes in {} s: failed ({text})",
                self.elapsed.as_secs()
            ),
        }
    }
}

/// What a hub shows its owner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostStatus {
    /// Pairing is armed: a new device can ask to pair.
    pub pairing: bool,
    /// The device waiting for the owner's Codes match or Not mine, with its six digits.
    pub waiting: Option<WaitingDevice>,
    /// Requests answered successfully so far.
    pub served: u32,
    /// The code of the last failed request, if any.
    pub last_error: Option<String>,
}

/// Most connections served at once; the rest are dropped.
const MAX_CONNECTIONS: usize = 32;

struct Shared {
    stop: AtomicBool,
    status: Mutex<HostStatus>,
    pairing: Option<Mutex<PairingSession>>,
}

/// A hub listening on a home-network address. Dropping it stops the hub and its announcement.
pub struct HubHost {
    shared: Arc<Shared>,
    address: SocketAddr,
    addresses: Vec<SocketAddr>,
    thread: Option<JoinHandle<()>>,
}

/// This device's address on the home network, if it has one: the local address of the route to
/// a private address (nothing is sent). `None` when it is not on a home network.
pub fn local_home_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(10, 255, 255, 255), 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (is_home_network(ip) && !ip.is_loopback()).then_some(ip)
}

/// This device's address on the owner's tailnet, if it has one: the local address of the route to
/// the tailnet's own service address (nothing is sent). Accepted only when it is in the tailnet's
/// 100.64.0.0/10 range and differs from the home-network address.
pub fn local_tailnet_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket
        .connect((Ipv4Addr::new(100, 100, 100, 100), 9))
        .ok()?;
    let ip = socket.local_addr().ok()?.ip();
    let IpAddr::V4(addr) = ip else {
        return None;
    };
    let octets = addr.octets();
    let in_range = octets[0] == 100 && octets[1] & 0xc0 == 0x40;
    (in_range && Some(ip) != local_home_address()).then_some(ip)
}

/// The addresses a hub should listen on: the home-network ones among `lan` and `tailnet`, LAN
/// first, with duplicates removed. Loopback, unspecified and public addresses are dropped.
pub fn pick_listen_addresses(lan: Option<IpAddr>, tailnet: Option<IpAddr>) -> Vec<IpAddr> {
    let usable =
        |addr: &IpAddr| is_home_network(*addr) && !addr.is_loopback() && !addr.is_unspecified();
    let mut addresses = Vec::new();
    for addr in lan.into_iter().chain(tailnet) {
        if usable(&addr) && !addresses.contains(&addr) {
            addresses.push(addr);
        }
    }
    addresses
}

impl HubHost {
    /// Starts serving on `listeners`, each bound to a home-network address.
    pub fn start(
        dirs: AppDirs,
        listeners: Vec<TcpListener>,
        config: HostConfig,
    ) -> Result<HubHost> {
        if listeners.is_empty() {
            return Err(hub_error("a hub needs at least one listener"));
        }
        let mut addresses = Vec::with_capacity(listeners.len());
        for listener in &listeners {
            let address = listener.local_addr()?;
            check_home(address.ip())?;
            listener.set_nonblocking(true)?;
            addresses.push(address);
        }
        let address = addresses[0];
        if config.prepared.is_some() && config.role == crate::recipe::Hub::Mac {
            return Err(hub_error(
                "prepared data requires the Strix Halo or desktop hub",
            ));
        }
        let announcement = if config.announce {
            let hostname = format!("{}.local.", config.name);
            // mDNS multicast stays on the LAN; a tailnet listener is only named in the TXT.
            Some(announce(
                &config.name,
                &hostname,
                config.role,
                &[address.ip()],
                address.port(),
                addresses.get(1).copied(),
            )?)
        } else {
            None
        };
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            status: Mutex::new(HostStatus::default()),
            pairing: config.pair.then(|| Mutex::new(PairingSession::new())),
        });
        let worker = Arc::clone(&shared);
        let thread = std::thread::spawn(move || {
            let _announcement = announcement;
            // One short-lived thread per connection, so a slow peer holds only its own socket.
            // The cap keeps a flood of silent connections from exhausting threads.
            let active = AtomicUsize::new(0);
            std::thread::scope(|scope| {
                while !worker.stop.load(Ordering::Relaxed) {
                    if let Some(pairing) = &worker.pairing {
                        let mut session = pairing.lock().unwrap_or_else(|e| e.into_inner());
                        if !session.is_open() {
                            *session = PairingSession::new();
                        }
                    }
                    let mut idle = true;
                    for listener in &listeners {
                        let stream = match listener.accept() {
                            Ok((stream, _)) => stream,
                            Err(_) => continue,
                        };
                        idle = false;
                        // A stream accepted from a non-blocking listener may start non-blocking.
                        if stream.set_nonblocking(false).is_err() {
                            continue;
                        }
                        if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                            active.fetch_sub(1, Ordering::SeqCst);
                            continue;
                        }
                        let (dirs, config, worker, active) = (&dirs, &config, &worker, &active);
                        let pairing = worker.pairing.as_ref();
                        scope.spawn(move || {
                            let addr = stream.peer_addr().ok();
                            if let Ok(mut transport) = TcpTransport::from_stream(stream) {
                                let started = Instant::now();
                                let (learned, result) = super::service::serve_request_reported(
                                    &mut transport,
                                    dirs,
                                    &config.builds,
                                    config.prepared.as_deref(),
                                    crate::recipe::serves(config.role),
                                    pairing,
                                );
                                let elapsed = started.elapsed();
                                let bytes_sent = transport.bytes_written();
                                if let Ok(mut status) = worker.status.lock() {
                                    match &result {
                                        Ok(()) => status.served += 1,
                                        Err(error) => {
                                            status.last_error = Some(error.code().to_owned())
                                        }
                                    }
                                }
                                if let Some(on_request) = &config.on_request {
                                    let (device, op) = match learned {
                                        Some((op, device)) => (Some(device), Some(op)),
                                        None => (None, None),
                                    };
                                    let result = result
                                        .map_err(|error| format!("{}: {error}", error.code()));
                                    on_request(&RequestRecord {
                                        addr,
                                        device,
                                        op,
                                        bytes_sent,
                                        elapsed,
                                        result,
                                    });
                                }
                            }
                            active.fetch_sub(1, Ordering::SeqCst);
                        });
                    }
                    if idle {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            });
        });
        Ok(HubHost {
            shared,
            address,
            addresses,
            thread: Some(thread),
        })
    }

    /// The first (LAN) address the hub listens on.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Every address the hub listens on, LAN first.
    pub fn addresses(&self) -> Vec<SocketAddr> {
        self.addresses.clone()
    }

    /// The waiting device and counts to show the owner.
    pub fn status(&self) -> HostStatus {
        let mut status = self
            .shared
            .status
            .lock()
            .map(|status| status.clone())
            .unwrap_or_default();
        if let Some(pairing) = &self.shared.pairing {
            status.pairing = true;
            status.waiting = pairing.lock().unwrap_or_else(|e| e.into_inner()).waiting();
        }
        status
    }

    /// The owner's answer for the waiting device `id`: Codes match (`true`) or Not mine
    /// (`false`). False when that device no longer waits.
    pub fn answer_pairing(&self, id: u64, accept: bool) -> bool {
        self.shared.pairing.as_ref().is_some_and(|pairing| {
            pairing
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .answer(id, accept)
        })
    }

    /// Waits up to `timeout` for a device to wait for the owner's answer.
    pub fn wait_for_pairing(&self, timeout: Duration) -> Option<WaitingDevice> {
        let start = Instant::now();
        loop {
            if let Some(waiting) = self.status().waiting {
                return Some(waiting);
            }
            if start.elapsed() >= timeout {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Stops the hub and waits for it to finish the request it is on.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for HubHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn lan_only() {
        assert_eq!(
            pick_listen_addresses(Some(ip("192.168.1.20")), None),
            [ip("192.168.1.20")]
        );
    }

    #[test]
    fn lan_and_tailnet_keep_the_lan_first() {
        assert_eq!(
            pick_listen_addresses(Some(ip("192.168.1.20")), Some(ip("100.101.102.103"))),
            [ip("192.168.1.20"), ip("100.101.102.103")]
        );
    }

    #[test]
    fn tailnet_only() {
        assert_eq!(
            pick_listen_addresses(None, Some(ip("100.101.102.103"))),
            [ip("100.101.102.103")]
        );
    }

    #[test]
    fn public_addresses_are_refused() {
        assert!(pick_listen_addresses(Some(ip("8.8.8.8")), None).is_empty());
        assert!(pick_listen_addresses(None, Some(ip("2001:4860::1"))).is_empty());
        assert!(
            pick_listen_addresses(Some(ip("192.168.1.20")), Some(ip("8.8.8.8")))
                == [ip("192.168.1.20")]
        );
    }

    #[test]
    fn loopback_and_unspecified_are_refused() {
        for address in ["127.0.0.1", "::1", "0.0.0.0", "::"] {
            let address = ip(address);
            assert!(pick_listen_addresses(Some(address), None).is_empty());
            assert!(pick_listen_addresses(None, Some(address)).is_empty());
        }
    }

    #[test]
    fn duplicates_are_removed() {
        let lan = ip("192.168.1.20");
        assert_eq!(pick_listen_addresses(Some(lan), Some(lan)), [lan]);
        let tailnet = ip("100.101.102.103");
        assert_eq!(
            pick_listen_addresses(Some(lan), Some(tailnet)),
            [lan, tailnet]
        );
    }

    #[test]
    fn a_request_record_is_one_line_with_its_result() {
        let addr: SocketAddr = "100.87.92.92:51234".parse().unwrap();
        let ok = RequestRecord {
            addr: Some(addr),
            device: Some("amd-handheld".into()),
            op: Some("prepared"),
            bytes_sent: 10431 * 1024 * 1024,
            elapsed: Duration::from_secs(554),
            result: Ok(()),
        };
        assert_eq!(
            ok.to_string(),
            "hub: 100.87.92.92:51234 amd-handheld prepared sent 10937696256 bytes in 554 s: ok"
        );
        let failed = RequestRecord {
            addr: Some(addr),
            device: Some("amd-handheld".into()),
            op: Some("prepared"),
            bytes_sent: 741 * 1024 * 1024,
            elapsed: Duration::from_secs(907),
            result: Err("io-timeout: read timed out".into()),
        };
        assert_eq!(
            failed.to_string(),
            "hub: 100.87.92.92:51234 amd-handheld prepared sent 776994816 bytes in 907 s: \
             failed (io-timeout: read timed out)"
        );
        let unknown = RequestRecord {
            addr: None,
            device: None,
            op: None,
            bytes_sent: 0,
            elapsed: Duration::ZERO,
            result: Ok(()),
        };
        assert_eq!(
            unknown.to_string(),
            "hub: unknown unknown ? sent 0 bytes in 0 s: ok"
        );
    }
}
