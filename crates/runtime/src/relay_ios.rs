//! The iPad-only half of `relay.rs` (issue #172): the Keychain credential store, the UIKit
//! alerts, the background task around the push, and the C exports the player calls.
//!
//! The alerts are `UIAlertController`s presented on the main thread from the game's thread,
//! which blocks until one is answered. The main thread keeps the run loop (the player's event
//! pump calls `SDL_PumpEvents`), so the alerts, the on-screen keyboard and touches work before
//! the game's own window exists. The alert is presented in a window of its own on the app's
//! foreground `UIWindowScene` (SDL3's UIKit driver runs scenes), or on the key window's view
//! controller when there is no scene, and everything is released once it is answered. Not
//! verified on a device: whether a controller can answer the alerts (docs/IOS.md).

use super::{
    Blocked, BlockedAnswer, Bounded, Connector, FinalPush, HeldAnswer, Live, Player, Prompt, Roots,
    Settings, SignInAnswer, SignInForm, StatusOut, SyncNow, SyncNowSlot, SyncReady,
};
use acnh_core::launch::Keep;
use acnh_core::savecard::SaveCard;
use block2::RcBlock;
use dispatch2::{run_on_main, DispatchQueue};
use objc2::rc::Retained;
use objc2_foundation::{MainThreadMarker, NSArray, NSString};
use objc2_ui_kit::{
    UIAlertAction, UIAlertActionStyle, UIAlertController, UIAlertControllerStyle, UIApplication,
    UISceneActivationState, UIScreen, UITextAutocapitalizationType, UITextAutocorrectionType,
    UITextField, UITextInputTraits, UIViewController, UIWindow, UIWindowScene,
};
use save_relay::creds::{CredentialStore, Secret};
use security_framework::access_control::{ProtectionMode, SecAccessControl};
use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password_options,
};
use security_framework::passwords_options::PasswordOptions;
use std::cell::RefCell;
use std::ffi::{c_char, c_int, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;

/// The Keychain service the app password is filed under: the app's own, in its own Keychain
/// access group. This is the only place the password is kept.
const SERVICE: &str = "io.github.acnhrecomp.save-relay";

/// `errSecItemNotFound`.
const NOT_FOUND: i32 = -25300;

/// save-relay's `CredentialStore` on the iOS Keychain (`security-framework`).
pub struct KeychainStore;

fn credentials(error: security_framework::base::Error) -> save_relay::Error {
    save_relay::Error::Credentials(format!("the Keychain refused: code {}", error.code()))
}

impl CredentialStore for KeychainStore {
    fn get(&self, account: &str) -> save_relay::Result<Option<Secret>> {
        match get_generic_password(SERVICE, account) {
            Ok(bytes) => Ok(Some(Secret::new(
                String::from_utf8_lossy(&bytes).into_owned(),
            ))),
            Err(error) if error.code() == NOT_FOUND => Ok(None),
            Err(error) => Err(credentials(error)),
        }
    }

    fn set(&self, account: &str, secret: &Secret) -> save_relay::Result<()> {
        // Readable after the first unlock since boot, so a push from the background with the iPad
        // locked can still read the app password.
        let mut options = PasswordOptions::new_generic_password(SERVICE, account);
        options.set_access_control(
            SecAccessControl::create_with_protection(
                Some(ProtectionMode::AccessibleAfterFirstUnlock),
                0,
            )
            .map_err(credentials)?,
        );
        set_generic_password_options(secret.expose().as_bytes(), options).map_err(credentials)
    }

    fn delete(&self, account: &str) -> save_relay::Result<()> {
        match delete_generic_password(SERVICE, account) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == NOT_FOUND => Ok(()),
            Err(error) => Err(credentials(error)),
        }
    }

    fn kind(&self) -> &'static str {
        "ios-keychain"
    }
}

// ---- the alerts ------------------------------------------------------------------------------

struct Field {
    placeholder: &'static str,
    text: String,
    secure: bool,
}

struct Alert {
    title: String,
    message: String,
    fields: Vec<Field>,
    /// Each button's title and whether it is the cancel style.
    buttons: Vec<(String, bool)>,
}

/// What the person tapped and what the text fields held, in order.
type Answer = (usize, Vec<String>);

/// Show `alert` and block until it is answered. With nowhere to present yet (no scene, no
/// window) it tries again until there is: the game does not boot without an answer.
fn show(alert: Alert) -> Answer {
    let (tx, rx) = channel();
    let alert = Arc::new(alert);
    loop {
        let (alert, tx) = (alert.clone(), tx.clone());
        if run_on_main(move |_mtm| present(&alert, tx)) {
            return rx.recv().unwrap_or((0, Vec::new()));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// Where the alert goes: the root view controller to present on, and the window made for it.
fn host(
    mtm: objc2::MainThreadMarker,
) -> Option<(Retained<UIViewController>, Option<Retained<UIWindow>>)> {
    let app = UIApplication::sharedApplication(mtm);
    // The app's foreground-active window scene (any window scene when none is active).
    let mut scene: Option<Retained<UIWindowScene>> = None;
    for candidate in app.connectedScenes().to_vec() {
        if let Ok(window_scene) = candidate.downcast::<UIWindowScene>() {
            let active = window_scene.activationState() == UISceneActivationState::ForegroundActive;
            if active || scene.is_none() {
                scene = Some(window_scene);
            }
            if active {
                break;
            }
        }
    }
    if let Some(scene) = scene {
        let window = UIWindow::initWithWindowScene(mtm.alloc(), &scene);
        let root = UIViewController::new(mtm);
        window.setRootViewController(Some(&root));
        window.makeKeyAndVisible();
        return Some((root, Some(window)));
    }
    // No scene: SDL's key window, on top of whatever it already presents.
    #[allow(deprecated)]
    let key = app
        .windows()
        .to_vec()
        .into_iter()
        .find(|window| window.isKeyWindow());
    if let Some(mut top) = key.and_then(|window| window.rootViewController()) {
        while let Some(next) = top.presentedViewController() {
            top = next;
        }
        return Some((top, None));
    }
    // A scene-less app with no window yet: a window from the screen's frame.
    #[allow(deprecated)]
    let window = UIWindow::initWithFrame(mtm.alloc(), UIScreen::mainScreen(mtm).bounds());
    let root = UIViewController::new(mtm);
    window.setRootViewController(Some(&root));
    window.makeKeyAndVisible();
    Some((root, Some(window)))
}

/// What the answering button must let go of: the window made for the alert, and the alert.
type Held = Option<(Option<Retained<UIWindow>>, Retained<UIAlertController>)>;

/// Present `alert` on the main thread; the answer goes to `tx`. False: nowhere to present.
fn present(alert: &Alert, tx: Sender<Answer>) -> bool {
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return false;
    };
    let Some((root, window)) = host(mtm) else {
        return false;
    };
    let controller = UIAlertController::alertControllerWithTitle_message_preferredStyle(
        Some(&NSString::from_str(&alert.title)),
        Some(&NSString::from_str(&alert.message)),
        UIAlertControllerStyle::Alert,
        mtm,
    );
    for field in &alert.fields {
        let (placeholder, text, secure) = (field.placeholder, field.text.clone(), field.secure);
        let configure = RcBlock::new(move |field: NonNull<UITextField>| {
            // SAFETY: UIKit passes a live text field, on the main thread.
            let field = unsafe { field.as_ref() };
            field.setPlaceholder(Some(&NSString::from_str(placeholder)));
            field.setText(Some(&NSString::from_str(&text)));
            field.setSecureTextEntry(secure);
            field.setAutocorrectionType(UITextAutocorrectionType::No);
            field.setAutocapitalizationType(UITextAutocapitalizationType::None);
        });
        controller.addTextFieldWithConfigurationHandler(Some(&configure));
    }
    // The controller owns its actions, whose blocks would own the controller and the window: a
    // cycle. The blocks hold only this slot, and the first tap empties it.
    let held: Rc<RefCell<Held>> = Rc::new(RefCell::new(Some((window, controller.clone()))));
    for (index, (title, cancel)) in alert.buttons.iter().enumerate() {
        let (tx, held) = (tx.clone(), held.clone());
        let tapped = RcBlock::new(move |_: NonNull<UIAlertAction>| {
            let Some((window, controller)) = held.borrow_mut().take() else {
                return;
            };
            let fields: Retained<NSArray<UITextField>> =
                controller.textFields().unwrap_or_else(NSArray::new);
            let texts = fields
                .iter()
                .map(|field| field.text().map(|t| t.to_string()).unwrap_or_default())
                .collect();
            if let Some(window) = window {
                window.setHidden(true);
            }
            let _ = tx.send((index, texts));
        });
        let style = if *cancel {
            UIAlertActionStyle::Cancel
        } else {
            UIAlertActionStyle::Default
        };
        let action = UIAlertAction::actionWithTitle_style_handler(
            Some(&NSString::from_str(title)),
            style,
            Some(&tapped),
            mtm,
        );
        controller.addAction(&action);
    }
    root.presentViewController_animated_completion(&controller, false, None);
    true
}

/// Open `url` in Safari (the main thread does it; nothing waits for the result).
fn open_in_safari(url: &str) {
    let url = url.to_string();
    run_on_main(move |mtm| {
        if let Some(url) = objc2_foundation::NSURL::URLWithString(&NSString::from_str(&url)) {
            // SAFETY: a valid URL, an empty options dictionary and no completion handler, on the
            // main thread.
            unsafe {
                UIApplication::sharedApplication(mtm).openURL_options_completionHandler(
                    &url,
                    &objc2_foundation::NSDictionary::new(),
                    None,
                );
            }
        }
    });
}

/// The alerts, as the `Prompt` of `relay.rs`.
pub struct UiPrompt;

impl Prompt for UiPrompt {
    fn sign_in(&self, form: &SignInForm) -> SignInAnswer {
        let leave = if form.allow_not_now {
            "Not now"
        } else {
            "Cancel"
        };
        // Save sync that was set up with Dropbox signs in to Dropbox again: no server fields.
        if save_relay::service::Service::from_server(&form.server)
            .is_ok_and(|service| service == save_relay::service::Service::Dropbox)
        {
            let mut message = String::from(
                "Sign in to your Dropbox again so your island follows you between devices.",
            );
            if let Some(why) = &form.message {
                message = format!("{why}\n\n{message}");
            }
            let (tapped, _) = show(Alert {
                title: "Save sync".into(),
                message,
                fields: Vec::new(),
                buttons: vec![
                    ("Sign in to Dropbox".to_string(), false),
                    (leave.to_string(), true),
                ],
            });
            return match tapped {
                0 => SignInAnswer::Dropbox,
                _ if form.allow_not_now => SignInAnswer::NotNow,
                _ => SignInAnswer::Cancel,
            };
        }
        let mut message = String::from(
            "Sign in to Dropbox, or to your Nextcloud, so your island follows you between devices. \
             For Nextcloud use an app password (Nextcloud: Settings, Security), not your own password.",
        );
        if let Some(why) = &form.message {
            message = format!("{why}\n\n{message}");
        }
        let (tapped, texts) = show(Alert {
            title: "Save sync".into(),
            message,
            fields: vec![
                Field {
                    placeholder: "Nextcloud server (https://...)",
                    text: form.server.clone(),
                    secure: false,
                },
                Field {
                    placeholder: "Nextcloud user",
                    text: form.user.clone(),
                    secure: false,
                },
                Field {
                    placeholder: "Nextcloud app password",
                    text: String::new(),
                    secure: true,
                },
            ],
            buttons: vec![
                ("Sign in to Nextcloud".to_string(), false),
                ("Sign in to Dropbox".to_string(), false),
                (leave.to_string(), true),
            ],
        });
        match (tapped, texts.as_slice()) {
            (0, [server, user, password]) => SignInAnswer::Submit {
                server: server.trim().to_string(),
                user: user.trim().to_string(),
                password: password.clone(),
            },
            (1, _) => SignInAnswer::Dropbox,
            _ if form.allow_not_now => SignInAnswer::NotNow,
            _ => SignInAnswer::Cancel,
        }
    }

    fn dropbox_code(&self, url: &str) -> Option<String> {
        open_in_safari(url);
        let (tapped, texts) = show(Alert {
            title: "Dropbox sign-in".into(),
            message: "Safari shows a Dropbox page. Sign in, allow save-relay, then paste the code \
                      Dropbox shows here."
                .into(),
            fields: vec![Field {
                placeholder: "Code from Dropbox",
                text: String::new(),
                secure: false,
            }],
            buttons: vec![
                ("Finish sign-in".to_string(), false),
                ("Back".to_string(), true),
            ],
        });
        match (tapped, texts.as_slice()) {
            (0, [code]) if !code.trim().is_empty() => Some(code.trim().to_string()),
            _ => None,
        }
    }

    fn conflict(&self, server: &SaveCard, local: &SaveCard) -> Keep {
        let (tapped, _) = show(Alert {
            title: "Two different islands".into(),
            message: format!(
                "This iPad: {}\nSave sync: {}\n\nThe one you do not keep stays in save sync's history.",
                super::describe_card(local),
                super::describe_card(server)
            ),
            fields: Vec::new(),
            buttons: vec![
                ("Keep this iPad's island".into(), false),
                ("Keep save sync's island".into(), false),
            ],
        });
        if tapped == 0 {
            Keep::Local
        } else {
            Keep::Server
        }
    }

    fn held(&self, device: &str, since: &str) -> HeldAnswer {
        let (tapped, _) = show(Alert {
            title: "Island open on another device".into(),
            message: format!(
                "{device} has had this island open since {since}. Playing anyway can make two different islands."
            ),
            fields: Vec::new(),
            buttons: vec![("Check again".into(), false), ("Play anyway".into(), false)],
        });
        if tapped == 1 {
            HeldAnswer::PlayAnyway
        } else {
            HeldAnswer::CheckAgain
        }
    }

    fn blocked(&self, why: &Blocked) -> BlockedAnswer {
        let (title, message, again) = match why {
            Blocked::Offline => (
                "Save sync could not be reached",
                "The game starts once the island has synced. Check the network, then Retry."
                    .to_string(),
                false,
            ),
            Blocked::Error(text) => (
                "Save sync stopped",
                format!("{text}\n\nThe game starts once the island has synced."),
                false,
            ),
            Blocked::SignInCancelled => (
                "Sign in to play",
                "Save sync is set up, so the game starts once the island has synced.".to_string(),
                true,
            ),
        };
        // Offline keeps refuse-until-synced; any other block has a way out (an unreadable
        // credential store, a token that is gone), which the person chooses.
        let can_turn_off = *why != Blocked::Offline;
        let mut buttons = vec![("Retry".to_string(), false)];
        if again {
            buttons.push(("Sign in again".to_string(), false));
        }
        if can_turn_off {
            buttons.push(("Turn off save sync".to_string(), false));
        }
        let (tapped, _) = show(Alert {
            title: title.into(),
            message,
            fields: Vec::new(),
            buttons,
        });
        let turn_off_at = if again { 2 } else { 1 };
        if again && tapped == 1 {
            BlockedAnswer::SignInAgain
        } else if can_turn_off && tapped == turn_off_at {
            BlockedAnswer::TurnOff
        } else {
            BlockedAnswer::Retry
        }
    }
}

// ---- the background task ---------------------------------------------------------------------

/// A `beginBackgroundTaskWithExpirationHandler:` task, ended exactly once: by whoever swaps its
/// identifier out first (the push when it is done, or the expiration handler).
#[derive(Clone)]
struct BackgroundTask(Arc<AtomicUsize>);

impl BackgroundTask {
    fn begin() -> BackgroundTask {
        let task = BackgroundTask(Arc::new(AtomicUsize::new(0)));
        let for_handler = task.clone();
        let for_store = task.clone();
        run_on_main(move |mtm| {
            let expired = RcBlock::new(move || for_handler.end());
            let id = UIApplication::sharedApplication(mtm)
                .beginBackgroundTaskWithExpirationHandler(Some(&expired));
            for_store.0.store(id, Ordering::SeqCst);
        });
        task
    }

    /// Off the main thread the end is queued (`exec_async`), never waited for: the main thread
    /// may be parked waiting for this very caller (`acnh_relay_terminate`), and a synchronous
    /// dispatch to it would stall both until the wait gave up.
    fn end(&self) {
        let id = self.0.swap(0, Ordering::SeqCst);
        if id == 0 {
            return;
        }
        let end = move |mtm| UIApplication::sharedApplication(mtm).endBackgroundTask(id);
        match MainThreadMarker::new() {
            Some(mtm) => end(mtm),
            None => DispatchQueue::main().exec_async(move || {
                if let Some(mtm) = MainThreadMarker::new() {
                    end(mtm);
                }
            }),
        }
    }
}

// ---- the C exports ---------------------------------------------------------------------------

/// One line into the player's log (the same `nx::log` the C++ used).
fn log(line: &str) {
    crate::ffi::host_log(line);
}

/// The old C hook: the download's Objective-C++ and the relay both log through it.
///
/// # Safety
/// `line` is null or NUL-terminated.
#[no_mangle]
pub unsafe extern "C" fn nx_relay_log(line: *const c_char) {
    if line.is_null() {
        return;
    }
    // SAFETY: the caller passes a NUL-terminated string, which lives for the call.
    let line = unsafe { CStr::from_ptr(line) }.to_string_lossy();
    log(&line);
}

/// `relay.ask` lives in the player's own settings: this side is the only writer of `config.ini`
/// (`config_save` rewrites the file from the entries it loaded, so a key written behind its back
/// would be lost at the next save). The crate's Rust `config` is that writer.
struct PlayerSettings;

impl Settings for PlayerSettings {
    fn ask_off(&self) -> bool {
        nx_relay_ask_off()
    }
    fn remember_not_now(&self) -> bool {
        nx_relay_remember_not_now()
    }
}

/// The relay's old C hook (still exported for symmetry with Android): `relay.ask` is `0`.
#[no_mangle]
pub extern "C" fn nx_relay_ask_off() -> bool {
    crate::config::config_get("relay.ask", "") == "0"
}

/// The relay's old C hook: `config_set("relay.ask", "0")` and `config_save()`.
#[no_mangle]
pub extern "C" fn nx_relay_remember_not_now() -> bool {
    crate::config::config_set("relay.ask", "0");
    crate::config::config_save()
}

/// True once `before_game` has returned: the push waits for it.
static BOOTED: AtomicBool = AtomicBool::new(false);

/// True when that start pulled (sync on): a game started with sync off never pushes.
static PULLED: AtomicBool = AtomicBool::new(false);

/// When the island last synced in this process (Unix seconds; `Player::synced`).
static SYNCED: AtomicU64 = AtomicU64::new(0);

/// The Saves page's Sync now: one at a time, on a worker (`acnh_relay_sync_now`).
static SYNC_NOW: SyncNowSlot = SyncNowSlot::new();

fn data_root(raw: *const c_char) -> Option<PathBuf> {
    if raw.is_null() {
        return None;
    }
    // SAFETY: the player passes a NUL-terminated path.
    let text = unsafe { CStr::from_ptr(raw) }.to_str().ok()?;
    Some(PathBuf::from(text))
}

fn with_player(data_root: &Path, work: impl FnOnce(&Player<'_>)) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let connector: &dyn Connector = &Live;
        let player = Player {
            roots: Roots::for_data_root(data_root),
            creds: &KeychainStore,
            connector,
            prompt: &UiPrompt,
            booted: &BOOTED,
            pulled: &PULLED,
            settings: &PlayerSettings,
            synced: &SYNCED,
            log: Box::new(log),
        };
        work(&player);
    }));
    if result.is_err() {
        log("relay: stopped by a panic");
    }
}

/// Before `nx::boot()`, on the game's thread: returns when the game may boot (a pull has
/// succeeded, save sync is not set up, or Play anyway was chosen on a held island). A panic
/// inside is shown with Retry; it never boots the game unsynced.
#[no_mangle]
pub extern "C" fn acnh_relay_before_game(data_root: *const c_char) {
    match self::data_root(data_root) {
        Some(root) => with_player(&root, |player| player.before_game()),
        None => {
            // No data root, so no saves to protect: nothing to sync.
            log("relay: no data root");
            BOOTED.store(true, Ordering::SeqCst);
        }
    }
}

/// The final push of this process: claimed once, by the game's end or by the terminate.
static FINAL_PUSH: FinalPush = FinalPush::new();

/// How long the main thread waits for the final push while iOS ends the app: well under the
/// five seconds `applicationWillTerminate:` gets before the watchdog.
const TERMINATE_BOUND: std::time::Duration = std::time::Duration::from_millis(3000);

/// When the game quits (the game's thread, which may block): pushes the island, inside a
/// background task, and returns when the push has finished or been left waiting for the next
/// start. Does nothing before the game has booted. The final push runs once: when another
/// caller has it, this returns at once.
#[no_mangle]
pub extern "C" fn acnh_relay_after_game(data_root: *const c_char) {
    let Some(root) = self::data_root(data_root) else {
        return;
    };
    FINAL_PUSH.run(|| {
        let task = BackgroundTask::begin();
        with_player(&root, |player| player.after_game());
        task.end();
    });
}

/// When iOS is ending the app (`SDL_EVENT_TERMINATING`, the main thread, about five seconds
/// before the watchdog): a background task is begun, the push runs on a worker and the main
/// thread waits at most `TERMINATE_BOUND` for it. A push that is not done by then is not
/// continued: UIKit ends the process once `applicationWillTerminate:` returns, background task
/// or not. What saves the island is the waiting mark, written before the push waits for its
/// turn or sends a byte (`Player::push_island`), so the next start sends it first. The worker
/// must not wait on the main thread (this one is parked), hence `BackgroundTask::end` queues.
/// When another caller has the final push, returns at once.
#[no_mangle]
pub extern "C" fn acnh_relay_terminate(data_root: *const c_char) {
    let Some(root) = self::data_root(data_root) else {
        return;
    };
    if !BOOTED.load(Ordering::SeqCst) {
        log("relay: no push yet: the game has not booted");
        return;
    }
    if FINAL_PUSH.is_claimed() {
        return;
    }
    let task = BackgroundTask::begin();
    let worker = task.clone();
    let outcome = FINAL_PUSH.run_bounded(TERMINATE_BOUND, move || {
        with_player(&root, |player| player.after_game());
        worker.end();
    });
    match outcome {
        Bounded::Done => {}
        Bounded::Late => {
            log("relay: the final push is not done in time: left waiting for the next start")
        }
        Bounded::Taken => task.end(),
    }
}

/// When the app has gone to the background (`SDL_EVENT_DID_ENTER_BACKGROUND`, from SDL's event
/// watch on the main thread): begins a background task here, pushes on a worker thread and
/// returns at once, so the main thread keeps its run loop. The worker, or the expiration
/// handler, ends the task. The game goes on, so it is a checkpoint (`Player::checkpoint`): the
/// iPad stays marked as the one playing. Does nothing before the game has booted.
#[no_mangle]
pub extern "C" fn acnh_relay_background(data_root: *const c_char) {
    let Some(root) = self::data_root(data_root) else {
        return;
    };
    if !BOOTED.load(Ordering::SeqCst) {
        log("relay: no push yet: the game has not booted");
        return;
    }
    let task = BackgroundTask::begin();
    let worker = task.clone();
    let spawned = std::thread::Builder::new()
        .name("relay push".into())
        .spawn(move || {
            with_player(&root, |player| player.checkpoint());
            worker.end();
        });
    if spawned.is_err() {
        task.end();
    }
}

/// When the app comes back to the front (`SDL_EVENT_WILL_ENTER_FOREGROUND`, from the same event
/// watch): a "playing here" mark the background push could not write back is written now
/// (`Player::resume`), on a worker, so the main thread keeps its run loop. Does nothing unless
/// that push left one waiting.
#[no_mangle]
pub extern "C" fn acnh_relay_foreground(data_root: *const c_char) {
    let Some(root) = self::data_root(data_root) else {
        return;
    };
    if !BOOTED.load(Ordering::SeqCst) || !PULLED.load(Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("relay mark".into())
        .spawn(move || with_player(&root, |player| player.resume()));
}

/// The Saves page's Sync now (issue #260), from the settings screen: the background push
/// (`Player::sync_now`) on a worker thread, inside a background task so leaving the app does not
/// cut it short; returns at once. False when it did not start (one is running, or no data root).
/// The outcome comes from `acnh_relay_sync_status`.
#[no_mangle]
pub extern "C" fn acnh_relay_sync_now(data_root: *const c_char) -> bool {
    let Some(root) = self::data_root(data_root) else {
        return false;
    };
    SYNC_NOW.start(move || {
        let task = BackgroundTask::begin();
        let mut outcome = SyncNow::Error;
        with_player(&root, |player| outcome = player.sync_now());
        task.end();
        outcome
    })
}

/// What the Saves page shows of save sync, without the network: `*ready` a `SyncReady` code,
/// `*outcome` the last Sync now's (-1 running, 0 none yet), `*last` when the island last synced
/// (Unix seconds, 0 not yet), and the service's name ("Nextcloud") in `service` (`cap` bytes,
/// NUL-terminated; empty when unknown). Reads the Keychain: the screen asks about once a second.
///
/// # Safety
/// `data_root` is NUL-terminated; the out pointers are valid (or null); `service` holds `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn acnh_relay_sync_status(
    data_root: *const c_char,
    ready: *mut c_int,
    outcome: *mut c_int,
    last: *mut u64,
    service: *mut c_char,
    cap: usize,
) {
    let mut code = SyncReady::Off.code();
    let mut label = "";
    if let Some(root) = self::data_root(data_root) {
        with_player(&root, |player| {
            code = player
                .sync_now_ready(SYNC_NOW.running() || super::sync_running())
                .code();
            label = player.service_label().unwrap_or("");
        });
    }
    let out = StatusOut {
        ready,
        outcome,
        last,
        service,
        cap,
    };
    out.write(code, SYNC_NOW.poll(), SYNCED.load(Ordering::SeqCst), label);
}

/// The player's data root in the environment, ready for a C call.
fn env_root() -> Option<CString> {
    std::env::var("NX_DATA_ROOT")
        .ok()
        .and_then(|root| CString::new(root).ok())
}

/// The Saves page's status (platform.h `SaveSync`), from the relay and the player's settings.
fn save_sync_status() -> crate::platform::AcnhSaveSync {
    use crate::platform::{save_sync_status_from, SAVE_SYNC_OFF};
    let Some(root) = env_root() else {
        return save_sync_status_from(false, SAVE_SYNC_OFF, 0, 0, "", false);
    };
    let mut ready = SAVE_SYNC_OFF;
    let mut outcome = 0;
    let mut last = 0u64;
    let mut service = [0 as c_char; 64];
    // SAFETY: the root is NUL-terminated; every out-pointer is a valid stack variable and the
    // service buffer holds 64 bytes, which the callee NUL-terminates.
    unsafe {
        acnh_relay_sync_status(
            root.as_ptr(),
            &mut ready,
            &mut outcome,
            &mut last,
            service.as_mut_ptr(),
            service.len(),
        );
    }
    // SAFETY: the callee NUL-terminates the buffer.
    let service = unsafe { CStr::from_ptr(service.as_ptr()) }.to_string_lossy();
    save_sync_status_from(true, ready, outcome, last, &service, nx_relay_ask_off())
}

/// `nx::plat::save_sync_status`, for the shared C++ host: its `SaveSync` has a `std::string`, so
/// the fields come out separately and the C++ builds the string.
///
/// # Safety
/// Each pointer is null or valid for a write; `service` holds `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_save_sync_status(
    offered: *mut bool,
    ready: *mut c_int,
    outcome: *mut c_int,
    last: *mut i64,
    service: *mut c_char,
    cap: usize,
    can_set_up: *mut bool,
) {
    let status = save_sync_status();
    // SAFETY: each out-pointer is null or valid, and `service` holds `cap` bytes.
    unsafe {
        if !offered.is_null() {
            *offered = status.offered;
        }
        if !ready.is_null() {
            *ready = status.ready;
        }
        if !outcome.is_null() {
            *outcome = status.outcome;
        }
        if !last.is_null() {
            *last = status.last_unix;
        }
        if !can_set_up.is_null() {
            *can_set_up = status.can_set_up;
        }
        if !service.is_null() && cap > 0 {
            let n = status
                .service
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(status.service.len())
                .min(cap - 1);
            std::ptr::copy_nonoverlapping(status.service.as_ptr(), service, n);
            *service.add(n) = 0;
        }
    }
}

/// `nx::plat::save_sync_now`: the Saves page's Sync now, on a worker; false when it did not start.
#[no_mangle]
pub extern "C" fn acnh_platform_save_sync_now() -> bool {
    let Some(root) = env_root() else {
        return false;
    };
    acnh_relay_sync_now(root.as_ptr())
}

/// `nx::plat::save_sync_set_up`: forget Not now (`relay.ask = 0`), so the next start asks again.
#[no_mangle]
pub extern "C" fn acnh_platform_save_sync_set_up() -> bool {
    crate::config::config_set("relay.ask", "");
    crate::config::config_save()
}
