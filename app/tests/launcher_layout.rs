//! The launcher window at the screens it must fit (docs/design/continue-screen.md, *Window and
//! layout*), on Slint's headless testing backend with its software renderer: at 6:5, 3:2,
//! 16:9, 16:10, the SteamOS handheld and the desktop minimum, with every text size, the Play
//! button and the four page buttons lie inside the window's safe margin, and `Theme` in
//! `ui/theme.slint` holds the numbers `vm::layout` chose.
//!
//! One test per process: the testing backend is set once. With `ACNH_LAYOUT_CAPTURES=<folder>`
//! the test also writes a PNG of the window at each screen with Normal text.

use acnh_app::shell::layout::set_text_size;
use acnh_app::vm::layout::{Layout, Rect, TextSize};
use acnh_app::vm::ContinuePageVm;
use acnh_app::{LayoutForm, MainWindow, Theme};
use i_slint_backend_testing::{
    AccessibleRole, ElementHandle, TestingBackend, TestingBackendOptions,
};
use slint::platform::WindowEvent;
use slint::ComponentHandle;

const SCREENS: [(u32, u32, f32, &str); 7] = [
    (2208, 1840, 1.0, "6x5"),
    (2266, 1488, 1.0, "3x2"),
    (1920, 1080, 1.0, "16x9"),
    (2560, 1600, 1.0, "16x10"),
    (1280, 800, 1.0, "handheld"),
    (720, 480, 1.0, "desktop-minimum"),
    // A 16:10 laptop panel at 2x: the handheld's design, twice the pixels.
    (2560, 1600, 2.0, "16x10-2x"),
];

const PAGES: [&str; 4] = ["Saves", "Settings", "Fleet", "About"];

fn button(window: &MainWindow, label: &str) -> Rect {
    let found: Vec<ElementHandle> = ElementHandle::find_by_accessible_label(window, label)
        .filter(|element| element.accessible_role() == Some(AccessibleRole::Button))
        .collect();
    assert_eq!(found.len(), 1, "one {label} button");
    let position = found[0].absolute_position();
    let size = found[0].size();
    Rect {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
    }
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.01
}

#[test]
fn the_window_fits_play_and_the_page_buttons_at_every_screen_and_text_size() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .expect("the testing backend is the first platform");
    let captures = std::env::var_os("ACNH_LAYOUT_CAPTURES").map(std::path::PathBuf::from);

    let window = MainWindow::new().unwrap();
    // A device that has never played: the card reads "No island yet" and the button Play.
    let vm = ContinuePageVm::new(None, None);
    window.set_view(acnh_app::ui::to_slint(&vm.view()));
    window.show().unwrap();

    for (width, height, scale_factor, name) in SCREENS {
        window
            .window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        let physical = slint::PhysicalSize::new(width, height);
        window.window().set_size(physical);
        // The testing backend sizes its window at a scale factor of 1; tell the window its
        // logical size at the real one, as a windowing system does.
        window.window().dispatch_event(WindowEvent::Resized {
            size: physical.to_logical(scale_factor),
        });
        for size in TextSize::ALL {
            let chosen = set_text_size(&window, size);
            let what = format!("{name} {size:?}");

            // Theme holds what vm::layout chose, and derives the same sizes from it.
            let theme = window.global::<Theme>();
            let form = match chosen.layout {
                Layout::Wide => LayoutForm::Wide,
                Layout::Narrow => LayoutForm::Narrow,
            };
            assert_eq!(theme.get_layout(), form, "{what}");
            assert!(close(theme.get_body(), chosen.body()), "{what}");
            assert!(close(theme.get_title(), chosen.title()), "{what}");
            assert!(close(theme.get_small(), chosen.small()), "{what}");
            assert!(close(theme.get_play_text(), chosen.play_text()), "{what}");
            assert!(close(theme.get_spacing(), chosen.spacing()), "{what}");
            assert!(close(theme.get_ring(), chosen.ring()), "{what}");
            assert!(
                close(theme.get_page_button_height(), chosen.page_button_height()),
                "{what}"
            );
            assert!(
                close(theme.get_play_button_height(), chosen.play_button_height()),
                "{what}"
            );
            assert!(
                close(theme.get_hint_height(), chosen.hint_height()),
                "{what}"
            );

            // The window's own size in logical pixels, and the safe area inside it.
            let logical = window.window().size().to_logical(scale_factor);
            assert!(close(logical.width, chosen.width), "{what}");
            assert!(close(logical.height, chosen.height), "{what}");
            let safe = chosen.safe_area();
            assert!(close(safe.x, logical.width * 0.05), "{what}");

            let play = button(&window, "Play");
            assert!(play.inside(&safe), "{what}: Play {play:?} outside {safe:?}");
            assert!(play.height >= chosen.play_button_height() - 0.01, "{what}");
            let pages: Vec<Rect> = PAGES.iter().map(|label| button(&window, label)).collect();
            for (label, page) in PAGES.iter().zip(&pages) {
                assert!(
                    page.inside(&safe),
                    "{what}: {label} {page:?} outside {safe:?}"
                );
                assert!(page.height >= chosen.page_button_height() - 0.01, "{what}");
                // Below Play, never over it.
                assert!(page.y >= play.y + play.height - 0.01, "{what}: {label}");
            }
            match chosen.layout {
                // Play beside the card, the four page buttons in one row.
                Layout::Wide => {
                    assert!(play.x > safe.x + safe.width * 0.5, "{what}: {play:?}");
                    assert!(pages.iter().all(|p| close(p.y, pages[0].y)), "{what}");
                    assert!(pages.windows(2).all(|p| p[0].x < p[1].x), "{what}");
                }
                // Play across the width, the page buttons two by two under it.
                Layout::Narrow => {
                    assert!(close(play.x, safe.x), "{what}: {play:?}");
                    assert!(close(pages[0].y, pages[1].y), "{what}");
                    assert!(close(pages[2].y, pages[3].y), "{what}");
                    assert!(pages[2].y > pages[0].y, "{what}");
                    assert!(close(pages[0].x, pages[2].x), "{what}");
                }
            }
            if size == TextSize::Normal && width == 1280 && height == 800 {
                assert!(theme.get_body() >= 22.0, "body {}", theme.get_body());
            }
            if let (Some(folder), TextSize::Normal) = (&captures, size) {
                let shot = window.window().take_snapshot().unwrap();
                let image = image::RgbaImage::from_raw(
                    shot.width(),
                    shot.height(),
                    shot.as_bytes().to_vec(),
                )
                .unwrap();
                std::fs::create_dir_all(folder).unwrap();
                image
                    .save(folder.join(format!("launcher-{name}.png")))
                    .unwrap();
            }
        }
    }
    // The 6:5 screen is Narrow, 16:9 and 16:10 are Wide.
    let shape = |width, height| {
        window
            .window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
        window
            .window()
            .set_size(slint::PhysicalSize::new(width, height));
        set_text_size(&window, TextSize::Normal).layout
    };
    assert_eq!(shape(2208, 1840), Layout::Narrow);
    assert_eq!(shape(1920, 1080), Layout::Wide);
    assert_eq!(shape(2560, 1600), Layout::Wide);
}
