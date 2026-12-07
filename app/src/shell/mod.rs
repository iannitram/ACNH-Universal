//! The Slint launcher shell the desktop binary (`main.rs`) runs. Android opens upstream's
//! Java `Home` instead (#363), so no Android entry point runs it (#784).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::first_run::{route_text, system_relay_setup, FirstRun};
use crate::hub_host::HubController;
use crate::input::{key_nav, poll_nav, DeviceEvent, Devices, Stick};
use crate::play::{Player, Runner, Session};
use crate::relay_setup::{RecheckWhenClosed, RelaySettings};
use crate::ui::{from_slint, to_slint};
use crate::vm::continue_page::Page;
use crate::vm::settings::SettingsVm;
use crate::vm::{ContinuePageVm, Nav};
use crate::MainWindow;
use acnh_core::platform::{AppDirs, Os, Vars};
use acnh_core::{backup, savecard};
use slint::{ComponentHandle, SharedString, Timer, TimerMode, Weak};

mod about;
mod first_run;
mod fleet;
pub mod layout;
mod saves;
mod settings;

use first_run::render_first_run;
use fleet::{close_pairing, show_hub};
use settings::{show_links, show_relay_settings, Links};

/// Platform-resolved configuration needed to start the Slint launcher shell.
#[derive(Debug, Clone)]
pub struct ShellConfig {
    pub vars: Vars,
    pub dirs: AppDirs,
    pub os: Os,
    pub launcher: PathBuf,
    pub picture: PathBuf,
    pub fullscreen: bool,
}

/// The Continue page for this device: its island, its player and its folders.
fn session(config: &ShellConfig) -> acnh_core::Result<Session> {
    let root = config.dirs.data_root();
    let save_dir = acnh_core::saves::save_dir(&root);

    // This device is the installed build; the island's maker comes from the hub's fleet or the
    // card. With the build unknown (no bundle, no game folder), no drift is reported.
    let card = savecard::read_card(&save_dir, &config.picture).ok();
    let here = crate::fleet_report::this_device(&config.dirs, config.os, 0);
    let mut vm = ContinuePageVm::new(card.clone(), here.clone());
    vm.home = config.vars.home.clone();
    if let (Some(card), Some(here)) = (&card, &here) {
        let records = acnh_core::hub::read_fleet(&config.dirs).unwrap_or_default();
        if let Some(by) = crate::fleet_report::saved_by(card, &records, here) {
            vm.set_saved_by(by);
        }
    }

    let backups = acnh_core::saves::backups_dir(&root);
    let builds = crate::build_actions::BuildActions {
        dirs: config.dirs.clone(),
        os: config.os,
    };
    let setup = crate::player_env::player_setup(&builds, &config.launcher)?;
    let level_problem = builds.prepared_level_problem();
    let (program, env) = (setup.program, setup.env);
    // A folder built on a newer CPU needs Prepare again here as much as a missing build does.
    if setup.build_missing || level_problem.is_some() {
        vm.set_build_missing(builds.game_folder().ok().flatten().is_some());
        if let Some(note) = level_problem {
            vm.set_build_note(note);
        }
    }
    let runner = Runner {
        // Save sync as this machine has it set up: the real relay, `RelayOff` (the page says
        // save sync is off and Play goes on without it), or an error that says why.
        relay: crate::relay::system(),
        game: Arc::new(Player { program }),
        save_dir,
        env,
        backup: Arc::new(move |save_dir: &Path| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|since| since.as_secs())
                .unwrap_or(0);
            backup::backup_before_replacing(save_dir, &backups, &backup::stamp(now))?;
            Ok(())
        }),
    };
    let mut session = Session::new(vm, runner, config.picture.clone());
    session.set_build_actions(builds, config.launcher.clone());
    session.set_fleet(config.dirs.clone(), config.os);
    Ok(session)
}

fn render(window: &Weak<MainWindow>, session: &Session, dirs: &AppDirs) {
    if let Some(window) = window.upgrade() {
        settings::reset_when_closed(&window, session);
        let view = session.vm().view();
        saves::render(&window, session, &view, dirs);
        fleet::render(&window, session, &view, dirs);
        window.set_view(to_slint(&view));
    }
}

/// Who takes a press: the open page's own handler, or the Continue page model (which also
/// switches pages).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Continue,
    Saves,
    Fleet,
    Settings,
}

/// Prev/Next go to the Continue page model, which moves between the pages, except while
/// Settings' save sync sign-in pages are open: they take every key, so no page switch.
fn route(page: Page, relay_flow_open: bool, nav: Nav) -> Route {
    let switch = matches!(nav, Nav::Prev | Nav::Next);
    match page {
        Page::Settings if relay_flow_open || !switch => Route::Settings,
        Page::Saves if !switch => Route::Saves,
        Page::Fleet if !switch => Route::Fleet,
        _ => Route::Continue,
    }
}

/// What the Settings page's presses act on besides the session: its save sync rows, and its
/// Steam and hub rows.
struct SettingsParts<'a> {
    relay: &'a mut RelaySettings,
    links: &'a RefCell<Links>,
}

/// Hand a key or pad press to the open page: Saves, Fleet or Settings, else Continue.
fn navigate(
    window: &Weak<MainWindow>,
    session: &mut Session,
    settings: SettingsParts<'_>,
    hub: &mut HubController,
    first: &RefCell<FirstRun>,
    dirs: &AppDirs,
    nav: Nav,
) {
    let SettingsParts { relay, links } = settings;
    match (
        route(session.vm().page(), relay.flow_open(), nav),
        window.upgrade(),
    ) {
        (Route::Saves, _) => saves::navigate(session, dirs, nav),
        (Route::Fleet, Some(window)) => fleet::navigate(&window, session, hub, first, nav),
        (Route::Settings, Some(window)) => {
            settings::navigate(&window, session, relay, links, nav);
        }
        _ => {
            session.nav(nav);
        }
    }
}

/// The Settings page's model: the profile saved in `launcher.ini` (the first run's choice or
/// one picked in Settings), else `detected`, and the saved text size.
fn settings_vm(
    config: &ShellConfig,
    detected: &'static acnh_core::profile::DeviceProfile,
) -> SettingsVm {
    SettingsVm::for_device(
        config.dirs.data_root(),
        &config.dirs.config,
        detected,
        &config.vars.home,
    )
}

/// Start the hub when the launcher opens (`hub_autostart = 1` in `launcher.ini`), on a device
/// that can be a hub. True when the hub is on.
fn start_hub_if_asked(hub: &mut HubController, dirs: &AppDirs) -> bool {
    if hub.available() && !hub.is_on() && crate::hub_host::load_autostart(dirs) {
        hub.toggle();
    }
    hub.is_on()
}

fn window_mode(config: &ShellConfig) -> crate::vm::layout::WindowMode {
    if config.fullscreen {
        crate::vm::layout::WindowMode::FullScreen
    } else {
        crate::vm::layout::WindowMode::Window
    }
}

/// Create the Slint `MainWindow`, attach all view models and input handlers, and run the event
/// loop.
pub fn run(config: ShellConfig) -> Result<(), Box<dyn std::error::Error>> {
    let window = MainWindow::new()?;
    window.window().set_fullscreen(config.fullscreen);
    layout::wire(&window, &config);
    about::set_about(&window);
    let devices = Rc::new(RefCell::new(Devices::default()));
    window.set_input_device(devices.borrow().current() as i32);
    window.on_pointer_used({
        let devices = Rc::clone(&devices);
        let weak = window.as_weak();
        move || {
            devices.borrow_mut().apply(DeviceEvent::Touch);
            if let Some(window) = weak.upgrade() {
                window.set_input_device(devices.borrow().current() as i32);
            }
        }
    });
    let settings = Rc::new(RefCell::new(settings_vm(
        &config,
        crate::vm::settings::detect_this_device(),
    )));
    let (ptbr, speedfix) = settings.borrow().fan_mods()?;
    window.set_ptbr(ptbr);
    window.set_speedfix(speedfix);
    settings::show_settings(&window, &settings.borrow(), window_mode(&config));
    settings::wire_switches(&window, &settings);
    let first = Rc::new(RefCell::new(FirstRun::new(config.vars.clone())));
    let links = Rc::new(RefCell::new(Links::new(
        config.vars.clone(),
        config.dirs.clone(),
        config.os,
    )));
    show_links(&window, &links.borrow().vm);
    settings::wire(&window, &settings, &links, &first, config.os);
    let relay = Rc::new(RefCell::new(RelaySettings::new(system_relay_setup())));
    settings::wire_relay(&window, &relay);
    let hub = Rc::new(RefCell::new(HubController::new(
        config.dirs.clone(),
        config.os,
    )));
    start_hub_if_asked(&mut hub.borrow_mut(), &config.dirs);
    show_hub(&window, &hub.borrow());
    window.set_first_run_open(first.borrow().needed());
    render_first_run(&window.as_weak(), &mut first.borrow_mut());
    first_run::wire(&window, &first, &relay);
    if let Ok(image) = image::open(&config.picture) {
        let rgba = image.into_rgba8();
        let pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
        );
        window.set_card_picture(slint::Image::from_rgba8(pixels));
    }
    let session = Rc::new(RefCell::new(session(&config)?));
    let dirs = config.dirs;
    render(&window.as_weak(), &session.borrow(), &dirs);

    saves::wire(&window, &session, &dirs);
    fleet::wire(&window, &session, &hub, &first, &dirs);

    window.on_clicked({
        let weak = window.as_weak();
        let session = Rc::clone(&session);
        let dirs = dirs.clone();
        move |target| {
            if weak
                .upgrade()
                .is_some_and(|window| window.get_first_run_open() || window.get_relay_flow_open())
            {
                return;
            }
            let mut session = session.borrow_mut();
            session.click(from_slint(target));
            render(&weak, &session, &dirs);
        }
    });

    window.on_key({
        let devices = Rc::clone(&devices);
        let weak = window.as_weak();
        let first = Rc::clone(&first);
        let relay = Rc::clone(&relay);
        let links = Rc::clone(&links);
        let hub = Rc::clone(&hub);
        let session = Rc::clone(&session);
        let dirs = dirs.clone();
        move |text: SharedString| {
            devices.borrow_mut().apply(DeviceEvent::Keyboard);
            if let Some(window) = weak.upgrade() {
                window.set_input_device(devices.borrow().current() as i32);
            }
            // A text field takes its keys first: letters and digits, Space, Backspace, Enter
            // and Esc, before the controller map sees them.
            let first_open = weak.upgrade().is_some_and(|w| w.get_first_run_open());
            {
                let mut first = first.borrow_mut();
                let mut relay = relay.borrow_mut();
                if route_text(&mut first, first_open, &mut relay, &text) {
                    if first_open {
                        render_first_run(&weak, &mut first);
                    } else if let Some(window) = weak.upgrade() {
                        show_relay_settings(&window, &relay);
                    }
                    return true;
                }
            }
            if first_open && first_run::key(&weak, &mut first.borrow_mut(), &text) {
                return true;
            }
            let Some(nav) = key_nav(&text) else {
                return false;
            };
            if nav == Nav::Quit {
                quit_when_idle(&weak, &session.borrow());
                return true;
            }
            if weak.upgrade().is_some_and(|w| w.get_first_run_open()) {
                let mut first = first.borrow_mut();
                first.nav(nav);
                render_first_run(&weak, &mut first);
                return true;
            }
            let mut session = session.borrow_mut();
            let mut relay = relay.borrow_mut();
            navigate(
                &weak,
                &mut session,
                SettingsParts {
                    relay: &mut relay,
                    links: &links,
                },
                &mut hub.borrow_mut(),
                &first,
                &dirs,
                nav,
            );
            if let Some(window) = weak.upgrade() {
                show_relay_settings(&window, &relay);
            }
            render(&weak, &session, &dirs);
            true
        }
    });

    let close_session = Rc::clone(&session);
    // Every frame: the gamepad's presses go in, and what the running job reported comes out.
    let mut gilrs = gilrs::Gilrs::new().ok();
    let mut stick = Stick::default();
    let timer = Timer::default();
    let weak = window.as_weak();
    let mut was_first_open = window.get_first_run_open();
    let mut was_settings_open = false;
    let mut recheck = RecheckWhenClosed::default();
    let mut fleet_tick = 0_u32;
    timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
        let mut navs = match gilrs.as_mut() {
            Some(gilrs) => poll_nav(gilrs, &mut stick, &mut devices.borrow_mut()),
            None => Vec::new(),
        };
        // Presses on a pad belong to this window only while it has the focus; the events are
        // still drained above so they do not pile up.
        if !weak.upgrade().is_some_and(|w| w.get_window_focused()) {
            navs.clear();
        }
        if navs.contains(&Nav::Quit) {
            navs.retain(|nav| *nav != Nav::Quit);
            quit_when_idle(&weak, &session.borrow());
        }
        if let Some(window) = weak.upgrade() {
            window.set_input_device(devices.borrow().current() as i32);
        }
        let first_open = weak.upgrade().is_some_and(|w| w.get_first_run_open());
        if first_open {
            let mut first = first.borrow_mut();
            for nav in &navs {
                first.nav(*nav);
            }
            if first.pump() || !navs.is_empty() {
                render_first_run(&weak, &mut first);
            }
        }
        // Pairing opened from a page (Fleet's Pair a device) ended: the page shows again. It is
        // not the end of the first run, so nothing is refreshed for it.
        let pairing_closed = close_pairing(&weak, &mut first.borrow_mut(), &hub.borrow());
        if pairing_closed {
            // Settings' Pair with a hub: the page shows the hub the pairing recorded.
            links.borrow_mut().after_pairing();
            if let Some(window) = weak.upgrade() {
                show_links(&window, &links.borrow().vm);
            }
        }
        let mut session = session.borrow_mut();
        let now_open = weak.upgrade().is_some_and(|w| w.get_first_run_open());
        if was_first_open && !now_open && !pairing_closed {
            session.refresh_after_first_run();
        }
        was_first_open = now_open;
        let mut relay = relay.borrow_mut();
        if !first_open {
            for nav in &navs {
                navigate(
                    &weak,
                    &mut session,
                    SettingsParts {
                        relay: &mut relay,
                        links: &links,
                    },
                    &mut hub.borrow_mut(),
                    &first,
                    &dirs,
                    *nav,
                );
            }
        }
        let settings_open = session.vm().settings_open();
        if settings_open && !was_settings_open {
            relay.refresh();
            links.borrow_mut().refresh();
            if let Some(window) = weak.upgrade() {
                show_links(&window, &links.borrow().vm);
            }
        }
        let relay_changed = relay.pump();
        // Settings set save sync up or turned it off: Continue checks it again once Settings
        // has closed, so Back is never held up by the check.
        if recheck.update(settings_open, relay.take_changed()) {
            session.recheck_status();
        }
        if (settings_open != was_settings_open
            || relay_changed
            || (!navs.is_empty() && !first_open))
            && (settings_open || relay.flow_open() || was_settings_open)
        {
            if let Some(window) = weak.upgrade() {
                show_relay_settings(&window, &relay);
            }
        }
        was_settings_open = settings_open;
        fleet_tick = fleet_tick.wrapping_add(1);
        let refresh_fleet = fleet_tick.is_multiple_of(60)
            && weak
                .upgrade()
                .is_some_and(|window| window.get_view().fleet_open);
        if refresh_fleet || (!navs.is_empty() && session.vm().fleet_open()) {
            if let Some(window) = weak.upgrade() {
                show_hub(&window, &hub.borrow());
            }
        }
        if session.pump() || !navs.is_empty() || refresh_fleet {
            render(&weak, &session, &dirs);
        }
    });

    window
        .window()
        .on_close_requested(move || close_response(close_session.try_borrow().ok().as_deref()));

    window.run()?;
    Ok(())
}

/// What closing the window does: while a job runs (the game, its exit push, a sync) the
/// window stays so the process lives until the job has reported; a session that cannot be
/// looked at counts as busy.
fn close_response(session: Option<&Session>) -> slint::CloseRequestResponse {
    match session {
        Some(session) if session.may_close() => slint::CloseRequestResponse::HideWindow,
        _ => slint::CloseRequestResponse::KeepWindowShown,
    }
}

/// A pad's Quit (Select) closes the launcher when nothing runs, the same as the close button.
fn quit_when_idle(window: &Weak<MainWindow>, session: &Session) {
    if close_response(Some(session)) == slint::CloseRequestResponse::HideWindow {
        if let Some(window) = window.upgrade() {
            window.hide().ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_start_with_the_saved_profile() {
        let root = tempfile::tempdir().unwrap();
        let vars = Vars {
            home: root.path().into(),
            data: root.path().join("data"),
            config: root.path().join("config"),
        };
        let dirs = AppDirs::new(&vars);
        let config = ShellConfig {
            vars,
            dirs: dirs.clone(),
            os: Os::current(),
            launcher: PathBuf::new(),
            picture: PathBuf::new(),
            fullscreen: true,
        };
        let desktop = acnh_core::profile::by_id("desktop").unwrap();
        // Nothing saved yet: the detected profile.
        assert_eq!(settings_vm(&config, desktop).profile().id, "desktop");
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(
            dirs.config.join("launcher.ini"),
            "profile = amd-handheld
text_size = larger
",
        )
        .unwrap();
        let vm = settings_vm(&config, desktop);
        assert_eq!(vm.profile().id, "amd-handheld");
        assert_eq!(vm.text_size(), crate::vm::layout::TextSize::Larger);
        assert!(!vm
            .data_folder_text()
            .contains(&root.path().display().to_string()));
        assert_eq!(
            window_mode(&config),
            crate::vm::layout::WindowMode::FullScreen
        );
    }

    #[test]
    fn the_hub_starts_with_the_launcher_only_when_asked() {
        let root = tempfile::tempdir().unwrap();
        let dirs = AppDirs {
            config: root.path().join("config"),
            data: root.path().join("data"),
        };
        let loopback = |os| {
            HubController::with(
                dirs.clone(),
                os,
                Box::new(|| Some("127.0.0.1".parse().unwrap())),
                Box::new(|| None),
                false,
            )
        };
        // Off by default.
        let mut hub = loopback(Os::Mac);
        assert!(!start_hub_if_asked(&mut hub, &dirs));
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(
            dirs.config.join("launcher.ini"),
            "hub_autostart = 1
",
        )
        .unwrap();
        assert!(start_hub_if_asked(&mut hub, &dirs));
        assert!(hub.is_on());
        hub.toggle();
        // A device that cannot be a hub never starts one.
        let mut phone = loopback(Os::Android);
        assert!(!start_hub_if_asked(&mut phone, &dirs));
    }

    #[test]
    fn a_session_that_cannot_be_looked_at_keeps_the_window() {
        assert_eq!(
            close_response(None),
            slint::CloseRequestResponse::KeepWindowShown
        );
    }
}

#[cfg(test)]
mod route_tests {
    use super::{route, Page, Route};
    use crate::vm::Nav;

    #[test]
    fn prev_and_next_go_to_the_page_model_unless_sign_in_is_open() {
        for nav in [Nav::Prev, Nav::Next] {
            for page in [
                Page::Continue,
                Page::Saves,
                Page::Fleet,
                Page::Settings,
                Page::About,
            ] {
                assert_eq!(route(page, false, nav), Route::Continue, "{page:?}");
            }
            // The save sync sign-in pages take every key, Prev/Next included.
            assert_eq!(route(Page::Settings, true, nav), Route::Settings);
        }
    }

    #[test]
    fn other_presses_go_to_the_open_page() {
        for nav in [
            Nav::Up,
            Nav::Down,
            Nav::Left,
            Nav::Right,
            Nav::Accept,
            Nav::Back,
        ] {
            assert_eq!(route(Page::Saves, false, nav), Route::Saves);
            assert_eq!(route(Page::Fleet, false, nav), Route::Fleet);
            assert_eq!(route(Page::Settings, false, nav), Route::Settings);
            assert_eq!(route(Page::Settings, true, nav), Route::Settings);
            assert_eq!(route(Page::About, false, nav), Route::Continue);
            assert_eq!(route(Page::Continue, false, nav), Route::Continue);
        }
    }
}
