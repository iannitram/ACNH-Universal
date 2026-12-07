//! The Saves page: its rows on the window, its presses and clicks, Sync now and Restore.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::play::Session;
use crate::vm::continue_page::{Page, PageView};
use crate::vm::saves::{SavesStep, SavesVm, PAGE_ROWS};
use crate::vm::Nav;
use crate::MainWindow;
use acnh_core::platform::AppDirs;
use slint::{ComponentHandle, SharedString};

/// The Saves part of `render`: the save sync line, and the page's rows while it is open.
pub(super) fn render(window: &MainWindow, session: &Session, view: &PageView, dirs: &AppDirs) {
    window.set_saves_relay(view.saves_relay.as_str().into());
    window.set_saves_sync_enabled(view.sync_now);
    if view.page != Page::Saves {
        return;
    }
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

/// A key or pad press while the Saves page is open; nothing moves while a job runs.
pub(super) fn navigate(session: &mut Session, dirs: &AppDirs, nav: Nav) {
    if session.vm().busy() {
        return;
    }
    let saves = SavesVm::new(dirs.data_root());
    let backups = saves.backups().unwrap_or_default();
    let step = session.saves_mut().nav(&backups, nav);
    saves_step(session, &saves, step);
}

/// The Saves page's scroll, row clicks and Sync now.
pub(super) fn wire(window: &MainWindow, session: &Rc<RefCell<Session>>, dirs: &AppDirs) {
    window.on_saves_scroll({
        let weak = window.as_weak();
        let session = Rc::clone(session);
        let dirs = dirs.clone();
        move |delta| {
            let mut session = session.borrow_mut();
            let len = SavesVm::new(dirs.data_root())
                .backups()
                .map_or(0, |backups| backups.len());
            session.saves_mut().scroll(len, delta as isize);
            super::render(&weak, &session, &dirs);
        }
    });

    window.on_saves_row_clicked({
        let weak = window.as_weak();
        let session = Rc::clone(session);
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
            super::render(&weak, &session, &dirs);
        }
    });

    window.on_saves_sync_now({
        let weak = window.as_weak();
        let session = Rc::clone(session);
        let dirs = dirs.clone();
        move || {
            let mut session = session.borrow_mut();
            session.sync_now();
            super::render(&weak, &session, &dirs);
        }
    });
}
