//! The Slint launcher shell the desktop binary (`main.rs`) runs. Android opens upstream's
//! Java `Home` instead (#363), so no Android entry point runs it (#784).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::first_run::{system_relay_setup, FirstRun};
use crate::hub_host::HubController;
use crate::input::Devices;
use crate::play::{Player, Runner, Session};
use crate::relay_setup::RelaySettings;
use crate::ui::to_slint;
use crate::vm::settings::SettingsVm;
use crate::vm::ContinuePageVm;
use crate::MainWindow;
use acnh_core::platform::{AppDirs, Os, Vars};
use acnh_core::{backup, savecard};
use slint::{ComponentHandle, Weak};

mod about;
mod first_run;
mod fleet;
mod frame_loop;
mod input_wiring;
pub mod layout;
mod saves;
mod settings;

use first_run::render_first_run;
use fleet::show_hub;
use settings::{show_links, Links};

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

/// Shared UI-thread controller handles wired across keyboard/pointer callbacks (`input_wiring`)
/// and the 16 ms gamepad/worker frame pump (`frame_loop`).
#[derive(Clone)]
struct ShellHandles {
    devices: Rc<RefCell<Devices>>,
    first: Rc<RefCell<FirstRun>>,
    relay: Rc<RefCell<RelaySettings>>,
    links: Rc<RefCell<Links>>,
    hub: Rc<RefCell<HubController>>,
    session: Rc<RefCell<Session>>,
    dirs: AppDirs,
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

/// Load the cached island passport picture into `MainWindow` when present on disk.
fn load_card_picture(window: &MainWindow, picture: &Path) {
    if let Ok(image) = image::open(picture) {
        let rgba = image.into_rgba8();
        let pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
        );
        window.set_card_picture(slint::Image::from_rgba8(pixels));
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
    load_card_picture(&window, &config.picture);

    let session = Rc::new(RefCell::new(session(&config)?));
    let dirs = config.dirs;
    render(&window.as_weak(), &session.borrow(), &dirs);
    saves::wire(&window, &session, &dirs);
    fleet::wire(&window, &session, &hub, &first, &dirs);

    let handles = ShellHandles {
        devices,
        first,
        relay,
        links,
        hub,
        session: Rc::clone(&session),
        dirs,
    };
    input_wiring::wire(&window, &handles);
    let _timer = frame_loop::start(&window, handles);

    window
        .window()
        .on_close_requested(move || close_response(session.try_borrow().ok().as_deref()));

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
            "profile = amd-handheld\ntext_size = larger\n",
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
        std::fs::write(dirs.config.join("launcher.ini"), "hub_autostart = 1\n").unwrap();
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
