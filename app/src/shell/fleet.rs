//! The Fleet page: its device rows, its hub row, Pair a device, Share this build and its presses.
//! The page's `FleetState` (focus, first row shown, the last hub state) lives here, on the
//! window's thread, from one render to the next.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::first_run::FirstRun;
use crate::hub_host::HubController;
use crate::play::Session;
use crate::vm::continue_page::{Page, PageView};
use crate::vm::first_run::PairExit;
use crate::vm::fleet::{Action, Control, FleetState, FleetVm};
use crate::vm::Nav;
use crate::{FleetEntry, MainWindow};
use acnh_core::platform::AppDirs;
use slint::{ComponentHandle, Weak};

use super::first_run::render_first_run;

thread_local! {
    /// The Fleet page's state while the window runs, and whether the page is open: it opens at
    /// the top of its list with Pair a device focused.
    static PAGE: RefCell<FleetState> = RefCell::new(FleetState::default());
    static OPEN: Cell<bool> = const { Cell::new(false) };
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|v| v.as_secs())
        .unwrap_or(0)
}

/// Runs `change` on the page's state, and draws it while the page is open.
fn with_page(window: &MainWindow, change: impl FnOnce(&mut FleetState)) {
    PAGE.with(|page| {
        let mut state = page.borrow_mut();
        change(&mut state);
        if OPEN.with(Cell::get) {
            draw(window, &state);
        }
    });
}

/// The Fleet part of `render`: the list from the hub's records while the page is open.
pub(super) fn render(window: &MainWindow, session: &Session, view: &PageView, dirs: &AppDirs) {
    if view.page != Page::Fleet {
        OPEN.with(|open| open.set(false));
        return;
    }
    let list = FleetVm::load(dirs, session.vm().this_device.as_ref(), now());
    let opened = !OPEN.with(|open| open.replace(true));
    with_page(window, |state| {
        if opened {
            state.focus = Control::Pair;
            state.offset = 0;
        }
        let hub = state.hub.clone();
        state.update(list, hub);
    });
}

fn draw(window: &MainWindow, state: &FleetState) {
    let entries: Vec<FleetEntry> = state
        .shown()
        .iter()
        .map(|row| FleetEntry {
            device: row.device.as_str().into(),
            details: row.details.as_str().into(),
            status: row.status.as_str().into(),
            drifting: row.drifting,
        })
        .collect();
    window.set_fleet_rows(slint::ModelRc::new(slint::VecModel::from(entries)));
    window.set_fleet_message(state.list.message.as_str().into());
    window.set_fleet_comparison(state.list.comparison.as_str().into());
    window.set_fleet_position(state.position().into());
    window.set_fleet_has_previous(state.has_previous());
    window.set_fleet_has_next(state.has_next());
    window.set_fleet_focus(state.focus.index());
    let hub = &state.hub;
    window.set_hub_available(hub.available);
    window.set_hub_on(hub.on);
    window.set_hub_line(hub.line.as_str().into());
    window.set_hub_waiting(hub.waiting_line().into());
    window.set_fleet_pairing(hub.pairing.line().into());
    window.set_share_available(hub.share.is_some());
    let share = hub.share.clone().unwrap_or_default();
    window.set_share_enabled(share.enabled());
    window.set_share_line(share.line().into());
    window.set_share_button(share.button().into());
}

/// The hub's state as the page shows it: on or off, a device waiting to pair with its digits,
/// where Pair a device is and what is shared.
pub(super) fn show_hub(window: &MainWindow, hub: &HubController) {
    let hub = hub.state();
    with_page(window, |state| {
        let list = state.list.clone();
        state.update(list, hub);
    });
}

/// Opens the device side of pairing (Find hub, Enter address, Pair) over the page that asks:
/// Fleet's Pair a device on a device that cannot be a hub, and Settings' Pair with a hub. The
/// window's timer closes it again (`close_pairing`).
pub(super) fn open_pairing(window: &MainWindow, first: &mut FirstRun) {
    first.open_pairing();
    window.set_first_run_open(true);
    render_first_run(&window.as_weak(), first);
}

/// Closes the pairing overlay once it has ended: the page that opened it shows again, with
/// "Paired with <hub>" after a pairing. True when it closed.
pub(super) fn close_pairing(
    window: &Weak<MainWindow>,
    first: &mut FirstRun,
    hub: &HubController,
) -> bool {
    let Some(exit) = first.take_pair_exit() else {
        return false;
    };
    if let PairExit::Paired(name) = &exit {
        hub.paired_with(name);
    }
    if let Some(window) = window.upgrade() {
        window.set_first_run_open(false);
        show_hub(&window, hub);
    }
    true
}

/// Does what a press on the page asked.
fn act(
    window: &MainWindow,
    session: &mut Session,
    hub: &mut HubController,
    first: &RefCell<FirstRun>,
    action: Action,
) {
    match action {
        Action::None => {}
        Action::PairDevice => {
            if !hub.pair_a_device() {
                open_pairing(window, &mut first.borrow_mut());
            }
        }
        Action::Answer(accept) => {
            hub.answer(accept);
        }
        Action::ToggleHub => hub.toggle(),
        Action::ToggleShare => hub.toggle_share(),
        Action::Close => {
            session.nav(Nav::Back);
        }
    }
    show_hub(window, hub);
}

/// A key or pad press while the Fleet page is open.
pub(super) fn navigate(
    window: &MainWindow,
    session: &mut Session,
    hub: &mut HubController,
    first: &RefCell<FirstRun>,
    nav: Nav,
) {
    // The press answers what the page last drew: Codes match and Not mine land only on the
    // device whose digits were shown (`HubController::answer`).
    let mut action = Action::None;
    with_page(window, |state| action = state.handle(nav));
    act(window, session, hub, first, action);
}

/// The page's clicks and taps.
pub(super) fn wire(
    window: &MainWindow,
    session: &Rc<RefCell<Session>>,
    hub: &Rc<RefCell<HubController>>,
    first: &Rc<RefCell<FirstRun>>,
    dirs: &AppDirs,
) {
    window.on_fleet_press({
        let weak = window.as_weak();
        let session = Rc::clone(session);
        let hub = Rc::clone(hub);
        let first = Rc::clone(first);
        let dirs = dirs.clone();
        move |index| {
            let (Some(window), Some(control)) = (weak.upgrade(), Control::from_index(index)) else {
                return;
            };
            let mut action = Action::None;
            with_page(&window, |state| action = state.press(control));
            let mut session = session.borrow_mut();
            act(&window, &mut session, &mut hub.borrow_mut(), &first, action);
            super::render(&weak, &session, &dirs);
        }
    });
}
