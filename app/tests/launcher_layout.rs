//! The launcher window at the screens it must fit (docs/design/continue-screen.md, *Window and
//! layout*), on Slint's headless testing backend with its software renderer: at 6:5, 3:2,
//! 16:9, 16:10, the SteamOS handheld and the desktop minimum, with every text size, the Play
//! button and the four page buttons lie inside the window's safe margin, and `Theme` in
//! `ui/theme.slint` holds the numbers `vm::layout` chose.
//!
//! The Fleet page is checked the same way, open over Continue: its buttons (Pair a device, the
//! hub, Share this build, Codes match and Not mine, the list's and Back) lie inside the margin.
//!
//! One test per process: the testing backend is set once. With `ACNH_LAYOUT_CAPTURES=<folder>`
//! the test also writes a PNG of the window at each screen with Normal text, and of the Fleet
//! page with a device waiting at Larger text.

use acnh_app::shell::layout::set_text_size;
use acnh_app::vm::layout::{Layout, Rect, TextSize};
use acnh_app::vm::ContinuePageVm;
use acnh_app::{FleetEntry, LayoutForm, MainWindow, Theme};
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

/// The Fleet page open over Continue, on a hub with a build to share and more devices than
/// fit: every control lies inside the safe area, then again while a device waits to pair.
/// With `shot`, a PNG of the page is written there.
fn fleet_fits(window: &MainWindow, safe: &Rect, what: &str, shot: Option<std::path::PathBuf>) {
    let mut view = window.get_view();
    view.fleet_open = true;
    window.set_view(view);
    let rows: Vec<FleetEntry> = (1..=3)
        .map(|n| FleetEntry {
            device: format!("device-{n}").into(),
            details: "Linux · Version 3.0.2 · Build 0123456789abcdef
Last sync: 2 h ago · Free space: 52000000000 bytes"
                .into(),
            status: "Version differs".into(),
            drifting: n == 2,
        })
        .collect();
    window.set_fleet_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    window.set_fleet_comparison("Comparing with this device: desktop".into());
    window.set_fleet_position("Showing 1–3 of 5".into());
    window.set_fleet_has_next(true);
    window.set_hub_available(true);
    window.set_hub_on(true);
    window.set_hub_line("Hub on at 192.168.1.20:47865; paired: deck, phone".into());
    window.set_share_available(true);
    window.set_share_enabled(true);
    window.set_share_line("Sharing 3.0.2 with paired devices".into());
    window.set_share_button("Stop sharing".into());
    window.set_fleet_pairing("On the other device, choose Pull from a hub".into());
    let check = |labels: &[&str]| {
        for label in labels {
            let rect = button(window, label);
            assert!(
                rect.inside(safe),
                "{what}: Fleet {label} {rect:?} outside {safe:?}"
            );
        }
    };
    window.set_hub_waiting("".into());
    check(&[
        "Pair a device",
        "Turn hub off",
        "Stop sharing",
        "Previous devices",
        "Next devices",
        "Back",
    ]);
    window.set_hub_waiting("deck-1a2b3c4d wants to pair: 042042".into());
    check(&["Codes match", "Not mine", "Next devices", "Back"]);
    if let Some(shot) = shot {
        save_snapshot(window, &shot);
    }
    window.set_hub_waiting("".into());
    let mut view = window.get_view();
    view.fleet_open = false;
    window.set_view(view);
}

fn save_snapshot(window: &MainWindow, path: &std::path::Path) {
    let shot = window.window().take_snapshot().unwrap();
    let image =
        image::RgbaImage::from_raw(shot.width(), shot.height(), shot.as_bytes().to_vec()).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(path).unwrap();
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
            let shot = captures
                .as_ref()
                .filter(|_| size == TextSize::Larger)
                .map(|folder| folder.join(format!("fleet-{name}-larger.png")));
            fleet_fits(&window, &safe, &what, shot);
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
