//! The first run's pages (and Settings' save sync pages, which draw with them): drawing a
//! page, its clicks, and the keys the pairing keypad and the address field take.

use std::cell::RefCell;
use std::rc::Rc;

use crate::first_run::FirstRun;
use crate::relay_setup::{PageView, RelaySettings};
use crate::vm::first_run::Step;
use crate::vm::Nav;
use crate::MainWindow;
use slint::{ComponentHandle, SharedString, Weak};

use super::settings::show_relay_settings;

pub(super) fn render_first_run(window: &Weak<MainWindow>, first: &mut FirstRun) {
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

pub(super) fn draw_page(window: &MainWindow, page: PageView) {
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

/// A key the open first run's keypad or address field takes (digits and Backspace on the
/// pairing keypad; hex digits, `.`, `:` and Backspace in the address): true when it was one.
pub(super) fn key(window: &Weak<MainWindow>, first: &mut FirstRun, text: &str) -> bool {
    if first.vm.step == Step::Pair && !first.vm.busy {
        if text.starts_with(char::from(slint::platform::Key::Backspace)) {
            first.vm.activate(10);
            render_first_run(window, first);
            return true;
        }
        if let Some(digit) = text.chars().next().and_then(|c| c.to_digit(10)) {
            first.vm.activate(digit as usize);
            render_first_run(window, first);
            return true;
        }
    }
    if first.vm.step == Step::EnterAddress && !first.vm.busy {
        if text.starts_with(char::from(slint::platform::Key::Backspace)) {
            first.vm.delete_address();
            render_first_run(window, first);
            return true;
        }
        if let Some(c) = text
            .chars()
            .next()
            .filter(|c| c.is_ascii_hexdigit() || matches!(c, '.' | ':'))
        {
            first.vm.insert_address(c);
            render_first_run(window, first);
            return true;
        }
    }
    false
}

/// A page's choice clicks and its Previous, Next, Accept and Back buttons. With the first run
/// closed they belong to Settings' save sync pages.
pub(super) fn wire(
    window: &MainWindow,
    first: &Rc<RefCell<FirstRun>>,
    relay: &Rc<RefCell<RelaySettings>>,
) {
    window.on_first_run_choose({
        let first = Rc::clone(first);
        let relay = Rc::clone(relay);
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
        let first = Rc::clone(first);
        let relay = Rc::clone(relay);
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
}
