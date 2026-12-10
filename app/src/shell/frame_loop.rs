//! Sixteen-millisecond gamepad polling and background-worker channel pump for the Slint shell.
//!
//! Every frame tick drains `gilrs` controller events (discarding presses when `MainWindow` is
//! unfocused so background games do not drive the launcher), pumps `FirstRun`, `RelaySettings`,
//! and `Session` worker channels, refreshes Fleet once per second while open, and re-renders
//! Slint properties only when state changed.

use std::time::Duration;

use crate::input::{poll_nav, Stick};
use crate::relay_setup::RecheckWhenClosed;
use crate::vm::Nav;
use crate::MainWindow;
use slint::{ComponentHandle, Timer, TimerMode};

use super::first_run::render_first_run;
use super::fleet::{close_pairing, show_hub};
use super::input_wiring::{navigate, SettingsParts};
use super::settings::{show_links, show_relay_settings};
use super::{quit_when_idle, render, ShellHandles};

/// Start the repeating 16 ms frame timer and return the [`Timer`] handle that `shell::run` keeps
/// alive for the lifetime of `window.run()`.
pub(super) fn start(window: &MainWindow, handles: ShellHandles) -> Timer {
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
            Some(gilrs) => poll_nav(gilrs, &mut stick, &mut handles.devices.borrow_mut()),
            None => Vec::new(),
        };
        // Presses on a pad belong to this window only while it has the focus; the events are
        // still drained above so they do not pile up.
        if !weak.upgrade().is_some_and(|w| w.get_window_focused()) {
            navs.clear();
        }
        if navs.contains(&Nav::Quit) {
            navs.retain(|nav| *nav != Nav::Quit);
            quit_when_idle(&weak, &handles.session.borrow());
        }
        if let Some(window) = weak.upgrade() {
            window.set_input_device(handles.devices.borrow().current() as i32);
        }
        let first_open = weak.upgrade().is_some_and(|w| w.get_first_run_open());
        if first_open {
            let mut first = handles.first.borrow_mut();
            for nav in &navs {
                first.nav(*nav);
            }
            if first.pump() || !navs.is_empty() {
                render_first_run(&weak, &mut first);
            }
        }
        // Pairing opened from a page (Fleet's Pair a device) ended: the page shows again. It is
        // not the end of the first run, so nothing is refreshed for it.
        let pairing_closed = close_pairing(
            &weak,
            &mut handles.first.borrow_mut(),
            &handles.hub.borrow(),
        );
        if pairing_closed {
            // Settings' Pair with a hub: the page shows the hub the pairing recorded.
            handles.links.borrow_mut().after_pairing();
            if let Some(window) = weak.upgrade() {
                show_links(&window, &handles.links.borrow().vm);
            }
        }
        let mut session = handles.session.borrow_mut();
        let now_open = weak.upgrade().is_some_and(|w| w.get_first_run_open());
        if was_first_open && !now_open && !pairing_closed {
            session.refresh_after_first_run();
        }
        was_first_open = now_open;
        let mut relay = handles.relay.borrow_mut();
        if !first_open {
            for nav in &navs {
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
                    *nav,
                );
            }
        }
        let settings_open = session.vm().settings_open();
        if settings_open && !was_settings_open {
            relay.refresh();
            handles.links.borrow_mut().refresh();
            if let Some(window) = weak.upgrade() {
                show_links(&window, &handles.links.borrow().vm);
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
                show_hub(&window, &handles.hub.borrow());
            }
        }
        if session.pump() || !navs.is_empty() || refresh_fleet {
            render(&weak, &session, &handles.dirs);
        }
    });

    timer
}
