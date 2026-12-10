//! Setting up save sync from the launcher: the seam the pages work through (`RelaySetup`), the
//! runner that does the work off the window thread, and this machine's implementation over
//! `acnh_core::relay` (`setup_nextcloud`, `start_sign_in`, `finish_sign_in`, `forget`).
//!
//! Nothing here keeps or prints the app password: it goes from the page's request into
//! `setup_nextcloud` and from there into the system credential store only.

use crate::vm::relay_setup::{Account, Event, Outcome, Prompt, RelaySetupVm, Request, Service};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;

/// What the pages need from save-relay. Errors are the plain sentence the page shows.
pub trait RelaySetup: Send + Sync {
    /// Whether this build can set save sync up at all (Android and the iPad do it elsewhere).
    fn available(&self) -> bool;
    /// The account save sync is set up with, if any. Reads the config; never the network.
    fn account(&self) -> Option<Account>;
    fn setup_nextcloud(
        &self,
        server: &str,
        user: &str,
        app_password: &str,
    ) -> Result<Account, String>;
    /// Start a Google Drive or Dropbox sign-in. `cancelled` turns true when the person backed
    /// out before it returned: nothing may be kept then (no listener, no pending state).
    fn start_sign_in(
        &self,
        service: Service,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Prompt, String>;
    /// The person backed out of a sign-in: let go of whatever it holds (the loopback port).
    fn cancel_sign_in(&self);
    /// Wait for the sign-in that `start_sign_in` began. `answer` is the code Dropbox shows in
    /// Game Mode, else empty. `cancelled` turns true when the person backed out.
    fn finish_sign_in(
        &self,
        service: Service,
        answer: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Account, String>;
    /// "Turn off save sync": remove save-relay's config and every secret it stored.
    fn forget(&self) -> Result<(), String>;
}

/// A physical keyboard key in a text field (docs/design/continue-screen.md, "Controller map"):
/// Space enters a space and Backspace deletes, Enter submits and Esc goes back. Returns whether
/// the key was a text key; false leaves it to the controller map. Only while the keyboard is
/// open.
pub fn text_key(vm: &mut RelaySetupVm, text: &str) -> bool {
    use slint::platform::Key;
    if !vm.keyboard_open() {
        return false;
    }
    let mut chars = text.chars();
    let (Some(key), None) = (chars.next(), chars.next()) else {
        return false;
    };
    if key == char::from(Key::Backspace) {
        vm.backspace();
    } else if key == char::from(Key::Return) {
        vm.submit();
    } else if key == char::from(Key::Escape) {
        vm.leave_editor();
    } else if !key.is_control() && !('\u{f700}'..='\u{f8ff}').contains(&key) {
        vm.type_text(key);
    } else {
        return false;
    }
    true
}

/// A build without save sync setup (Android and iOS): the relay step is skipped and the
/// Settings row is hidden.
pub struct Unavailable;

impl RelaySetup for Unavailable {
    fn available(&self) -> bool {
        false
    }
    fn account(&self) -> Option<Account> {
        None
    }
    fn setup_nextcloud(&self, _: &str, _: &str, _: &str) -> Result<Account, String> {
        Err("Save sync is not available here.".into())
    }
    fn start_sign_in(&self, _: Service, _: &dyn Fn() -> bool) -> Result<Prompt, String> {
        Err("Save sync is not available here.".into())
    }
    fn cancel_sign_in(&self) {}
    fn finish_sign_in(&self, _: Service, _: &str, _: &dyn Fn() -> bool) -> Result<Account, String> {
        Err("Save sync is not available here.".into())
    }
    fn forget(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Runs a page's requests on threads of their own and hands the answers back to it. One job at
/// a time: a newer request, or Cancel, makes the older one's answer unwelcome.
pub struct RelayRunner {
    setup: Arc<dyn RelaySetup>,
    sender: Sender<(u64, Event)>,
    receiver: Receiver<(u64, Event)>,
    generation: u64,
    cancel: Arc<AtomicBool>,
}

impl RelayRunner {
    pub fn new(setup: Arc<dyn RelaySetup>) -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            setup,
            sender,
            receiver,
            generation: 0,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn setup(&self) -> &Arc<dyn RelaySetup> {
        &self.setup
    }

    /// Start whatever the page asked for.
    pub fn dispatch(&mut self, vm: &mut RelaySetupVm) {
        while let Some(request) = vm.take_request() {
            self.run(request);
        }
    }

    fn run(&mut self, request: Request) {
        // A newer job, or Cancel, retires the one before it.
        self.generation += 1;
        self.cancel.store(true, Ordering::SeqCst);
        if request == Request::Cancel {
            self.setup.cancel_sign_in();
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Arc::clone(&cancel);
        let generation = self.generation;
        let setup = Arc::clone(&self.setup);
        let sender = self.sender.clone();
        thread::spawn(move || {
            let event =
                match request {
                    Request::Nextcloud {
                        server,
                        user,
                        password,
                    } => Event::Connected(setup.setup_nextcloud(&server, &user, &password)),
                    Request::StartSignIn(service) => Event::SignInStarted(
                        setup.start_sign_in(service, &|| cancel.load(Ordering::SeqCst)),
                    ),
                    Request::FinishSignIn(service, answer) => Event::SignedIn(
                        setup.finish_sign_in(service, &answer, &|| cancel.load(Ordering::SeqCst)),
                    ),
                    Request::Cancel => return,
                };
            let _ = sender.send((generation, event));
        });
    }

    /// Take in what finished. `None` when nothing came in, else how the page was left
    /// (`Open` when it goes on).
    pub fn pump(&mut self, vm: &mut RelaySetupVm) -> Option<Outcome> {
        let mut outcome = None;
        let events: Vec<_> = self.receiver.try_iter().collect();
        for (generation, event) in events {
            if generation != self.generation {
                continue;
            }
            let result = vm.event(event);
            if outcome.is_none() || result != Outcome::Open {
                outcome = Some(result);
            }
        }
        self.dispatch(vm);
        outcome
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub use system::{plain_error, SystemSetup};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod system {
    use super::RelaySetup;
    use crate::vm::relay_setup::{Account, Prompt, Service};
    use acnh_core::relay::loopback::{self, Loopback, LoopbackError};
    use save_relay::creds::CredentialStore;
    use save_relay::http::{Transport, UreqTransport};
    use save_relay::local::LocalStore;
    use save_relay::platform::{AppDirs, PathVars};
    use save_relay::service::Service as Relay;
    use std::sync::{Arc, Mutex};

    /// A credential store and transport for one step; save-relay's are not `Send`, so each
    /// step opens its own.
    type Open = dyn Fn() -> (Box<dyn CredentialStore>, Arc<dyn Transport>) + Send + Sync;

    /// This machine's save sync setup: save-relay's own folders, credential store and network.
    pub struct SystemSetup {
        dirs: AppDirs,
        open: Arc<Open>,
        game_mode: Arc<dyn Fn() -> bool + Send + Sync>,
        open_browser: Arc<dyn Fn(&str) -> bool + Send + Sync>,
        device: String,
        listener: Mutex<Option<Loopback>>,
        /// The loopback ports a desktop sign-in tries, in order: `loopback::PORTS` (53710, then
        /// 28710), or ports a test holds.
        ports: Vec<u16>,
    }

    impl SystemSetup {
        /// The real machine.
        pub fn system() -> Option<Self> {
            let vars = PathVars::current().ok()?;
            let core_dirs = acnh_core::platform::AppDirs::for_os(
                acnh_core::platform::Os::current(),
                &acnh_core::platform::Vars {
                    home: vars.home.clone(),
                    data: vars.data.clone(),
                    config: vars.config.clone(),
                },
            );
            Some(Self::with(
                AppDirs::from_vars(&vars),
                Arc::new(move || {
                    let creds: Box<dyn CredentialStore> =
                        acnh_core::relay::system_credentials(&core_dirs);
                    (creds, Arc::new(UreqTransport::new()) as Arc<dyn Transport>)
                }),
                Arc::new(|| save_relay::oauth::in_game_mode(&|name| std::env::var(name).ok())),
                Arc::new(|url| save_relay::oauth::open_browser(url).is_ok()),
                acnh_core::machine::machine_name(),
            ))
        }

        /// Folders, stores and the browser given: what tests and `system` build from.
        pub fn with(
            dirs: AppDirs,
            open: Arc<Open>,
            game_mode: Arc<dyn Fn() -> bool + Send + Sync>,
            open_browser: Arc<dyn Fn(&str) -> bool + Send + Sync>,
            device: String,
        ) -> Self {
            Self {
                dirs,
                open,
                game_mode,
                open_browser,
                device,
                listener: Mutex::new(None),
                ports: loopback::PORTS.to_vec(),
            }
        }

        /// The same setup trying `ports` for the sign-in's loopback listener instead of 53710
        /// and 28710: for tests, which hold ports of their own.
        pub fn with_ports(mut self, ports: Vec<u16>) -> Self {
            self.ports = ports;
            self
        }

        fn account_of(&self) -> Option<Account> {
            let config = LocalStore::new(self.dirs.clone()).load_config().ok()??;
            let service = Relay::from_server(&config.server).ok()?;
            Some(match service {
                Relay::Nextcloud => Account {
                    service: Service::Nextcloud,
                    name: config.user,
                    address: Some(config.server),
                },
                Relay::Gdrive => Account {
                    service: Service::GoogleDrive,
                    name: config.user,
                    address: None,
                },
                Relay::Dropbox => Account {
                    service: Service::Dropbox,
                    name: config.user,
                    address: None,
                },
            })
        }
    }

    fn relay_service(service: Service) -> Relay {
        match service {
            Service::Nextcloud => Relay::Nextcloud,
            Service::GoogleDrive => Relay::Gdrive,
            Service::Dropbox => Relay::Dropbox,
        }
    }

    /// A sentence for the page from a save-relay failure: no addresses of ours, no secrets.
    pub fn plain_error(error: &acnh_core::Error) -> String {
        let text = error.to_string();
        if text.contains("refused the user name or app password") {
            "The server did not accept that user name and app password.".into()
        } else if text.contains("unreachable") {
            "Could not reach the server. Check the address and your connection.".into()
        } else if text.contains("credential store") {
            "The system password store could not be used.".into()
        } else if text.contains(acnh_core::relay::CANCELLED) {
            "The sign-in was cancelled.".into()
        } else if let Some((_, rest)) = text.split_once("sign-in failed: ") {
            format!("The sign-in did not finish: {rest}")
        } else {
            "Save sync could not be set up.".into()
        }
    }

    /// What the page says when the sign-in cannot listen for the browser: the ports by number
    /// when every one is busy (#818), so the person knows what to close.
    fn bind_error(error: &LoopbackError) -> String {
        match error {
            LoopbackError::PortInUse(ports) if ports.len() == 1 => format!(
                "Another program is using the sign-in port {}. Close it and try again.",
                ports[0]
            ),
            LoopbackError::PortInUse(ports) => format!(
                "Other programs are using the sign-in ports {}. Close them and try again.",
                loopback::join_ports(ports)
            ),
            _ => "The sign-in could not listen for the browser. Try again.".into(),
        }
    }

    const PAGE: &str = "<!doctype html><title>Signed in</title><p>You are signed in. You can close this tab and go back to ACNH Universal.</p>";

    impl RelaySetup for SystemSetup {
        fn available(&self) -> bool {
            true
        }

        fn account(&self) -> Option<Account> {
            self.account_of()
        }

        fn setup_nextcloud(
            &self,
            server: &str,
            user: &str,
            app_password: &str,
        ) -> Result<Account, String> {
            let (creds, transport) = (self.open)();
            acnh_core::relay::setup_nextcloud(
                server,
                user,
                app_password,
                &self.device,
                &self.dirs,
                &*creds,
                transport,
            )
            .map_err(|error| plain_error(&error))?;
            self.account_of()
                .ok_or_else(|| "Save sync could not be set up.".into())
        }

        fn start_sign_in(
            &self,
            service: Service,
            cancelled: &dyn Fn() -> bool,
        ) -> Result<Prompt, String> {
            let (creds, transport) = (self.open)();
            let game_mode = (self.game_mode)();
            // The browser comes back to this app on a loopback address: listen before opening.
            let listener = if game_mode {
                None
            } else {
                // 53710, or 28710 when that is busy (#818).
                Some(Loopback::bind_first(&self.ports).map_err(|error| bind_error(&error))?)
            };
            // The sign-in names the port actually bound; the code flow has none.
            let redirect_uri = listener
                .as_ref()
                .map(Loopback::redirect_uri)
                .unwrap_or_default();
            // The flow follows the Game Mode just decided, not a second read of the environment.
            let prompt = acnh_core::relay::start_sign_in_with_mode(
                relay_service(service),
                &self.dirs,
                &*creds,
                transport,
                game_mode,
                &redirect_uri,
            )
            .map_err(|error| plain_error(&error))?;
            // Keep the listener only if nobody backed out: check under the lock, so a Cancel
            // that clears it cannot slip in between the check and the store. Only then open
            // the browser.
            {
                let mut held = self
                    .listener
                    .lock()
                    .map_err(|_| "Save sync sign-in is unavailable.".to_owned())?;
                if cancelled() {
                    drop(listener);
                    return Err("The sign-in was cancelled.".into());
                }
                *held = listener;
            }
            let browser = !game_mode && (self.open_browser)(&prompt.url);
            Ok(Prompt {
                url: prompt.url,
                code: prompt.code,
                needs_code: game_mode && service == Service::Dropbox,
                browser,
            })
        }

        fn cancel_sign_in(&self) {
            if let Ok(mut listener) = self.listener.lock() {
                *listener = None;
            }
        }

        fn finish_sign_in(
            &self,
            service: Service,
            answer: &str,
            cancelled: &dyn Fn() -> bool,
        ) -> Result<Account, String> {
            let (creds, transport) = (self.open)();
            let listener = self
                .listener
                .lock()
                .map_err(|_| "Save sync sign-in is unavailable.".to_owned())?
                .take();
            let answer = match listener {
                Some(listener) => {
                    let reply = loopback::Reply {
                        page: PAGE,
                        retry_accept_errors: true,
                    };
                    let target = listener
                        .wait(loopback::DEFAULT_WAIT, cancelled, reply)
                        .map_err(|err| match err {
                            LoopbackError::Cancelled => "The sign-in was cancelled.".to_owned(),
                            LoopbackError::TimedOut => {
                                "The sign-in took too long. Try again.".to_owned()
                            }
                            LoopbackError::PortInUse(_) | LoopbackError::Io(_) => {
                                "The sign-in could not wait for the browser.".to_owned()
                            }
                        })?;
                    listener.redirect_url(&target)
                }
                None => answer.to_owned(),
            };
            if cancelled() {
                return Err("The sign-in was cancelled.".into());
            }
            acnh_core::relay::finish_sign_in_cancellable(
                relay_service(service),
                &self.dirs,
                &*creds,
                transport,
                &answer,
                cancelled,
            )
            .map_err(|error| plain_error(&error))?;
            self.account_of()
                .ok_or_else(|| "Save sync could not be set up.".into())
        }

        fn forget(&self) -> Result<(), String> {
            let (creds, _) = (self.open)();
            acnh_core::relay::forget(&self.dirs, &*creds).map_err(|error| plain_error(&error))
        }
    }
}

/// What the guided page draws: the first run's steps and Settings' save sync pages both. The
/// window only copies this onto the page, so every choice of what to show is tested here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageView {
    pub heading: String,
    pub title: String,
    pub options: Vec<String>,
    /// Which of `options` has focus (a key of the keyboard while it is open).
    pub focus: usize,
    pub busy: bool,
    pub message: String,
    pub cancel_available: bool,
    pub keypad: bool,
    pub columns: usize,
    pub editor: bool,
    pub progress: i32,
}

/// The save sync pages as Settings draws them.
pub fn flow_page(flow: &RelaySetupVm) -> PageView {
    PageView {
        heading: "Save sync".into(),
        title: flow.title(),
        options: flow.options(),
        focus: flow.focus_index(),
        busy: false,
        message: flow.message.clone(),
        cancel_available: flow.busy(),
        keypad: flow.keyboard_open(),
        columns: crate::vm::text_entry::COLUMNS,
        editor: flow.keyboard_open(),
        progress: -1,
    }
}

/// When Continue checks save sync again after Settings changed it: not while Settings is open
/// (the check would make Continue busy and Back could not close Settings), but once it has
/// closed.
#[derive(Debug, Default)]
pub struct RecheckWhenClosed {
    pending: bool,
    was_open: bool,
}

impl RecheckWhenClosed {
    /// Call every tick; true when the check should start now.
    pub fn update(&mut self, settings_open: bool, changed: bool) -> bool {
        self.pending |= changed;
        let closed_now = self.was_open && !settings_open;
        self.was_open = settings_open;
        if self.pending && !settings_open && (closed_now || changed) {
            self.pending = false;
            return true;
        }
        false
    }
}

/// The save sync rows of Settings with the work they start: Change account opens the setup
/// pages, Turn off save sync forgets the account (on a thread of its own, since the credential
/// store may be slow).
pub struct RelaySettings {
    pub vm: crate::vm::settings::SettingsRelay,
    runner: RelayRunner,
    forgetting: bool,
    forget_sender: Sender<Result<(), String>>,
    forget_receiver: Receiver<Result<(), String>>,
    changed: bool,
}

impl RelaySettings {
    pub fn new(setup: Arc<dyn RelaySetup>) -> Self {
        let vm = crate::vm::settings::SettingsRelay::new(setup.available(), setup.account());
        let (forget_sender, forget_receiver) = mpsc::channel();
        Self {
            vm,
            runner: RelayRunner::new(setup),
            forgetting: false,
            forget_sender,
            forget_receiver,
            changed: false,
        }
    }

    /// Read the account again (a setup outside the app is seen on the next visit).
    pub fn refresh(&mut self) {
        if self.vm.flow.is_none() && !self.forgetting {
            self.vm.account = self.runner.setup().account();
        }
        self.vm.confirming_off = false;
    }

    pub fn flow_open(&self) -> bool {
        self.vm.flow.is_some()
    }

    /// The sign-in pages as drawn, while they are open.
    pub fn page(&self) -> Option<PageView> {
        self.vm.flow.as_ref().map(flow_page)
    }

    /// Whether the account was set up, changed or turned off since the last call: the Continue
    /// page checks save sync again.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn press_sign_in(&mut self) {
        if !self.forgetting {
            self.vm.open_sign_in();
        }
    }

    /// The first press asks, the second turns save sync off: `relay::forget`, after which this
    /// device plays without syncing. The answer comes back through `pump`.
    pub fn press_turn_off(&mut self) {
        if self.vm.account.is_none() || self.forgetting {
            return;
        }
        if !self.vm.confirming_off {
            self.vm.confirming_off = true;
            return;
        }
        self.vm.confirming_off = false;
        self.forgetting = true;
        self.vm.message = "Turning off save sync…".into();
        let setup = Arc::clone(self.runner.setup());
        let sender = self.forget_sender.clone();
        thread::spawn(move || {
            let _ = sender.send(setup.forget());
        });
    }

    pub fn cancel_confirm(&mut self) {
        self.vm.confirming_off = false;
    }

    fn apply(&mut self, outcome: Outcome) {
        let was = self.vm.account.clone();
        let done = matches!(outcome, Outcome::Done(_));
        self.vm.flow_outcome(outcome);
        // Signing in again to the same account checks save sync again too.
        if self.vm.account != was || done {
            self.changed = true;
        }
    }

    fn step(&mut self, act: impl FnOnce(&mut RelaySetupVm) -> Outcome) {
        let Some(flow) = self.vm.flow.as_mut() else {
            return;
        };
        let outcome = act(flow);
        self.runner.dispatch(flow);
        self.apply(outcome);
    }

    pub fn nav(&mut self, nav: crate::vm::Nav) {
        self.step(|flow| flow.handle(nav));
    }

    pub fn click(&mut self, index: usize) {
        self.step(|flow| flow.activate(index));
    }

    pub fn text_key(&mut self, text: &str) -> bool {
        let Some(flow) = self.vm.flow.as_mut() else {
            return false;
        };
        let handled = text_key(flow, text);
        self.runner.dispatch(flow);
        handled
    }

    /// Take in what finished; true when the page changed.
    pub fn pump(&mut self) -> bool {
        let mut changed = false;
        if let Ok(result) = self.forget_receiver.try_recv() {
            self.forgetting = false;
            changed = true;
            match result {
                Ok(()) => {
                    self.vm.account = None;
                    self.changed = true;
                    // The status line says save sync is off; no second line repeats it.
                    self.vm.message.clear();
                }
                Err(reason) => self.vm.message = reason,
            }
        }
        let Some(flow) = self.vm.flow.as_mut() else {
            return changed;
        };
        let Some(outcome) = self.runner.pump(flow) else {
            return changed;
        };
        self.apply(outcome);
        true
    }
}

/// A scripted save sync setup for tests: no network, no credential store. It accepts one app
/// password, hands out one sign-in prompt, and waits in `finish_sign_in` until `release`.
/// Built for the unit tests and for the integration tests (`test-support`), never into a release.
#[cfg(any(test, feature = "test-support"))]
pub mod fake {
    use super::RelaySetup;
    use crate::vm::relay_setup::{Account, Prompt, Service};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Default)]
    struct State {
        account: Option<Account>,
        calls: Vec<String>,
        saw_cancel: bool,
    }

    pub struct FakeSetup {
        accepts: String,
        prompt: Prompt,
        state: Mutex<State>,
        released: AtomicBool,
    }

    impl FakeSetup {
        /// A fake whose Nextcloud takes `accepts` as the app password and whose sign-ins show
        /// `prompt`.
        pub fn new(accepts: &str, prompt: Prompt) -> Arc<FakeSetup> {
            Arc::new(FakeSetup {
                accepts: accepts.to_owned(),
                prompt,
                state: Mutex::new(State::default()),
                released: AtomicBool::new(false),
            })
        }

        /// The person finished the sign-in on the phone.
        pub fn release(&self) {
            self.released.store(true, Ordering::SeqCst);
        }

        /// Every call it took, with the secrets left out.
        pub fn calls(&self) -> Vec<String> {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .calls
                .clone()
        }

        /// A waiting sign-in noticed that the person backed out.
        pub fn saw_cancel(&self) -> bool {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .saw_cancel
        }

        pub fn set_account(&self, account: Option<Account>) {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).account = account;
        }

        fn note(&self, call: String) {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .calls
                .push(call);
        }
    }

    impl RelaySetup for FakeSetup {
        fn available(&self) -> bool {
            true
        }

        fn account(&self) -> Option<Account> {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .account
                .clone()
        }

        fn setup_nextcloud(
            &self,
            server: &str,
            user: &str,
            app_password: &str,
        ) -> Result<Account, String> {
            self.note(format!("nextcloud {server} {user}"));
            if app_password != self.accepts {
                return Err("The server did not accept that user name and app password.".into());
            }
            let account = Account {
                service: Service::Nextcloud,
                name: user.to_owned(),
                address: Some(server.to_owned()),
            };
            self.set_account(Some(account.clone()));
            Ok(account)
        }

        fn start_sign_in(
            &self,
            service: Service,
            _cancelled: &dyn Fn() -> bool,
        ) -> Result<Prompt, String> {
            self.note(format!("start {}", service.label()));
            Ok(self.prompt.clone())
        }

        fn cancel_sign_in(&self) {
            self.note("cancel".into());
        }

        fn finish_sign_in(
            &self,
            service: Service,
            answer: &str,
            cancelled: &dyn Fn() -> bool,
        ) -> Result<Account, String> {
            self.note(format!(
                "finish {} typed={}",
                service.label(),
                !answer.is_empty()
            ));
            loop {
                if cancelled() {
                    self.state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .saw_cancel = true;
                    return Err("The sign-in was cancelled.".into());
                }
                if self.released.load(Ordering::SeqCst) {
                    let account = Account {
                        service,
                        name: "name@example.test".into(),
                        address: None,
                    };
                    self.set_account(Some(account.clone()));
                    return Ok(account);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        fn forget(&self) -> Result<(), String> {
            self.note("forget".into());
            self.set_account(None);
            Ok(())
        }
    }
}
