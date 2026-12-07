//! Feeds the window's size and scale factor to `vm::layout::choose` when the launcher opens
//! and on every resize, and sets `Theme` (`ui/theme.slint`) from the result. The text size is
//! read from `launcher.ini` once at start; `set_text_size` applies a new one.

use super::ShellConfig;
use crate::vm::layout::{self, Layout, TextSize, WindowMode};
use crate::{LayoutForm, MainWindow, Theme};
use slint::ComponentHandle;

/// Apply the saved text size and the first layout, and choose again on every resize.
pub fn wire(window: &MainWindow, config: &ShellConfig) {
    let mode = if config.fullscreen {
        WindowMode::FullScreen
    } else {
        WindowMode::Window
    };
    let theme = window.global::<Theme>();
    theme.set_text_size(TextSize::load(&config.dirs.config).index() as i32);
    let (width, height) = mode.start_size();
    let scale = window.window().scale_factor();
    let size = window.window().size();
    if size.width == 0 || size.height == 0 {
        // Before the system reports the window's size: its starting size.
        set(
            window,
            layout::choose(
                (width * scale) as u32,
                (height * scale) as u32,
                scale,
                text_size(window),
            ),
        );
    } else {
        apply(window);
    }
    let weak = window.as_weak();
    window.on_resized(move || {
        if let Some(window) = weak.upgrade() {
            apply(&window);
        }
    });
}

/// Choose the layout for the window's current size and scale factor, and set `Theme`.
pub fn apply(window: &MainWindow) -> layout::Theme {
    let size = window.window().size();
    let chosen = layout::choose(
        size.width,
        size.height,
        window.window().scale_factor(),
        text_size(window),
    );
    set(window, chosen);
    chosen
}

/// Use `size` from now on (Settings' text size row, part 11) and lay the window out again.
/// Saving it in `launcher.ini` is `TextSize::save`.
pub fn set_text_size(window: &MainWindow, size: TextSize) -> layout::Theme {
    window.global::<Theme>().set_text_size(size.index() as i32);
    apply(window)
}

fn text_size(window: &MainWindow) -> TextSize {
    TextSize::from_index(window.global::<Theme>().get_text_size())
}

fn set(window: &MainWindow, chosen: layout::Theme) {
    let theme = window.global::<Theme>();
    theme.set_layout(match chosen.layout {
        Layout::Wide => LayoutForm::Wide,
        Layout::Narrow => LayoutForm::Narrow,
    });
    theme.set_scale(chosen.scale);
    theme.set_text_scale(chosen.text_scale);
    theme.set_margin_x(chosen.margin_x);
    theme.set_margin_y(chosen.margin_y);
}
