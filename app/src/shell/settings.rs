//! The Settings page: the device profile, resolution and frame cap, the fan mod switches, the
//! text size, the data folder, Add to Steam, the hub rows, the save sync rows and their sign-in
//! pages, and the focus that moves between them.

use std::cell::RefCell;
use std::rc::Rc;

use crate::first_run::FirstRun;
use crate::play::Session;
use crate::relay_setup::RelaySettings;
use crate::vm::layout::WindowMode;
use crate::vm::settings::{
    file_manager, move_in, settings_rows, LinkAction, LinkRows, RelayRows, SettingsFocus,
    SettingsLinks, SettingsVm, SteamState,
};
use crate::vm::Nav;
use crate::{MainWindow, SettingsControl};
use acnh_core::platform::{AppDirs, Os, Vars};
use slint::{ComponentHandle, SharedString};

fn to_focus(control: SettingsControl) -> SettingsFocus {
    match control {
        SettingsControl::Profile => SettingsFocus::Profile,
        SettingsControl::Resolution => SettingsFocus::Resolution,
        SettingsControl::FrameCap => SettingsFocus::FrameCap,
        SettingsControl::Ptbr => SettingsFocus::Ptbr,
        SettingsControl::Speedfix => SettingsFocus::Speedfix,
        SettingsControl::TextSize => SettingsFocus::TextSize,
        SettingsControl::DataFolder => SettingsFocus::DataFolder,
        SettingsControl::Steam => SettingsFocus::Steam,
        SettingsControl::HubPair => SettingsFocus::HubPair,
        SettingsControl::HubForget => SettingsFocus::HubForget,
        SettingsControl::HubAutostart => SettingsFocus::HubAutostart,
        SettingsControl::RelaySignIn => SettingsFocus::RelaySignIn,
        SettingsControl::RelayOff => SettingsFocus::RelayOff,
        SettingsControl::Back => SettingsFocus::Back,
    }
}

fn to_control(focus: SettingsFocus) -> SettingsControl {
    match focus {
        SettingsFocus::Profile => SettingsControl::Profile,
        SettingsFocus::Resolution => SettingsControl::Resolution,
        SettingsFocus::FrameCap => SettingsControl::FrameCap,
        SettingsFocus::Ptbr => SettingsControl::Ptbr,
        SettingsFocus::Speedfix => SettingsControl::Speedfix,
        SettingsFocus::TextSize => SettingsControl::TextSize,
        SettingsFocus::DataFolder => SettingsControl::DataFolder,
        SettingsFocus::Steam => SettingsControl::Steam,
        SettingsFocus::HubPair => SettingsControl::HubPair,
        SettingsFocus::HubForget => SettingsControl::HubForget,
        SettingsFocus::HubAutostart => SettingsControl::HubAutostart,
        SettingsFocus::RelaySignIn => SettingsControl::RelaySignIn,
        SettingsFocus::RelayOff => SettingsControl::RelayOff,
        SettingsFocus::Back => SettingsControl::Back,
    }
}

fn move_settings_focus(
    focus: SettingsControl,
    nav: Nav,
    relay: RelayRows,
    mode: WindowMode,
    links: LinkRows,
) -> SettingsControl {
    to_control(move_in(
        &settings_rows(relay, mode, links),
        to_focus(focus),
        nav,
    ))
}

/// The Steam and hub rows with what their actions need: this device's folders and system.
pub(super) struct Links {
    pub vm: SettingsLinks,
    vars: Vars,
    dirs: AppDirs,
    os: Os,
}

impl Links {
    pub fn new(vars: Vars, dirs: AppDirs, os: Os) -> Self {
        Self {
            vm: SettingsLinks::load(&vars, &dirs, os),
            vars,
            dirs,
            os,
        }
    }

    /// Settings opened: the Steam folder and `launcher.ini` as they are now.
    pub fn refresh(&mut self) {
        self.vm = SettingsLinks::load(&self.vars, &self.dirs, self.os);
    }

    /// The pairing overlay closed: a pairing has written the hub into `launcher.ini`.
    pub fn after_pairing(&mut self) {
        self.vm.hub.reload(&self.dirs);
    }
}

/// Show the Steam and hub rows. A row that went away (Forget this hub) does not keep the focus.
pub(super) fn show_links(window: &MainWindow, links: &SettingsLinks) {
    let steam = &links.steam;
    window.set_settings_steam_shown(steam.shown());
    window.set_settings_steam_label(steam.label().into());
    window.set_settings_steam_value(steam.value().into());
    window.set_settings_steam_message(steam.message().into());
    let hub = &links.hub;
    window.set_settings_hub_line(hub.line().into());
    window.set_settings_hub_paired(hub.paired.is_some());
    window.set_settings_hub_forget(hub.forget_label().into());
    window.set_settings_hub_capable(hub.capable);
    window.set_settings_hub_autostart(hub.autostart);
    window.set_settings_hub_message(hub.message.as_str().into());
    let focus = window.get_settings_focus();
    if (focus == SettingsControl::HubForget && hub.paired.is_none())
        || (focus == SettingsControl::Steam && !steam.shown())
    {
        window.set_settings_focus(SettingsControl::HubPair);
    }
}

/// A window opens the data folder; full screen (Game Mode) only shows it.
fn window_mode(window: &MainWindow) -> WindowMode {
    if window.get_settings_can_open_folder() {
        WindowMode::Window
    } else {
        WindowMode::FullScreen
    }
}

/// The Settings part of `render`: a page that has just closed opens again on its first row,
/// with no error left over.
pub(super) fn reset_when_closed(window: &MainWindow, session: &Session) {
    if !session.vm().settings_open() && window.get_view().settings_open {
        window.set_settings_focus(SettingsControl::Profile);
        window.set_settings_error(SharedString::default());
        window.set_settings_folder_message(SharedString::default());
    }
}

/// A key or pad press while Settings is open (the Settings branch of `navigate`).
pub(super) fn navigate(
    window: &MainWindow,
    session: &mut Session,
    relay: &mut RelaySettings,
    links: &RefCell<Links>,
    nav: Nav,
) {
    if relay.flow_open() {
        // The save sync pages are on top of Settings: they take every key.
        relay.nav(nav);
        return;
    }
    let focus = window.get_settings_focus();
    if nav == Nav::Accept {
        match focus {
            SettingsControl::Profile
            | SettingsControl::Resolution
            | SettingsControl::FrameCap
            | SettingsControl::TextSize
            | SettingsControl::DataFolder
            | SettingsControl::Steam
            | SettingsControl::HubPair
            | SettingsControl::HubForget
            | SettingsControl::HubAutostart => window.invoke_settings_activate(focus),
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
        let mut links = links.borrow_mut();
        links.vm.hub.cancel_confirm();
        show_links(window, &links.vm);
        window.set_settings_focus(move_settings_focus(
            focus,
            nav,
            relay.vm.rows(),
            window_mode(window),
            links.vm.rows(),
        ));
    }
}

fn save_fan_mod(window: &MainWindow, settings: &SettingsVm, control: SettingsControl, value: bool) {
    let key = match control {
        SettingsControl::Ptbr => "mods.ptbr",
        SettingsControl::Speedfix => "mods.speedfix",
        _ => return,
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

/// Show Settings' save sync rows, and its sign-in pages while they are open.
pub(super) fn show_relay_settings(window: &MainWindow, relay: &RelaySettings) {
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
        super::first_run::draw_page(window, page);
    }
}

/// Show the rows' values as `settings` has them: the profile, the resolution and frame cap in
/// `config.ini`, the text size and the data folder.
pub(super) fn show_settings(window: &MainWindow, settings: &SettingsVm, mode: WindowMode) {
    window.set_settings_profile(settings.profile_label().into());
    window.set_settings_resolution(settings.resolution_label().into());
    window.set_settings_frame_cap(settings.frame_cap_label().into());
    window.set_settings_text_size(settings.text_size_label().into());
    window.set_settings_data_folder(settings.data_folder_text().into());
    window.set_settings_can_open_folder(mode == WindowMode::Window);
}

const NOT_SAVED: &str = "Could not save the setting. Check that config.ini is writable.";

/// Open `folder` in the system file manager. The program runs on its own; only a folder that
/// is not there or a file manager that does not start is a failure.
fn open_folder(folder: &std::path::Path, os: Os) -> Result<(), &'static str> {
    if !folder.is_dir() {
        return Err("The data folder is not there yet. It is made when you Prepare.");
    }
    let mut child = std::process::Command::new(file_manager(os))
        .arg(folder)
        .spawn()
        .map_err(|_| "Could not open the data folder: the file manager did not start.")?;
    // Reap it when it exits, so no finished process is left behind.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Accept or a click on Device profile, Resolution, Frame cap, Text size or Open data folder:
/// change the value and save it at once, then show the page again.
fn activate(window: &MainWindow, settings: &mut SettingsVm, control: SettingsControl, os: Os) {
    let mut error = None;
    match control {
        SettingsControl::Profile => error = settings.next_profile().err().map(|_| NOT_SAVED),
        SettingsControl::Resolution => {
            error = settings.next_resolution().err().map(|_| NOT_SAVED);
        }
        SettingsControl::FrameCap => error = settings.next_frame_cap().err().map(|_| NOT_SAVED),
        SettingsControl::TextSize => match settings.next_text_size() {
            // The window lays itself out again with the new size at once.
            Ok(size) => {
                super::layout::set_text_size(window, size);
            }
            Err(_) => {
                error = Some("Could not save the text size. Check that launcher.ini is writable.");
            }
        },
        SettingsControl::DataFolder => {
            if window_mode(window) == WindowMode::Window {
                let opened = open_folder(settings.data_folder(), os);
                window.set_settings_folder_message(opened.err().unwrap_or_default().into());
            }
        }
        _ => return,
    }
    if control != SettingsControl::DataFolder {
        window.set_settings_error(error.unwrap_or_default().into());
    }
    window.set_settings_focus(control);
    show_settings(window, settings, window_mode(window));
}

/// Accept or a click on Add to Steam or a hub row. Any other row's press ends a pending Forget.
fn activate_link(
    window: &MainWindow,
    links: &mut Links,
    first: &RefCell<FirstRun>,
    control: SettingsControl,
) {
    let action = to_focus(control).link_action();
    if action != Some(LinkAction::ForgetHub) {
        links.vm.hub.cancel_confirm();
    }
    let Some(action) = action else {
        show_links(window, &links.vm);
        return;
    };
    window.set_settings_error(SharedString::default());
    match action {
        LinkAction::AddToSteam => {
            let builds = crate::build_actions::BuildActions {
                dirs: links.dirs.clone(),
                os: links.os,
            };
            let folder = builds.game_folder().ok().flatten();
            let added =
                crate::first_run::steam::add_steam(&links.vars, &links.dirs, folder.as_deref());
            links.vm.steam = SteamState::after_add(added, &links.vars.home);
        }
        LinkAction::OpenPairing => super::fleet::open_pairing(window, &mut first.borrow_mut()),
        LinkAction::ForgetHub => links.vm.hub.press_forget(&links.dirs),
        LinkAction::ToggleAutostart => {
            if links.vm.hub.toggle_autostart(&links.dirs).is_err() {
                window.set_settings_error(
                    "Could not save the setting. Check that launcher.ini is writable.".into(),
                );
            }
        }
    }
    window.set_settings_focus(control);
    show_links(window, &links.vm);
}

/// The rows' clicks (Accept comes through the same callback).
pub(super) fn wire(
    window: &MainWindow,
    settings: &Rc<RefCell<SettingsVm>>,
    links: &Rc<RefCell<Links>>,
    first: &Rc<RefCell<FirstRun>>,
    os: Os,
) {
    window.on_settings_activate({
        let settings = Rc::clone(settings);
        let links = Rc::clone(links);
        let first = Rc::clone(first);
        let weak = window.as_weak();
        move |control| {
            if let Some(window) = weak.upgrade() {
                activate_link(&window, &mut links.borrow_mut(), &first, control);
                if to_focus(control).link_action().is_none() {
                    activate(&window, &mut settings.borrow_mut(), control, os);
                }
            }
        }
    });
}

/// The two switches' clicks, which save at once.
pub(super) fn wire_switches(window: &MainWindow, settings: &Rc<RefCell<SettingsVm>>) {
    window.on_set_ptbr({
        let settings = Rc::clone(settings);
        let weak = window.as_weak();
        move |value| {
            if let Some(window) = weak.upgrade() {
                save_fan_mod(&window, &settings.borrow(), SettingsControl::Ptbr, value);
            }
        }
    });
    window.on_set_speedfix({
        let settings = Rc::clone(settings);
        let weak = window.as_weak();
        move |value| {
            if let Some(window) = weak.upgrade() {
                save_fan_mod(
                    &window,
                    &settings.borrow(),
                    SettingsControl::Speedfix,
                    value,
                );
            }
        }
    });
}

/// The save sync rows' clicks.
pub(super) fn wire_relay(window: &MainWindow, relay: &Rc<RefCell<RelaySettings>>) {
    window.on_settings_relay_activate({
        let relay = Rc::clone(relay);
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_focus_reaches_every_row_and_back() {
        use SettingsControl::{
            Back, DataFolder, FrameCap, HubPair, Profile, Ptbr, Resolution, Speedfix, TextSize,
        };

        let none = RelayRows::Hidden;
        let no = LinkRows::default();
        let full = WindowMode::FullScreen;
        let window = WindowMode::Window;
        assert_eq!(
            move_settings_focus(Profile, Nav::Up, none, full, no),
            Profile
        );
        assert_eq!(
            move_settings_focus(Profile, Nav::Down, none, full, no),
            Resolution
        );
        assert_eq!(
            move_settings_focus(Resolution, Nav::Down, none, full, no),
            FrameCap
        );
        assert_eq!(
            move_settings_focus(FrameCap, Nav::Down, none, full, no),
            Ptbr
        );
        assert_eq!(
            move_settings_focus(Ptbr, Nav::Down, none, full, no),
            Speedfix
        );
        assert_eq!(
            move_settings_focus(Speedfix, Nav::Down, none, full, no),
            TextSize
        );
        // Full screen shows the data folder without a row; a window has Open data folder.
        // Pair with a hub is on every device.
        assert_eq!(
            move_settings_focus(TextSize, Nav::Down, none, full, no),
            HubPair
        );
        assert_eq!(
            move_settings_focus(TextSize, Nav::Down, none, window, no),
            DataFolder
        );
        assert_eq!(
            move_settings_focus(DataFolder, Nav::Down, none, window, no),
            HubPair
        );
        assert_eq!(
            move_settings_focus(HubPair, Nav::Down, none, full, no),
            Back
        );
        assert_eq!(move_settings_focus(Back, Nav::Down, none, full, no), Back);
        assert_eq!(move_settings_focus(Back, Nav::Up, none, full, no), HubPair);
        assert_eq!(move_settings_focus(Speedfix, Nav::Up, none, full, no), Ptbr);
    }

    #[test]
    fn settings_focus_reaches_the_save_sync_rows() {
        use SettingsControl::{Back, DataFolder, HubPair, RelayOff, RelaySignIn, TextSize};

        let set_up = RelayRows::SignInAndOff;
        let no = LinkRows::default();
        let full = WindowMode::FullScreen;
        assert_eq!(
            move_settings_focus(TextSize, Nav::Down, set_up, full, no),
            HubPair
        );
        assert_eq!(
            move_settings_focus(DataFolder, Nav::Down, set_up, WindowMode::Window, no),
            HubPair
        );
        assert_eq!(
            move_settings_focus(HubPair, Nav::Down, set_up, full, no),
            RelaySignIn
        );
        assert_eq!(
            move_settings_focus(RelaySignIn, Nav::Down, set_up, full, no),
            RelayOff
        );
        assert_eq!(
            move_settings_focus(RelayOff, Nav::Down, set_up, full, no),
            Back
        );
        assert_eq!(
            move_settings_focus(Back, Nav::Up, set_up, full, no),
            RelayOff
        );
        // Save sync off has no Turn off row.
        assert_eq!(
            move_settings_focus(RelaySignIn, Nav::Down, RelayRows::SignIn, full, no),
            Back
        );
    }

    #[test]
    fn settings_focus_reaches_the_steam_and_hub_rows() {
        use SettingsControl::{
            DataFolder, HubAutostart, HubForget, HubPair, RelaySignIn, Steam, TextSize,
        };

        let all = LinkRows {
            steam: true,
            hub_paired: true,
            hub_capable: true,
        };
        let window = WindowMode::Window;
        let full = WindowMode::FullScreen;
        let relay = RelayRows::SignIn;
        let walk = [
            DataFolder,
            Steam,
            HubPair,
            HubForget,
            HubAutostart,
            RelaySignIn,
        ];
        for pair in walk.windows(2) {
            assert_eq!(
                move_settings_focus(pair[0], Nav::Down, relay, window, all),
                pair[1]
            );
            assert_eq!(
                move_settings_focus(pair[1], Nav::Up, relay, window, all),
                pair[0]
            );
        }
        assert_eq!(
            move_settings_focus(TextSize, Nav::Down, relay, full, all),
            Steam
        );
        // No Steam, no paired hub, not a hub: only Pair with a hub.
        let phone = LinkRows::default();
        assert_eq!(
            move_settings_focus(HubPair, Nav::Down, relay, full, phone),
            RelaySignIn
        );
    }

    #[test]
    fn pair_with_a_hub_opens_the_overlay_and_back_returns_unchanged() {
        use crate::vm::first_run::PairExit;

        let root = tempfile::tempdir().unwrap();
        let vars = Vars {
            home: root.path().into(),
            data: root.path().join("data"),
            config: root.path().join("config"),
        };
        let dirs = AppDirs {
            config: root.path().join("config"),
            data: root.path().join("data"),
        };
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(
            dirs.config.join("launcher.ini"),
            "hub_name = desktop
hub_address = 192.168.1.5:7000
",
        )
        .unwrap();
        let mut links = Links::new(vars.clone(), dirs.clone(), Os::Linux);
        let before = links.vm.clone();
        assert_eq!(
            SettingsFocus::HubPair.link_action(),
            Some(LinkAction::OpenPairing)
        );

        // The overlay opens at Choose a hub; Back leaves it with nothing paired.
        let mut overlay = FirstRun::new(vars);
        overlay.open_pairing();
        assert_eq!(overlay.page().heading, "Pair with a hub");
        overlay.nav(Nav::Back);
        assert_eq!(overlay.take_pair_exit(), Some(PairExit::Back));
        links.after_pairing();
        assert_eq!(links.vm, before);
        assert_eq!(links.vm.hub.line(), "Hub: desktop at 192.168.1.5:7000");

        // A pairing that recorded another hub shows it once the overlay closes.
        std::fs::write(
            dirs.config.join("launcher.ini"),
            "hub_name = tablet
hub_address = 192.168.1.9:7000
",
        )
        .unwrap();
        links.after_pairing();
        assert_eq!(links.vm.hub.line(), "Hub: tablet at 192.168.1.9:7000");
    }

    #[test]
    fn a_folder_that_is_not_there_says_so_and_starts_nothing() {
        let missing =
            std::env::temp_dir().join(format!("acnh-app-no-folder-{}", std::process::id()));
        assert!(open_folder(&missing, Os::current())
            .unwrap_err()
            .contains("not there yet"));
    }
}
