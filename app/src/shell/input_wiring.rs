//! Pointer, click, and keyboard input routing for the Slint launcher shell.
//!
//! Slint forwards raw pointer activity, target clicks, and key events from `MainWindow`; this
//! module updates the active input-device hint bar (`Devices`), feeds open text fields before
//! controller-key mapping runs, and routes `Nav` actions to the active page view-model.

use std::cell::RefCell;
use std::rc::Rc;

use crate::first_run::{route_text, FirstRun};
use crate::hub_host::HubController;
use crate::input::{key_nav, DeviceEvent};
use crate::play::Session;
use crate::relay_setup::RelaySettings;
use crate::ui::from_slint;
use crate::vm::continue_page::Page;
use crate::vm::Nav;
use crate::MainWindow;
use acnh_core::platform::AppDirs;
use slint::{ComponentHandle, SharedString, Weak};

use super::first_run::{self, render_first_run};
use super::fleet;
use super::saves;
use super::settings::{self, show_relay_settings, Links};
use super::{quit_when_idle, render, ShellHandles};

/// Who takes a press: the open page's own handler, or the Continue page model (which also
/// switches pages).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Route {
    Continue,
    Saves,
    Fleet,
    Settings,
}

/// Prev/Next go to the Continue page model, which moves between the pages, except while
/// Settings' save sync sign-in pages are open: they take every key, so no page switch.
pub(super) fn route(page: Page, relay_flow_open: bool, nav: Nav) -> Route {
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
pub(super) struct SettingsParts<'a> {
    pub(super) relay: &'a mut RelaySettings,
    pub(super) links: &'a RefCell<Links>,
}

/// Hand a key or pad press to the open page: Saves, Fleet or Settings, else Continue.
pub(super) fn navigate(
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

/// Attach pointer-detection, Continue-page click targets, and keyboard navigation callbacks to
/// `window`.
pub(super) fn wire(window: &MainWindow, handles: &ShellHandles) {
    window.on_pointer_used({
        let devices = Rc::clone(&handles.devices);
        let weak = window.as_weak();
        move || {
            devices.borrow_mut().apply(DeviceEvent::Touch);
            if let Some(window) = weak.upgrade() {
                window.set_input_device(devices.borrow().current() as i32);
            }
        }
    });

    window.on_clicked({
        let weak = window.as_weak();
        let session = Rc::clone(&handles.session);
        let dirs = handles.dirs.clone();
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
        let handles = handles.clone();
        let weak = window.as_weak();
        move |text: SharedString| {
            handles.devices.borrow_mut().apply(DeviceEvent::Keyboard);
            if let Some(window) = weak.upgrade() {
                window.set_input_device(handles.devices.borrow().current() as i32);
            }
            // A text field takes its keys first: letters and digits, Space, Backspace, Enter
            // and Esc, before the controller map sees them.
            let first_open = weak.upgrade().is_some_and(|w| w.get_first_run_open());
            {
                let mut first = handles.first.borrow_mut();
                let mut relay = handles.relay.borrow_mut();
                if route_text(&mut first, first_open, &mut relay, &text) {
                    if first_open {
                        render_first_run(&weak, &mut first);
                    } else if let Some(window) = weak.upgrade() {
                        show_relay_settings(&window, &relay);
                    }
                    return true;
                }
            }
            if first_open && first_run::key(&weak, &mut handles.first.borrow_mut(), &text) {
                return true;
            }
            let Some(nav) = key_nav(&text) else {
                return false;
            };
            if nav == Nav::Quit {
                quit_when_idle(&weak, &handles.session.borrow());
                return true;
            }
            if weak.upgrade().is_some_and(|w| w.get_first_run_open()) {
                let mut first = handles.first.borrow_mut();
                first.nav(nav);
                render_first_run(&weak, &mut first);
                return true;
            }
            let mut session = handles.session.borrow_mut();
            let mut relay = handles.relay.borrow_mut();
            navigate(
                &weak,
                &mut session,
                SettingsParts {
                    relay: &mut relay,
                    links: &handles.links,
                },
                &mut handles.hub.borrow_mut(),
                &handles.first,
                &handles.dirs,
                nav,
            );
            if let Some(window) = weak.upgrade() {
                show_relay_settings(&window, &relay);
            }
            render(&weak, &session, &handles.dirs);
            true
        }
    });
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
