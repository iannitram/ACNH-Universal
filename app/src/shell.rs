//! Shared Slint launcher shell used by both the desktop binary (`main.rs`) and the
//! Android `NativeActivity` entry point (`android_launcher.rs`).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::first_run::{route_text, system_relay_setup, FirstRun};
use crate::hub_host::HubController;
use crate::input::{key_nav, poll_nav, DeviceEvent, Devices, Stick};
use crate::play::{Player, Runner, Session};
use crate::relay_setup::{PageView, RecheckWhenClosed, RelaySettings};
use crate::ui::{from_slint, to_slint};
use crate::vm::fleet::FleetVm;
use crate::vm::saves::{SavesStep, SavesVm, PAGE_ROWS};
use crate::vm::settings::{move_in, settings_rows, RelayRows, SettingsFocus, SettingsVm};
use crate::vm::{AboutVm, ContinuePageVm, Nav};
use crate::{CreditEntry, FixEntry, FleetEntry, MainWindow, SettingsControl};
use acnh_core::platform::{AppDirs, Os, Vars};
use acnh_core::{backup, savecard, saves};
use slint::{ComponentHandle, SharedString, Timer, TimerMode, Weak};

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
    let save_dir = saves::save_dir(&root);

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

    let backups = saves::backups_dir(&root);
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
        if !session.vm().settings_open() && window.get_view().settings_open {
            window.set_settings_focus(SettingsControl::Ptbr);
            window.set_settings_error(SharedString::default());
        }
        let view = session.vm().view();
        window.set_saves_relay(view.saves_relay.as_str().into());
        window.set_saves_sync_enabled(view.sync_now);
        if view.saves_open {
            let saves = SavesVm::new(dirs.data_root());
            window.set_saves_island(saves.island_card().text.into());
            let (backups, message) = match saves.backups() {
                Ok(backups) if backups.is_empty() => (backups, "No backups yet."),
                Ok(backups) => (backups, ""),
                Err(_) => (Vec::new(), "Could not read backups."),
            };
            let mut cursor = session.saves().clone();
            cursor.clamp(backups.len());
            let offset = cursor.offset;
            window.set_saves_has_previous(offset > 0);
            window.set_saves_has_next(offset + PAGE_ROWS < backups.len());
            window.set_saves_position(if backups.len() > PAGE_ROWS {
                format!(
                    "Showing {}–{} of {}",
                    offset + 1,
                    (offset + PAGE_ROWS).min(backups.len()),
                    backups.len()
                )
                .into()
            } else {
                "".into()
            });
            let rows: Vec<SharedString> = backups
                .into_iter()
                .skip(offset)
                .take(PAGE_ROWS)
                .map(|name| crate::vm::saves::when(&name).into())
                .collect();
            window.set_saves_backups(slint::ModelRc::new(slint::VecModel::from(rows)));
            window.set_saves_message(message.into());
            window.set_saves_selected(cursor.shown_row().map_or(-1, |row| row as i32));
            window.set_saves_note(cursor.note().into());
        }
        if view.fleet_open {
            if !window.get_view().fleet_open {
                window.set_fleet_offset(0);
            }
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|v| v.as_secs())
                .unwrap_or(0);
            let fleet = FleetVm::load(dirs, session.vm().this_device.as_ref(), now);
            let max = fleet.rows.len().saturating_sub(3);
            let offset = (window.get_fleet_offset().max(0) as usize).min(max);
            window.set_fleet_offset(offset as i32);
            window.set_fleet_has_previous(offset > 0);
            window.set_fleet_has_next(offset < max);
            let entries: Vec<FleetEntry> = fleet
                .rows
                .iter()
                .skip(offset)
                .take(3)
                .map(|row| FleetEntry {
                    device: row.device.as_str().into(),
                    details: row.details.as_str().into(),
                    status: row.status.as_str().into(),
                    drifting: row.drifting,
                })
                .collect();
            window.set_fleet_rows(slint::ModelRc::new(slint::VecModel::from(entries)));
            window.set_fleet_message(fleet.message.into());
            window.set_fleet_comparison(fleet.comparison.into());
            window.set_fleet_position(if fleet.rows.len() > 3 {
                format!(
                    "Showing {}–{} of {}",
                    offset + 1,
                    (offset + 3).min(fleet.rows.len()),
                    fleet.rows.len()
                )
                .into()
            } else {
                "".into()
            });
        }
        window.set_view(to_slint(&view));
    }
}

fn to_focus(control: SettingsControl) -> SettingsFocus {
    match control {
        SettingsControl::Ptbr => SettingsFocus::Ptbr,
        SettingsControl::Speedfix => SettingsFocus::Speedfix,
        SettingsControl::RelaySignIn => SettingsFocus::RelaySignIn,
        SettingsControl::RelayOff => SettingsFocus::RelayOff,
        SettingsControl::Back => SettingsFocus::Back,
    }
}

fn to_control(focus: SettingsFocus) -> SettingsControl {
    match focus {
        SettingsFocus::Ptbr => SettingsControl::Ptbr,
        SettingsFocus::Speedfix => SettingsControl::Speedfix,
        SettingsFocus::RelaySignIn => SettingsControl::RelaySignIn,
        SettingsFocus::RelayOff => SettingsControl::RelayOff,
        SettingsFocus::Back => SettingsControl::Back,
    }
}

fn move_settings_focus(focus: SettingsControl, nav: Nav, relay: RelayRows) -> SettingsControl {
    to_control(move_in(&settings_rows(relay), to_focus(focus), nav))
}

/// Do what a press or click on the Saves page asked for.
fn saves_step(session: &mut Session, saves: &SavesVm, step: SavesStep) {
    match step {
        SavesStep::Stay => {}
        SavesStep::Close => {
            session.nav(Nav::Back);
        }
        // Accept on the buttons presses the highlighted one: Sync now when it can run,
        // otherwise Back.
        SavesStep::Buttons => {
            let sync = session.vm().view().sync_now;
            session.nav(if sync { Nav::Accept } else { Nav::Back });
        }
        SavesStep::Restore(name) => {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|since| since.as_secs())
                .unwrap_or(0);
            session.restore(saves, &name, now);
        }
    }
}

fn navigate(
    window: &Weak<MainWindow>,
    session: &mut Session,
    relay: &mut RelaySettings,
    hub: &mut HubController,
    dirs: &AppDirs,
    nav: Nav,
) {
    if session.vm().saves_open() {
        if session.vm().busy() {
            return;
        }
        let saves = SavesVm::new(dirs.data_root());
        let backups = saves.backups().unwrap_or_default();
        let step = session.saves_mut().nav(&backups, nav);
        saves_step(session, &saves, step);
        return;
    }
    if let Some(window) = window.upgrade().filter(|_| session.vm().fleet_open()) {
        // On a machine that can be a hub, Accept turns the hub on or off; Back closes the page.
        if nav == Nav::Accept && hub.available() {
            hub.toggle();
            show_hub(&window, hub);
            return;
        }
        // The row count is reflected by the existing previous/next flags.
        let offset = window.get_fleet_offset().max(0) as usize;
        let rows = if window.get_fleet_has_next() {
            offset + 4
        } else {
            offset + 3
        };
        let (offset, close) = crate::vm::fleet::navigate(offset, rows, nav);
        window.set_fleet_offset(offset as i32);
        if close {
            session.nav(Nav::Back);
        }
        return;
    }
    let Some(window) = window.upgrade().filter(|_| session.vm().settings_open()) else {
        session.nav(nav);
        return;
    };
    if relay.flow_open() {
        // The save sync pages are on top of Settings: they take every key.
        relay.nav(nav);
        return;
    }
    let focus = window.get_settings_focus();
    if nav == Nav::Accept {
        match focus {
            SettingsControl::Ptbr => window.invoke_set_ptbr(!window.get_ptbr()),
            SettingsControl::Speedfix => window.invoke_set_speedfix(!window.get_speedfix()),
            SettingsControl::RelaySignIn => relay.press_sign_in(),
            SettingsControl::RelayOff => relay.press_turn_off(),
            SettingsControl::Back => {
                session.nav(Nav::Back);
            }
        }
    } else if nav == Nav::Back {
        session.nav(nav);
    } else {
        relay.cancel_confirm();
        window.set_settings_focus(move_settings_focus(focus, nav, relay.vm.rows()));
    }
}

fn save_fan_mod(window: &MainWindow, settings: &SettingsVm, control: SettingsControl, value: bool) {
    let key = match control {
        SettingsControl::Ptbr => "mods.ptbr",
        SettingsControl::Speedfix => "mods.speedfix",
        SettingsControl::RelaySignIn | SettingsControl::RelayOff | SettingsControl::Back => return,
    };
    let saved = settings
        .set_value(key, if value { "1" } else { "0" })
        .is_ok();
    let shown = if saved { value } else { !value };
    if control == SettingsControl::Ptbr {
        window.set_ptbr(shown);
    } else {
        window.set_speedfix(shown);
    }
    window.set_settings_focus(control);
    window.set_settings_error(if saved {
        SharedString::default()
    } else {
        "Could not save the setting. Check that config.ini is writable.".into()
    });
}

fn render_first_run(window: &Weak<MainWindow>, first: &mut FirstRun) {
    let Some(window) = window.upgrade() else {
        return;
    };
    if first.done() {
        match first.complete() {
            Ok(()) => {
                window.set_first_run_open(false);
                return;
            }
            Err(_) => first.vm.message = "Could not save setup state.".into(),
        }
    }
    draw_page(&window, first.page());
}

fn draw_page(window: &MainWindow, page: PageView) {
    window.set_first_run_heading(page.heading.as_str().into());
    window.set_first_run_title(page.title.as_str().into());
    window.set_first_run_choice(
        page.options
            .get(page.focus)
            .map(String::as_str)
            .unwrap_or("")
            .into(),
    );
    window.set_first_run_position(if page.options.is_empty() {
        "".into()
    } else {
        format!("{} of {}", page.focus + 1, page.options.len()).into()
    });
    window.set_first_run_busy(page.busy);
    window.set_first_run_message(page.message.as_str().into());
    window.set_first_run_cancel_available(page.cancel_available);
    window.set_first_run_keypad(page.keypad);
    window.set_first_run_columns(page.columns as i32);
    window.set_first_run_editor(page.editor);
    window.set_first_run_focus_index(page.focus as i32);
    let choices: Vec<SharedString> = page.options.into_iter().map(Into::into).collect();
    window.set_first_run_choices(slint::ModelRc::new(slint::VecModel::from(choices)));
    window.set_first_run_progress(page.progress);
}

/// The Fleet page's hub row: on or off, the generated pairing code, who is paired.
fn show_hub(window: &MainWindow, hub: &HubController) {
    let view = hub.view();
    window.set_hub_available(view.available);
    window.set_hub_line(view.line.into());
    window.set_hub_code(view.code.into());
    window.set_hub_button(view.button.into());
}

/// Show Settings' save sync rows, and its sign-in pages while they are open.
fn show_relay_settings(window: &MainWindow, relay: &RelaySettings) {
    let vm = &relay.vm;
    window.set_settings_relay_available(vm.available);
    window.set_settings_relay_summary(vm.summary().into());
    window.set_settings_relay_sign_in(vm.sign_in_label().into());
    window.set_settings_relay_has_off(vm.account.is_some());
    window.set_settings_relay_off(vm.turn_off_label().into());
    window.set_settings_relay_message(vm.message.as_str().into());
    // A row that went away (Turn off save sync) must not keep the focus.
    if vm.account.is_none() && window.get_settings_focus() == SettingsControl::RelayOff {
        window.set_settings_focus(SettingsControl::RelaySignIn);
    }
    let page = relay.page().filter(|_| !window.get_first_run_open());
    window.set_relay_flow_open(page.is_some());
    if let Some(page) = page {
        draw_page(window, page);
    }
}

fn set_about(window: &MainWindow) {
    let about = AboutVm::new();
    let upstream = about.upstream();
    window.set_about_upstream(format!("{} ({})", upstream.name, upstream.licence).into());
    window.set_about_slint_notice(about.slint_notice().into());
    let credits: Vec<CreditEntry> = about
        .credits()
        .iter()
        .map(|c| CreditEntry {
            name: c.name.into(),
            licence: c.licence.into(),
            role: c.role.into(),
        })
        .collect();
    window.set_about_credits(slint::ModelRc::new(slint::VecModel::from(credits)));
    let fixes: Vec<FixEntry> = about
        .offered_fixes()
        .into_iter()
        .map(|f| FixEntry {
            title: f.title.as_str().into(),
            link: f.link.as_str().into(),
        })
        .collect();
    window.set_about_fixes(slint::ModelRc::new(slint::VecModel::from(fixes)));
}

/// Per-frame hook that polls platform-specific navigation events (e.g. Android `KeyEvent`s).
pub type ExtraNav = Box<dyn FnMut(&mut Devices) -> Vec<Nav>>;

/// Create the Slint `MainWindow`, attach all view models and input handlers, and run the event
/// loop. `extra_nav` is polled each frame alongside `gilrs` (used on Android for controller
/// `KeyEvent`s from `android-activity`).
pub fn run(config: ShellConfig, mut extra_nav: ExtraNav) -> Result<(), Box<dyn std::error::Error>> {
    let window = MainWindow::new()?;
    window.window().set_fullscreen(config.fullscreen);
    set_about(&window);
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
    window.on_set_ptbr({
        let settings = Rc::clone(&settings);
        let weak = window.as_weak();
        move |value| {
            if let Some(window) = weak.upgrade() {
                save_fan_mod(&window, &settings, SettingsControl::Ptbr, value);
            }
        }
    });
    window.on_set_speedfix({
        let settings = Rc::clone(&settings);
        let weak = window.as_weak();
        move |value| {
            if let Some(window) = weak.upgrade() {
                save_fan_mod(&window, &settings, SettingsControl::Speedfix, value);
            }
        }
    });
    let relay = Rc::new(RefCell::new(RelaySettings::new(system_relay_setup())));
    window.on_settings_relay_activate({
        let relay = Rc::clone(&relay);
        let weak = window.as_weak();
        move |control| {
            let mut relay = relay.borrow_mut();
            match control {
                SettingsControl::RelaySignIn => relay.press_sign_in(),
                SettingsControl::RelayOff => relay.press_turn_off(),
                _ => {}
            }
            if let Some(window) = weak.upgrade() {
                window.set_settings_focus(control);
                show_relay_settings(&window, &relay);
            }
        }
    });
    let hub = Rc::new(RefCell::new(HubController::new(
        config.dirs.clone(),
        config.os,
    )));
    window.on_hub_toggle({
        let hub = Rc::clone(&hub);
        let weak = window.as_weak();
        move || {
            let mut hub = hub.borrow_mut();
            hub.toggle();
            if let Some(window) = weak.upgrade() {
                show_hub(&window, &hub);
            }
        }
    });
    show_hub(&window, &hub.borrow());
    let first = Rc::new(RefCell::new(FirstRun::new(config.vars.clone())));
    window.set_first_run_open(first.borrow().needed());
    render_first_run(&window.as_weak(), &mut first.borrow_mut());
    window.on_first_run_choose({
        let first = Rc::clone(&first);
        let relay = Rc::clone(&relay);
        let weak = window.as_weak();
        move |index| {
            if weak.upgrade().is_some_and(|w| !w.get_first_run_open()) {
                let mut relay = relay.borrow_mut();
                relay.click(index as usize);
                if let Some(window) = weak.upgrade() {
                    show_relay_settings(&window, &relay);
                }
                return;
            }
            let mut first = first.borrow_mut();
            first.click(index as usize);
            render_first_run(&weak, &mut first);
        }
    });
    window.on_first_run_nav({
        let first = Rc::clone(&first);
        let relay = Rc::clone(&relay);
        let weak = window.as_weak();
        move |index| {
            let nav = match index {
                0 => Nav::Up,
                1 => Nav::Down,
                2 => Nav::Accept,
                _ => Nav::Back,
            };
            if weak.upgrade().is_some_and(|w| !w.get_first_run_open()) {
                let mut relay = relay.borrow_mut();
                relay.nav(nav);
                if let Some(window) = weak.upgrade() {
                    show_relay_settings(&window, &relay);
                }
                return;
            }
            let mut first = first.borrow_mut();
            first.nav(nav);
            render_first_run(&weak, &mut first);
        }
    });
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

    window.on_saves_scroll({
        let weak = window.as_weak();
        let session = Rc::clone(&session);
        let dirs = dirs.clone();
        move |delta| {
            let mut session = session.borrow_mut();
            let len = SavesVm::new(dirs.data_root())
                .backups()
                .map_or(0, |backups| backups.len());
            session.saves_mut().scroll(len, delta as isize);
            render(&weak, &session, &dirs);
        }
    });

    window.on_saves_row_clicked({
        let weak = window.as_weak();
        let session = Rc::clone(&session);
        let dirs = dirs.clone();
        move |shown| {
            let mut session = session.borrow_mut();
            if session.vm().busy() {
                return;
            }
            let saves = SavesVm::new(dirs.data_root());
            let backups = saves.backups().unwrap_or_default();
            let step = session
                .saves_mut()
                .click_row(&backups, shown.max(0) as usize);
            saves_step(&mut session, &saves, step);
            render(&weak, &session, &dirs);
        }
    });

    window.on_saves_sync_now({
        let weak = window.as_weak();
        let session = Rc::clone(&session);
        let dirs = dirs.clone();
        move || {
            let mut session = session.borrow_mut();
            session.sync_now();
            render(&weak, &session, &dirs);
        }
    });

    window.on_fleet_scroll({
        let weak = window.as_weak();
        let session = Rc::clone(&session);
        let dirs = dirs.clone();
        move |delta| {
            if let Some(window) = weak.upgrade() {
                window.set_fleet_offset(window.get_fleet_offset().saturating_add(delta).max(0));
                render(&weak, &session.borrow(), &dirs);
            }
        }
    });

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
            if first_open {
                let mut first = first.borrow_mut();
                if first.vm.step == crate::vm::first_run::Step::Pair && !first.vm.busy {
                    if text.starts_with(char::from(slint::platform::Key::Backspace)) {
                        first.vm.activate(10);
                        render_first_run(&weak, &mut first);
                        return true;
                    }
                    if let Some(digit) = text.chars().next().and_then(|c| c.to_digit(10)) {
                        first.vm.activate(digit as usize);
                        render_first_run(&weak, &mut first);
                        return true;
                    }
                }
                if first.vm.step == crate::vm::first_run::Step::EnterAddress && !first.vm.busy {
                    if text.starts_with(char::from(slint::platform::Key::Backspace)) {
                        first.vm.delete_address();
                        render_first_run(&weak, &mut first);
                        return true;
                    }
                    if let Some(c) = text
                        .chars()
                        .next()
                        .filter(|c| c.is_ascii_hexdigit() || matches!(c, '.' | ':'))
                    {
                        first.vm.insert_address(c);
                        render_first_run(&weak, &mut first);
                        return true;
                    }
                }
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
        navs.extend(extra_nav(&mut devices.borrow_mut()));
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

    #[test]
    fn settings_focus_reaches_both_switches_and_back() {
        use SettingsControl::{Back, Ptbr, Speedfix};

        let none = RelayRows::Hidden;
        assert_eq!(move_settings_focus(Ptbr, Nav::Down, none), Speedfix);
        assert_eq!(move_settings_focus(Speedfix, Nav::Down, none), Back);
        assert_eq!(move_settings_focus(Back, Nav::Down, none), Back);
        assert_eq!(move_settings_focus(Back, Nav::Up, none), Speedfix);
        assert_eq!(move_settings_focus(Speedfix, Nav::Up, none), Ptbr);
    }

    #[test]
    fn settings_focus_reaches_the_save_sync_rows() {
        use SettingsControl::{Back, RelayOff, RelaySignIn, Speedfix};

        let set_up = RelayRows::SignInAndOff;
        assert_eq!(
            move_settings_focus(Speedfix, Nav::Down, set_up),
            RelaySignIn
        );
        assert_eq!(
            move_settings_focus(RelaySignIn, Nav::Down, set_up),
            RelayOff
        );
        assert_eq!(move_settings_focus(RelayOff, Nav::Down, set_up), Back);
        assert_eq!(move_settings_focus(Back, Nav::Up, set_up), RelayOff);
        // Save sync off has no Turn off row.
        assert_eq!(
            move_settings_focus(RelaySignIn, Nav::Down, RelayRows::SignIn),
            Back
        );
    }
}
