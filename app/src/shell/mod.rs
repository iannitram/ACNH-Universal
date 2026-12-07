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
use fleet::show_hub;
use settings::show_relay_settings;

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

/// Hand a key or pad press to the open page: Saves, Fleet or Settings, else Continue.
fn navigate(
    window: &Weak<MainWindow>,
    session: &mut Session,
    relay: &mut RelaySettings,
    hub: &mut HubController,
    dirs: &AppDirs,
    nav: Nav,
) {
    if session.vm().saves_open() {
        saves::navigate(session, dirs, nav);
        return;
    }
    if let Some(window) = window.upgrade().filter(|_| session.vm().fleet_open()) {
        fleet::navigate(&window, session, hub, nav);
        return;
    }
    let Some(window) = window.upgrade().filter(|_| session.vm().settings_open()) else {
        session.nav(nav);
        return;
    };
    settings::navigate(&window, session, relay, nav);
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
    let settings = Rc::new(SettingsVm::new(
        config.dirs.data_root(),
        &acnh_core::profile::builtin()[2],
    ));
    let (ptbr, speedfix) = settings.fan_mods()?;
    window.set_ptbr(ptbr);
    window.set_speedfix(speedfix);
    settings::wire_switches(&window, &settings);
    let relay = Rc::new(RefCell::new(RelaySettings::new(system_relay_setup())));
    settings::wire_relay(&window, &relay);
    let hub = Rc::new(RefCell::new(HubController::new(
        config.dirs.clone(),
        config.os,
    )));
    fleet::wire_hub(&window, &hub);
    show_hub(&window, &hub.borrow());
    let first = Rc::new(RefCell::new(FirstRun::new(config.vars.clone())));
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
    fleet::wire_scroll(&window, &session, &dirs);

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
                &mut relay,
                &mut hub.borrow_mut(),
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
        let mut session = session.borrow_mut();
        let now_open = weak.upgrade().is_some_and(|w| w.get_first_run_open());
        if was_first_open && !now_open {
            session.refresh_after_first_run();
        }
        was_first_open = now_open;
        let mut relay = relay.borrow_mut();
        if !first_open {
            for nav in &navs {
                navigate(
                    &weak,
                    &mut session,
                    &mut relay,
                    &mut hub.borrow_mut(),
                    &dirs,
                    *nav,
                );
            }
        }
        let settings_open = session.vm().settings_open();
        if settings_open && !was_settings_open {
            relay.refresh();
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
    fn a_session_that_cannot_be_looked_at_keeps_the_window() {
        assert_eq!(
            close_response(None),
            slint::CloseRequestResponse::KeepWindowShown
        );
    }
}
