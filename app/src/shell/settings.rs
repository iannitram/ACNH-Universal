//! The Settings page: the fan mod switches, the save sync rows and their sign-in pages, and
//! the focus that moves between them.

use std::cell::RefCell;
use std::rc::Rc;

use crate::play::Session;
use crate::relay_setup::RelaySettings;
use crate::vm::settings::{move_in, settings_rows, RelayRows, SettingsFocus, SettingsVm};
use crate::vm::Nav;
use crate::{MainWindow, SettingsControl};
use slint::{ComponentHandle, SharedString};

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

/// The Settings part of `render`: a page that has just closed opens again on its first row,
/// with no error left over.
pub(super) fn reset_when_closed(window: &MainWindow, session: &Session) {
    if !session.vm().settings_open() && window.get_view().settings_open {
        window.set_settings_focus(SettingsControl::Ptbr);
        window.set_settings_error(SharedString::default());
    }
}

/// A key or pad press while Settings is open (the Settings branch of `navigate`).
pub(super) fn navigate(
    window: &MainWindow,
    session: &mut Session,
    relay: &mut RelaySettings,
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

/// The two switches' clicks, which save at once.
pub(super) fn wire_switches(window: &MainWindow, settings: &Rc<SettingsVm>) {
    window.on_set_ptbr({
        let settings = Rc::clone(settings);
        let weak = window.as_weak();
        move |value| {
            if let Some(window) = weak.upgrade() {
                save_fan_mod(&window, &settings, SettingsControl::Ptbr, value);
            }
        }
    });
    window.on_set_speedfix({
        let settings = Rc::clone(settings);
        let weak = window.as_weak();
        move |value| {
            if let Some(window) = weak.upgrade() {
                save_fan_mod(&window, &settings, SettingsControl::Speedfix, value);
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
