//! The Settings page at the screens the launcher must fit (docs/design/continue-screen.md,
//! *Window and layout*; the screens of `launcher_layout.rs`), on Slint's headless testing
//! backend with its software renderer: with every text size, Larger included, and every row
//! the page can have (a window's Open data folder, save sync set up, an error under each
//! column), each row lies inside the window's safe margin and no two rows overlap.
//!
//! One test per process: the testing backend is set once. With `ACNH_LAYOUT_CAPTURES=<folder>`
//! the test also writes a PNG of the page at each screen with Larger text.

use acnh_app::shell::layout::set_text_size;
use acnh_app::vm::layout::{Rect, TextSize};
use acnh_app::vm::{ContinuePageVm, Nav};
use acnh_app::MainWindow;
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
    (2560, 1600, 2.0, "16x10-2x"),
];

/// Every row of the page in a window with save sync set up, in focus order.
const ROWS: [&str; 10] = [
    "Device profile",
    "Resolution",
    "Frame cap",
    "Brazilian Portuguese fan translation",
    "60 FPS SpeedFix (3.0.2 and 3.0.3)",
    "Text size",
    "Open data folder",
    "Change account",
    "Turn off save sync",
    "Back",
];

fn row(window: &MainWindow, label: &str) -> Rect {
    // The page's own rows: Continue, under it, has a Back button too.
    let found: Vec<ElementHandle> = ["SettingsRow", "FolderRow"]
        .into_iter()
        .flat_map(|kind| ElementHandle::find_by_element_type_name(window, kind))
        .filter(|element| element.accessible_role() == Some(AccessibleRole::Button))
        .filter(|element| element.accessible_label().as_deref() == Some(label))
        .collect();
    assert_eq!(found.len(), 1, "one {label} row");
    let position = found[0].absolute_position();
    let size = found[0].size();
    Rect {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
    }
}

fn overlap(a: &Rect, b: &Rect) -> bool {
    let tolerance = 0.5;
    a.x + a.width > b.x + tolerance
        && b.x + b.width > a.x + tolerance
        && a.y + a.height > b.y + tolerance
        && b.y + b.height > a.y + tolerance
}

#[test]
fn settings_fit_every_screen_at_every_text_size() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .expect("the testing backend is the first platform");
    let captures = std::env::var_os("ACNH_LAYOUT_CAPTURES").map(std::path::PathBuf::from);

    let window = MainWindow::new().unwrap();
    // Continue, then Down to Saves, Right to Settings, Accept.
    let mut vm = ContinuePageVm::new(None, None);
    for nav in [Nav::Down, Nav::Right, Nav::Accept] {
        vm.handle(nav);
    }
    assert!(vm.settings_open());
    window.set_view(acnh_app::ui::to_slint(&vm.view()));
    // The longest values each row can show.
    window.set_settings_profile("Strix Halo tablet (detected)".into());
    window.set_settings_resolution("2560x1600".into());
    window.set_settings_frame_cap("Game default".into());
    window.set_settings_text_size("Larger".into());
    window.set_settings_data_folder("~/.local/share/acnh-universal/install/root".into());
    window.set_settings_can_open_folder(true);
    window.set_settings_folder_message(
        "Could not open the data folder: the file manager did not start.".into(),
    );
    window.set_settings_error(
        "Could not save the setting. Check that config.ini is writable.".into(),
    );
    window.set_settings_relay_available(true);
    window.set_settings_relay_summary(
        "Save sync: on (Nextcloud, someone@example.test, https://cloud.example.test)".into(),
    );
    window.set_settings_relay_sign_in("Change account".into());
    window.set_settings_relay_has_off(true);
    window.set_settings_relay_off("Turn off save sync".into());
    window.show().unwrap();

    for (width, height, scale_factor, name) in SCREENS {
        window
            .window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        let physical = slint::PhysicalSize::new(width, height);
        window.window().set_size(physical);
        window.window().dispatch_event(WindowEvent::Resized {
            size: physical.to_logical(scale_factor),
        });
        for size in TextSize::ALL {
            let chosen = set_text_size(&window, size);
            let what = format!("{name} {size:?}");
            let safe = chosen.safe_area();
            let rows: Vec<Rect> = ROWS.iter().map(|label| row(&window, label)).collect();
            for (label, rect) in ROWS.iter().zip(&rows) {
                assert!(
                    rect.inside(&safe),
                    "{what}: {label} {rect:?} outside {safe:?}"
                );
                assert!(
                    rect.height >= chosen.page_button_height() - 0.01,
                    "{what}: {label} {rect:?}"
                );
            }
            for (i, a) in rows.iter().enumerate() {
                for (j, b) in rows.iter().enumerate().skip(i + 1) {
                    assert!(
                        !overlap(a, b),
                        "{what}: {} {a:?} overlaps {} {b:?}",
                        ROWS[i],
                        ROWS[j]
                    );
                }
            }
            if let (Some(folder), TextSize::Larger) = (&captures, size) {
                let shot = window.window().take_snapshot().unwrap();
                let image = image::RgbaImage::from_raw(
                    shot.width(),
                    shot.height(),
                    shot.as_bytes().to_vec(),
                )
                .unwrap();
                std::fs::create_dir_all(folder).unwrap();
                image
                    .save(folder.join(format!("settings-{name}-larger.png")))
                    .unwrap();
            }
        }
    }
}
