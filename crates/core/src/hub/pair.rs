//! Pairing by numeric comparison (#822): both screens show the same six digits and the person
//! presses Accept on each when they match. Nothing is typed.
//!
//! The exchange, version 2 (one TCP connection after the `Pair` route; the hub answers first):
//!
//! 1. hub -> device: `ACNHPAR` 2, a status byte, and when the status is open the commitment
//!    `SHA-256(label || hub_key || hub_nonce)`.
//! 2. device -> hub: `ACNHPAR` 2, `device_key`, `device_nonce`.
//! 3. hub -> device: `hub_key`, `hub_nonce` (the opening; the device checks the commitment).
//! 4. Both derive the six digits from a hash of the whole transcript, and the session keys from
//!    the X25519 secret and the transcript (HKDF-SHA256).
//! 5. device -> hub: Accept (a MAC under the session key) or Reject.
//! 6. hub -> device: after its own owner's Accept and the device's Accept, a MAC'd answer;
//!    otherwise a refusal. The hub records the device only then, and the device records the hub
//!    only after checking that answer.
//!
//! The hub commits to its key before it sees the device's, so a man in the middle cannot try
//! keys until the two screens' digits agree: it gets one guess in a million per attempt, and
//! every attempt needs a person's Accept on both screens.

use super::*;
use curve25519_dalek::montgomery::MontgomeryPoint;
use hkdf::Hkdf;

/// Refused or failed waiting attempts that close pairing on a hub until it is armed again.
pub const MAX_FAILED_ATTEMPTS: u32 = 3;
/// How long pairing stays open on a hub after it is armed. A hub re-arms by itself.
pub const CODE_LIFETIME: Duration = Duration::from_secs(5 * 60);
/// How long one attempt may wait for both Accepts after the digits are shown.
pub const PAIR_WAIT: Duration = Duration::from_secs(2 * 60);

const MAGIC: &[u8; 7] = b"ACNHPAR";
/// The exchange this build speaks. A peer on another one gets [`UPDATE`].
pub const PAIR_VERSION: u8 = 2;

const OPEN: u8 = 0;
const BUSY_STATUS: u8 = 1;
const CLOSED_STATUS: u8 = 2;
const ACCEPT: u8 = 1;
const ANSWER_LEN: usize = 33;
/// How often a waiting attempt looks at the other side and the owner's answer.
const POLL: Duration = Duration::from_millis(50);

/// What [`pair_device_in`] and [`pair_hub_in`] bind their transcript to.
pub const PAIR_CONTEXT: &[u8] = b"acnh-universal/hub/pair/v2";

/// The codes on the two screens differed, a person pressed Reject, or the exchange was tampered
/// with. Nothing was recorded.
pub const MISMATCH: &str = "the codes did not match, or pairing was turned down";
/// Both Accepts did not come within [`PAIR_WAIT`]. Nothing was recorded.
pub const TIMED_OUT: &str = "pairing timed out: start pairing again";
/// The hub already shows another device's digits.
pub const BUSY: &str = "the hub is pairing another device: try again in a moment";
/// The hub is not pairing (turned off, used up or expired).
pub const CLOSED: &str = "pairing is not open on the hub: turn the hub on again";
/// The other side runs another version of the exchange.
pub const UPDATE: &str =
    "Update this device to pair: the hub and this device use different pairing versions";
/// This side stopped the attempt (Back) before it finished.
pub const CANCELLED: &str = "pairing was cancelled";

const SPENT: &str = "pairing is used up: start pairing again";
const EXPIRED: &str = "pairing has expired: start pairing again";

/// Why a pairing attempt ended without a peer, for the faces to pick their words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairFailure {
    Mismatch,
    Expired,
    Busy,
    Closed,
    Update,
    Cancelled,
    /// The network or the files: the message says which.
    Other,
}

/// Which [`PairFailure`] an error from a pairing call is.
pub fn pair_failure(error: &Error) -> PairFailure {
    match error {
        Error::Hub(text) => match text.as_str() {
            MISMATCH => PairFailure::Mismatch,
            TIMED_OUT => PairFailure::Expired,
            BUSY => PairFailure::Busy,
            CLOSED | SPENT | EXPIRED => PairFailure::Closed,
            UPDATE => PairFailure::Update,
            CANCELLED => PairFailure::Cancelled,
            _ => PairFailure::Other,
        },
        _ => PairFailure::Other,
    }
}

fn fail(text: &str) -> Error {
    Error::Hub(text.into())
}

/// The time source a pairing session reads. Tests inject their own; production uses `SystemClock`.
pub trait Clock: Send {
    fn now(&self) -> Instant;
}

/// The real clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// A device waiting on the hub for its owner's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingDevice {
    /// Which attempt this is; an answer names it, so it never lands on a later one.
    pub id: u64,
    /// The name the device gave.
    pub device: String,
    /// The six digits both screens show (leading zeros kept).
    pub digits: String,
}

struct Attempt {
    id: u64,
    device: String,
    digits: String,
    shown: Option<Instant>,
    answer: Option<bool>,
}

/// A hub's pairing window: open for [`CODE_LIFETIME`] after it is armed, closed by a success or
/// by [`MAX_FAILED_ATTEMPTS`] failed waiting attempts, and holding at most one waiting attempt.
/// Nothing here is saved, because a restart arms a new window.
pub struct PairingSession<C: Clock = SystemClock> {
    made: Instant,
    clock: C,
    failures: u32,
    spent: bool,
    next_id: u64,
    attempt: Option<Attempt>,
}

impl PairingSession<SystemClock> {
    /// A window timed by the system clock, open from now.
    pub fn new() -> Self {
        Self::with_clock(SystemClock)
    }
}

impl Default for PairingSession<SystemClock> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: Clock> PairingSession<C> {
    /// A window timed by `clock`, open from now.
    pub fn with_clock(clock: C) -> Self {
        let made = clock.now();
        Self {
            made,
            clock,
            failures: 0,
            spent: false,
            next_id: 1,
            attempt: None,
        }
    }

    /// True while a device can still pair, or one is still waiting.
    pub fn is_open(&self) -> bool {
        self.attempt.is_some() || (!self.spent && !self.expired())
    }

    fn expired(&self) -> bool {
        self.clock.now().saturating_duration_since(self.made) >= CODE_LIFETIME
    }

    /// The device whose digits the hub shows now, if one waits.
    pub fn waiting(&self) -> Option<WaitingDevice> {
        self.attempt
            .as_ref()
            .filter(|attempt| attempt.shown.is_some() && attempt.answer.is_none())
            .map(|attempt| WaitingDevice {
                id: attempt.id,
                device: attempt.device.clone(),
                digits: attempt.digits.clone(),
            })
    }

    /// The owner's answer for the waiting device `id`: Codes match (`true`) or Not mine
    /// (`false`). False when no such device waits any more.
    pub fn answer(&mut self, id: u64, accept: bool) -> bool {
        match self.attempt.as_mut() {
            Some(attempt) if attempt.id == id && attempt.shown.is_some() => {
                attempt.answer.get_or_insert(accept);
                true
            }
            _ => false,
        }
    }

    // Takes the one attempt slot before any key moves.
    fn reserve(&mut self, device: &str) -> std::result::Result<u64, u8> {
        if self.attempt.is_some() {
            return Err(BUSY_STATUS);
        }
        if self.spent || self.expired() {
            return Err(CLOSED_STATUS);
        }
        let id = self.next_id;
        self.next_id += 1;
        self.attempt = Some(Attempt {
            id,
            device: device.into(),
            digits: String::new(),
            shown: None,
            answer: None,
        });
        Ok(id)
    }

    fn show(&mut self, id: u64, digits: &str) -> Instant {
        let now = self.clock.now();
        if let Some(attempt) = self.attempt.as_mut().filter(|a| a.id == id) {
            attempt.digits = digits.into();
            attempt.shown = Some(now);
        }
        now
    }

    fn state(&self, id: u64) -> (Option<bool>, Instant) {
        let answer = self
            .attempt
            .as_ref()
            .filter(|attempt| attempt.id == id)
            .and_then(|attempt| attempt.answer);
        (answer, self.clock.now())
    }

    // Ends the attempt: a success spends the window, every failure counts.
    fn finish<T>(&mut self, id: u64, result: &Result<T>) {
        if self.attempt.as_ref().is_some_and(|a| a.id == id) {
            self.attempt = None;
        }
        if result.is_ok() {
            self.spent = true;
            return;
        }
        self.failures += 1;
        if self.failures >= MAX_FAILED_ATTEMPTS {
            self.spent = true;
        }
    }
}

fn random32() -> Result<[u8; 32]> {
    Key::try_generate()
        .map(Into::into)
        .map_err(|_| hub_error("could not start pairing"))
}

fn commitment(key: &[u8; 32], nonce: &[u8; 32]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"acnh-universal/hub/pair/v2/commit");
    hash.update(key);
    hash.update(nonce);
    hash.finalize().into()
}

/// What both sides derive from one exchange.
struct Derived {
    digits: String,
    peer_key: [u8; 32],
    confirm_key: [u8; 32],
    transcript: [u8; 32],
}

fn derive_pairing(
    context: &[u8],
    commit: &[u8; 32],
    device: (&[u8; 32], &[u8; 32]),
    hub: (&[u8; 32], &[u8; 32]),
    shared: &MontgomeryPoint,
) -> Result<Derived> {
    // A low-order public key gives an all-zero secret: never a key anyone should trust.
    if shared.to_bytes() == [0; 32] {
        return Err(fail(MISMATCH));
    }
    let mut hash = Sha256::new();
    hash.update(b"acnh-universal/hub/pair/v2/transcript");
    hash.update((context.len() as u32).to_be_bytes());
    hash.update(context);
    hash.update(commit);
    hash.update(device.0);
    hash.update(device.1);
    hash.update(hub.0);
    hash.update(hub.1);
    let transcript: [u8; 32] = hash.finalize().into();
    let mut digits = Sha256::new();
    digits.update(b"acnh-universal/hub/pair/v2/digits");
    digits.update(transcript);
    let digits = digits.finalize();
    let [d0, d1, d2, d3, d4, d5, d6, d7, ..] = <[u8; 32]>::from(digits);
    let value = u64::from_be_bytes([d0, d1, d2, d3, d4, d5, d6, d7]);
    let keys = Hkdf::<Sha256>::new(Some(&transcript), shared.as_bytes());
    let mut peer_key = [0; 32];
    let mut confirm_key = [0; 32];
    keys.expand(b"acnh-universal/hub/pair/v2/peer-key", &mut peer_key)
        .and_then(|()| keys.expand(b"acnh-universal/hub/pair/v2/confirm-key", &mut confirm_key))
        .map_err(|_| hub_error("could not derive the pairing key"))?;
    Ok(Derived {
        digits: format!("{:06}", value % 1_000_000),
        peer_key,
        confirm_key,
        transcript,
    })
}

impl Derived {
    fn mac(&self, label: &[u8]) -> Hmac<Sha256> {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&self.confirm_key)
            .expect("HMAC accepts any key length");
        mac.update(b"acnh-universal/hub/pair/v2/");
        mac.update(label);
        mac.update(&self.transcript);
        mac
    }

    fn accept(&self, label: &[u8]) -> [u8; ANSWER_LEN] {
        let mut answer = [0; ANSWER_LEN];
        answer[0] = ACCEPT;
        answer[1..].copy_from_slice(&self.mac(label).finalize().into_bytes());
        answer
    }

    fn accepted(&self, label: &[u8], answer: &[u8; ANSWER_LEN]) -> bool {
        answer[0] == ACCEPT && self.mac(label).verify_slice(&answer[1..]).is_ok()
    }
}

fn read_version(t: &mut dyn Transport) -> Result<()> {
    let mut version = [0; 8];
    t.read_exact(&mut version)
        .map_err(|_| hub_error("the other device closed the connection before pairing"))?;
    if &version[..7] != MAGIC || version[7] != PAIR_VERSION {
        return Err(fail(UPDATE));
    }
    Ok(())
}

fn write_version(t: &mut dyn Transport) -> Result<()> {
    t.write_all(MAGIC)?;
    t.write_all(&[PAIR_VERSION])?;
    Ok(())
}

/// Reads `buf` whole while `stop` may end the wait: `stop` is asked between short reads and
/// its error ends the read. Bytes already read are kept across the short reads.
fn read_waiting(
    t: &mut dyn Transport,
    buf: &mut [u8],
    filled: &mut usize,
    stop: &mut dyn FnMut() -> Option<Error>,
) -> Result<bool> {
    t.set_read_timeout(Some(POLL))?;
    while *filled < buf.len() {
        if let Some(error) = stop() {
            return Err(error);
        }
        match t.read(&mut buf[*filled..]) {
            Ok(0) => return Ok(false),
            Ok(read) => *filled += read,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(true)
}

fn remember(dirs: &AppDirs, device: &str, key: &[u8; 32]) -> Result<Peer> {
    let peer = Peer {
        device: device.into(),
        key_hex: key.iter().map(|b| format!("{b:02x}")).collect(),
    };
    let _guard = PEERS_LOCK
        .lock()
        .map_err(|_| Error::Hub("peers file is busy".into()))?;
    let mut peers = read_peers(dirs)?;
    peers.retain(|old| old.device != device);
    peers.push(peer.clone());
    write_peers(dirs, &peers)?;
    Ok(peer)
}

/// The device's side of one attempt, after the keys moved: show [`DeviceAttempt::digits`], then
/// [`DeviceAttempt::finish`] with the person's answer.
pub struct DeviceAttempt<C: Clock = SystemClock> {
    derived: Derived,
    shown: Instant,
    clock: C,
}

impl DeviceAttempt<SystemClock> {
    /// Runs the key exchange as the device over `t` (already routed to the hub's pairing).
    pub fn begin(t: &mut dyn Transport) -> Result<Self> {
        Self::begin_with(t, PAIR_CONTEXT, SystemClock)
    }
}

impl<C: Clock> DeviceAttempt<C> {
    /// Like [`DeviceAttempt::begin`], bound to `context` and timed by `clock`.
    pub fn begin_with(t: &mut dyn Transport, context: &[u8], clock: C) -> Result<Self> {
        read_version(t)?;
        let mut status = [0; 1];
        t.read_exact(&mut status)?;
        match status[0] {
            OPEN => {}
            BUSY_STATUS => return Err(fail(BUSY)),
            CLOSED_STATUS => return Err(fail(CLOSED)),
            _ => return Err(fail(UPDATE)),
        }
        let mut commit = [0; 32];
        t.read_exact(&mut commit)?;
        let secret = random32()?;
        let key = MontgomeryPoint::mul_base_clamped(secret).to_bytes();
        let nonce = random32()?;
        write_version(t)?;
        t.write_all(&key)?;
        t.write_all(&nonce)?;
        t.flush()?;
        let mut opening = [0; 64];
        t.read_exact(&mut opening)?;
        let (mut hub_key, mut hub_nonce) = ([0u8; 32], [0u8; 32]);
        hub_key.copy_from_slice(&opening[..32]);
        hub_nonce.copy_from_slice(&opening[32..]);
        let shared = MontgomeryPoint(hub_key).mul_clamped(secret);
        // The hub chose its key before it saw ours; a different opening is a man in the middle.
        let derived = if commitment(&hub_key, &hub_nonce) == commit {
            derive_pairing(
                context,
                &commit,
                (&key, &nonce),
                (&hub_key, &hub_nonce),
                &shared,
            )
        } else {
            Err(fail(MISMATCH))
        };
        let derived = match derived {
            Ok(derived) => derived,
            Err(error) => {
                // Tell the hub at once, so it stops showing digits nobody will confirm.
                let _ = t.write_all(&[0; ANSWER_LEN]).and_then(|()| t.flush());
                return Err(error);
            }
        };
        let shown = clock.now();
        Ok(Self {
            derived,
            shown,
            clock,
        })
    }

    /// The six digits to show ("Check that the hub shows ...").
    pub fn digits(&self) -> &str {
        &self.derived.digits
    }

    /// Sends the person's answer and, on Accept, waits for the hub's. The hub is recorded as
    /// `hub_name` in `dirs` only after its MAC'd answer checks out. `cancel` ends the wait
    /// (Back) without recording anything.
    pub fn finish(
        self,
        t: &mut dyn Transport,
        accept: bool,
        hub_name: &str,
        dirs: &AppDirs,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Peer> {
        let deadline = self.shown + PAIR_WAIT;
        if !accept || cancel() {
            let _ = t.write_all(&[0; ANSWER_LEN]).and_then(|()| t.flush());
            return Err(fail(CANCELLED));
        }
        if self.clock.now() >= deadline {
            let _ = t.write_all(&[0; ANSWER_LEN]).and_then(|()| t.flush());
            return Err(fail(TIMED_OUT));
        }
        // The hub may have refused already and closed; its answer still says so.
        let _ = t
            .write_all(&self.derived.accept(b"device-accept"))
            .and_then(|()| t.flush());
        let mut answer = [0; ANSWER_LEN];
        let mut filled = 0;
        let clock = &self.clock;
        let complete = read_waiting(t, &mut answer, &mut filled, &mut || {
            if cancel() {
                Some(fail(CANCELLED))
            } else if clock.now() >= deadline {
                Some(fail(TIMED_OUT))
            } else {
                None
            }
        })?;
        if !complete || !self.derived.accepted(b"hub-accept", &answer) {
            return Err(fail(MISMATCH));
        }
        remember(dirs, hub_name, &self.derived.peer_key)
    }
}

/// Pairs as the device over `t`: `confirm` is shown the digits and returns the person's answer
/// (Codes match or not). The hub is recorded as `hub_name` in `dirs`.
pub fn pair_device_in(
    t: &mut dyn Transport,
    hub_name: &str,
    dirs: &AppDirs,
    confirm: &mut dyn FnMut(&str) -> bool,
) -> Result<Peer> {
    let attempt = DeviceAttempt::begin(t)?;
    let accept = confirm(attempt.digits());
    attempt.finish(t, accept, hub_name, dirs, &|| false)
}

/// Pairs as the hub over `t` with the device that calls itself `device`: the digits wait in
/// `pairing` ([`PairingSession::waiting`]) for the owner's [`PairingSession::answer`]. The device
/// is recorded only after that Accept and the device's own.
pub fn pair_hub_in<C: Clock>(
    t: &mut dyn Transport,
    pairing: &Mutex<PairingSession<C>>,
    device: &str,
    dirs: &AppDirs,
) -> Result<Peer> {
    hub_side(t, Some(pairing), device, dirs, PAIR_CONTEXT)
}

pub(super) fn hub_side<C: Clock>(
    t: &mut dyn Transport,
    pairing: Option<&Mutex<PairingSession<C>>>,
    device: &str,
    dirs: &AppDirs,
    context: &[u8],
) -> Result<Peer> {
    let lock = || pairing.map(|p| p.lock().unwrap_or_else(|e| e.into_inner()));
    let reserved = match lock() {
        Some(mut session) => session.reserve(device),
        None => Err(CLOSED_STATUS),
    };
    let id = match reserved {
        Ok(id) => id,
        Err(status) => {
            write_version(t)?;
            t.write_all(&[status])?;
            t.flush()?;
            return Err(fail(if status == BUSY_STATUS { BUSY } else { CLOSED }));
        }
    };
    let result = hub_exchange(t, &lock, id, device, dirs, context);
    if let Some(mut session) = lock() {
        session.finish(id, &result);
    }
    result
}

fn hub_exchange<'a, C: Clock + 'a>(
    t: &mut dyn Transport,
    lock: &dyn Fn() -> Option<std::sync::MutexGuard<'a, PairingSession<C>>>,
    id: u64,
    device: &str,
    dirs: &AppDirs,
    context: &[u8],
) -> Result<Peer> {
    let secret = random32()?;
    let key = MontgomeryPoint::mul_base_clamped(secret).to_bytes();
    let nonce = random32()?;
    let commit = commitment(&key, &nonce);
    write_version(t)?;
    t.write_all(&[OPEN])?;
    t.write_all(&commit)?;
    t.flush()?;
    read_version(t)?;
    let mut offer = [0; 64];
    t.read_exact(&mut offer)?;
    let (mut device_key, mut device_nonce) = ([0u8; 32], [0u8; 32]);
    device_key.copy_from_slice(&offer[..32]);
    device_nonce.copy_from_slice(&offer[32..]);
    t.write_all(&key)?;
    t.write_all(&nonce)?;
    t.flush()?;
    let shared = MontgomeryPoint(device_key).mul_clamped(secret);
    let derived = derive_pairing(
        context,
        &commit,
        (&device_key, &device_nonce),
        (&key, &nonce),
        &shared,
    )?;
    let shown = match lock() {
        Some(mut session) => session.show(id, &derived.digits),
        None => return Err(fail(CLOSED)),
    };
    let deadline = shown + PAIR_WAIT;
    let refuse = |t: &mut dyn Transport, text: &str| {
        let _ = t.write_all(&[0; ANSWER_LEN]).and_then(|()| t.flush());
        Err(fail(text))
    };
    let state = || {
        lock()
            .map(|session| session.state(id))
            .unwrap_or((Some(false), Instant::now()))
    };
    // Wait for the device's answer and the owner's, in either order.
    let mut answer = [0; ANSWER_LEN];
    let mut filled = 0;
    let mut owner = None;
    let read = read_waiting(t, &mut answer, &mut filled, &mut || {
        let (decided, now) = state();
        owner = decided;
        if decided == Some(false) {
            Some(fail(MISMATCH))
        } else if now >= deadline {
            Some(fail(TIMED_OUT))
        } else {
            None
        }
    });
    match read {
        Ok(true) => {}
        Ok(false) => return Err(fail(MISMATCH)),
        Err(Error::Hub(text)) if text == MISMATCH || text == TIMED_OUT => {
            return refuse(t, &text);
        }
        Err(error) => return Err(error),
    }
    if !derived.accepted(b"device-accept", &answer) {
        return refuse(t, MISMATCH);
    }
    while owner != Some(true) {
        let (decided, now) = state();
        owner = decided;
        if decided == Some(false) {
            return refuse(t, MISMATCH);
        }
        if decided.is_none() {
            if now >= deadline {
                return refuse(t, TIMED_OUT);
            }
            std::thread::sleep(POLL);
        }
    }
    let peer = remember(dirs, device, &derived.peer_key)?;
    t.write_all(&derived.accept(b"hub-accept"))?;
    t.flush()?;
    Ok(peer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_keep_leading_zeros_and_both_sides_agree() {
        let device_secret = [7; 32];
        let hub_secret = [9; 32];
        let device_key = MontgomeryPoint::mul_base_clamped(device_secret).to_bytes();
        let hub_key = MontgomeryPoint::mul_base_clamped(hub_secret).to_bytes();
        let nonce = [1; 32];
        let commit = commitment(&hub_key, &nonce);
        let a = derive_pairing(
            b"c",
            &commit,
            (&device_key, &nonce),
            (&hub_key, &nonce),
            &MontgomeryPoint(hub_key).mul_clamped(device_secret),
        )
        .unwrap();
        let b = derive_pairing(
            b"c",
            &commit,
            (&device_key, &nonce),
            (&hub_key, &nonce),
            &MontgomeryPoint(device_key).mul_clamped(hub_secret),
        )
        .unwrap();
        assert_eq!(a.digits, b.digits);
        assert_eq!(a.digits.len(), 6);
        assert!(a.digits.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(a.peer_key, b.peer_key);
        assert_ne!(a.peer_key, a.confirm_key);
        // A different context (another device name or target) gives other digits and keys.
        let other = derive_pairing(
            b"d",
            &commit,
            (&device_key, &nonce),
            (&hub_key, &nonce),
            &MontgomeryPoint(hub_key).mul_clamped(device_secret),
        )
        .unwrap();
        assert_ne!(other.peer_key, a.peer_key);
    }

    #[test]
    fn a_low_order_key_is_refused() {
        let zero = MontgomeryPoint([0; 32]);
        let shared = zero.mul_clamped([5; 32]);
        assert!(derive_pairing(
            b"c",
            &[0; 32],
            (&[0; 32], &[0; 32]),
            (&[0; 32], &[0; 32]),
            &shared
        )
        .is_err());
    }

    #[test]
    fn failures_map_to_their_kind() {
        for (text, kind) in [
            (MISMATCH, PairFailure::Mismatch),
            (TIMED_OUT, PairFailure::Expired),
            (BUSY, PairFailure::Busy),
            (CLOSED, PairFailure::Closed),
            (SPENT, PairFailure::Closed),
            (UPDATE, PairFailure::Update),
            (CANCELLED, PairFailure::Cancelled),
            ("io", PairFailure::Other),
        ] {
            assert_eq!(pair_failure(&fail(text)), kind);
        }
    }
}
