//! The Fleet page: its device rows, its hub row and its presses.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::hub_host::HubController;
use crate::play::Session;
use crate::vm::continue_page::{Page, PageView};
use crate::vm::fleet::FleetVm;
use crate::vm::Nav;
use crate::{FleetEntry, MainWindow};
use acnh_core::platform::AppDirs;
use slint::ComponentHandle;

/// The Fleet part of `render`: three device rows from the current offset while it is open.
pub(super) fn render(window: &MainWindow, session: &Session, view: &PageView, dirs: &AppDirs) {
    if view.page != Page::Fleet {
        return;
    }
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

/// A key or pad press while the Fleet page is open.
pub(super) fn navigate(
    window: &MainWindow,
    session: &mut Session,
    hub: &mut HubController,
    nav: Nav,
) {
    // On a machine that can be a hub, Accept is Codes match while a device waits to pair, else
    // it turns the hub on or off. Back is Not mine while one waits, else it closes the page.
    if nav == Nav::Accept && hub.available() {
        hub.accept();
        show_hub(window, hub);
        return;
    }
    if nav == Nav::Back && hub.answer(false) {
        show_hub(window, hub);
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
}

/// The Fleet page's hub row: on or off, a device waiting to pair with its digits, who is paired.
pub(super) fn show_hub(window: &MainWindow, hub: &HubController) {
    let view = hub.view();
    window.set_hub_available(view.available);
    window.set_hub_line(view.line.into());
    window.set_hub_pairing(view.pairing.into());
    window.set_hub_button(view.button.into());
}

/// The hub row's clicks: the on/off button, and Codes match and Not mine while a device waits.
pub(super) fn wire_hub(window: &MainWindow, hub: &Rc<RefCell<HubController>>) {
    window.on_hub_answer({
        let hub = Rc::clone(hub);
        let weak = window.as_weak();
        move |accept| {
            let hub = hub.borrow();
            hub.answer(accept);
            if let Some(window) = weak.upgrade() {
                show_hub(&window, &hub);
            }
        }
    });
    window.on_hub_toggle({
        let hub = Rc::clone(hub);
        let weak = window.as_weak();
        move || {
            let mut hub = hub.borrow_mut();
            hub.toggle();
            if let Some(window) = weak.upgrade() {
                show_hub(&window, &hub);
            }
        }
    });
}

/// The Fleet page's Previous and Next.
pub(super) fn wire_scroll(window: &MainWindow, session: &Rc<RefCell<Session>>, dirs: &AppDirs) {
    window.on_fleet_scroll({
        let weak = window.as_weak();
        let session = Rc::clone(session);
        let dirs = dirs.clone();
        move |delta| {
            if let Some(window) = weak.upgrade() {
                window.set_fleet_offset(window.get_fleet_offset().saturating_add(delta).max(0));
                super::render(&weak, &session.borrow(), &dirs);
            }
        }
    });
}
