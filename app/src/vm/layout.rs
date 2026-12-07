//! How the launcher fits its screen (docs/design/continue-screen.md, *Window and layout*):
//! the text size the player picked, full screen or a window, and the `Wide` or `Narrow`
//! layout with the sizes `ui/theme.slint` draws with. Everything here is plain numbers, so
//! every screen the launcher must fit (6:5, 3:2, 16:9, 16:10, the handhelds and the desktop
//! minimum) is tested without a window.
//!
//! The numbers are logical pixels, the unit Slint lays out in. `ui/theme.slint` holds the same
//! formulas; `app/tests/launcher_layout.rs` opens the window and checks both agree.

use std::path::Path;

use acnh_core::config::Config;

/// `launcher.ini`'s key for the text size.
pub const TEXT_SIZE_KEY: &str = "text_size";

/// The screen every size is designed at: the SteamOS handheld, 1280x800 (16:10).
pub const DESIGN_LONG: f32 = 1280.0;
pub const DESIGN_SHORT: f32 = 800.0;
/// The safe margin on each side, as a share of the window's width and height.
pub const SAFE_MARGIN: f32 = 0.05;
/// A screen narrower than this (width over height) takes the `Narrow` layout: 6:5 and 4:3 are
/// narrow, 3:2, 16:10 and 16:9 are wide.
pub const NARROW_BELOW: f32 = 1.4;
/// The island card's share of the content width in the `Wide` layout.
pub const CARD_SHARE: f32 = 0.6;

// Sizes at the design screen with Normal text (`theme.slint` uses the same numbers).
const BODY: f32 = 22.0;
const TITLE: f32 = 30.0;
const SMALL: f32 = 16.0;
const PLAY_TEXT: f32 = 26.0;
const SPACING: f32 = 14.0;
const RING: f32 = 3.0;
/// A page button is this many body lines tall, the Play button this many Play-text lines
/// (room for a two-line step such as "Backing up your island"), a hint this many small lines.
const PAGE_BUTTON_EM: f32 = 2.2;
const PLAY_BUTTON_EM: f32 = 3.0;
const HINT_EM: f32 = 1.5;
/// A line of text is this many font sizes tall (Noto Sans: about 1.36).
const LINE_EM: f32 = 1.4;
/// The island card needs at least this many body lines.
const CARD_MIN_EM: f32 = 5.0;
/// A button's padding on each side of its label, in its font size.
const BUTTON_PAD_EM: f32 = 0.9;
/// A generous average advance of a Noto Sans letter, in font sizes, so an estimate never
/// falls short of the drawn label.
const CHAR_EM: f32 = 0.62;
/// The layout never shrinks below this scale to make a screen fit.
const MIN_SCALE: f32 = 0.25;

/// The longest one-line Play label (`PlayAction::label`); longer steps wrap to two lines.
const LONGEST_PLAY: &str = "Resolve conflict";
/// The widest page button label.
const LONGEST_PAGE: &str = "Settings";
/// The widest label in the Wide layout's action column ("Play anyway" is primary there).
const LONGEST_ACTION: &str = "Play anyway";

/// The player's text size, saved in `launcher.ini` as `text_size`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextSize {
    Small,
    #[default]
    Normal,
    Large,
    Larger,
}

impl TextSize {
    pub const ALL: [TextSize; 4] = [Self::Small, Self::Normal, Self::Large, Self::Larger];

    /// How much bigger the text is than Normal.
    pub fn factor(self) -> f32 {
        match self {
            Self::Small => 0.85,
            Self::Normal => 1.0,
            Self::Large => 1.2,
            Self::Larger => 1.4,
        }
    }

    /// The word `launcher.ini` holds.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Normal => "normal",
            Self::Large => "large",
            Self::Larger => "larger",
        }
    }

    /// The text size a `launcher.ini` value names; a missing or unknown value is Normal.
    pub fn parse(value: Option<&str>) -> Self {
        let value = value.map(|value| value.trim().to_ascii_lowercase());
        Self::ALL
            .into_iter()
            .find(|size| Some(size.as_str()) == value.as_deref())
            .unwrap_or_default()
    }

    /// Its position in `ALL` (`Theme.text-size` in `theme.slint`).
    pub fn index(self) -> usize {
        self as usize
    }

    /// The text size at `index` in `ALL`; out of range is Normal.
    pub fn from_index(index: i32) -> Self {
        usize::try_from(index)
            .ok()
            .and_then(|index| Self::ALL.get(index).copied())
            .unwrap_or_default()
    }

    /// The text size saved in `<config>/launcher.ini`. A missing file or key, an unknown
    /// word or a file that does not parse is Normal: the launcher always opens.
    pub fn load(config_dir: &Path) -> Self {
        let text = std::fs::read_to_string(config_dir.join("launcher.ini")).unwrap_or_default();
        let config = Config::parse(&text).unwrap_or_default();
        Self::parse(config.get(TEXT_SIZE_KEY))
    }

    /// Write this text size into `<config>/launcher.ini`, keeping every other line and comment
    /// as it was.
    pub fn save(self, config_dir: &Path) -> acnh_core::Result<()> {
        let path = config_dir.join("launcher.ini");
        let mut config = match std::fs::read_to_string(&path) {
            Ok(text) => Config::parse(&text)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(e.into()),
        };
        config.set(TEXT_SIZE_KEY, self.as_str());
        std::fs::create_dir_all(config_dir)?;
        acnh_core::platform::atomic_write(&path, config.to_text().as_bytes())
    }
}

/// Full screen (Game Mode, `--fullscreen`: no window chrome) or an ordinary window (desktop:
/// 960x600 to start, 720x480 at the least).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowMode {
    FullScreen,
    Window,
}

impl WindowMode {
    /// `--fullscreen` (the Steam shortcut), gamescope (`XDG_CURRENT_DESKTOP`) or Steam's
    /// gamepad UI (`SteamGamepadUI`) mean full screen; anything else is a window.
    pub fn detect(flag: bool, desktop: Option<&str>, gamepad_ui: bool) -> Self {
        if flag || desktop == Some("gamescope") || gamepad_ui {
            Self::FullScreen
        } else {
            Self::Window
        }
    }

    /// The window's starting size in logical pixels, before the system reports the real one.
    pub fn start_size(self) -> (f32, f32) {
        match self {
            Self::FullScreen => (DESIGN_LONG, DESIGN_SHORT),
            Self::Window => (960.0, 600.0),
        }
    }
}

/// The desktop window's least size in logical pixels.
pub const WINDOW_MIN: (f32, f32) = (720.0, 480.0);

/// Wide: the card about 60% with Play beside it and the page row along the bottom. Narrow:
/// the card, then Play, then the four page buttons in a 2x2 grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Wide,
    Narrow,
}

/// A box in logical pixels, from the window's top left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    /// Whether this box lies inside `outer` (a hundredth of a pixel of rounding allowed).
    pub fn inside(&self, outer: &Rect) -> bool {
        const EPS: f32 = 0.01;
        self.width >= 0.0
            && self.height >= 0.0
            && self.x >= outer.x - EPS
            && self.y >= outer.y - EPS
            && self.x + self.width <= outer.x + outer.width + EPS
            && self.y + self.height <= outer.y + outer.height + EPS
    }
}

/// The numbers `ui/theme.slint`'s `Theme` is set from, and the sizes it derives from them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub layout: Layout,
    /// The window in logical pixels.
    pub width: f32,
    pub height: f32,
    /// Spacing and corners against the 1280x800 design.
    pub scale: f32,
    /// `scale` times the text size's factor: every font size.
    pub text_scale: f32,
    /// The safe margin on the left and right, and at the top and bottom.
    pub margin_x: f32,
    pub margin_y: f32,
}

/// Where the Play button and the four page buttons sit for the plain Continue page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
    pub play: Rect,
    pub pages: [Rect; 4],
}

impl Theme {
    pub fn body(&self) -> f32 {
        BODY * self.text_scale
    }
    pub fn title(&self) -> f32 {
        TITLE * self.text_scale
    }
    pub fn small(&self) -> f32 {
        SMALL * self.text_scale
    }
    pub fn play_text(&self) -> f32 {
        PLAY_TEXT * self.text_scale
    }
    pub fn spacing(&self) -> f32 {
        SPACING * self.scale
    }
    /// The focus ring: 3 px at the design size, never thinner.
    pub fn ring(&self) -> f32 {
        (RING * self.scale).max(RING)
    }
    pub fn page_button_height(&self) -> f32 {
        self.body() * PAGE_BUTTON_EM
    }
    pub fn play_button_height(&self) -> f32 {
        self.play_text() * PLAY_BUTTON_EM
    }
    pub fn hint_height(&self) -> f32 {
        self.small() * HINT_EM
    }
    fn title_height(&self) -> f32 {
        self.title() * LINE_EM
    }

    /// The window less the safe margin: everything is drawn inside it.
    pub fn safe_area(&self) -> Rect {
        Rect {
            x: self.margin_x,
            y: self.margin_y,
            width: self.width - 2.0 * self.margin_x,
            height: self.height - 2.0 * self.margin_y,
        }
    }

    /// The Play button and the page buttons as `continue.slint` lays them out.
    pub fn plan(&self) -> Plan {
        let area = self.safe_area();
        let gap = self.spacing();
        let page_h = self.page_button_height();
        let play_h = self.play_button_height();
        let bottom = area.y + area.height - self.hint_height() - gap;
        match self.layout {
            Layout::Wide => {
                let card_w = (area.width - gap) * CARD_SHARE;
                let play = Rect {
                    x: area.x + card_w + gap,
                    y: area.y + self.title_height() + gap,
                    width: area.width - card_w - gap,
                    height: play_h,
                };
                let page_w = (area.width - 3.0 * gap) / 4.0;
                let pages = std::array::from_fn(|i| Rect {
                    x: area.x + i as f32 * (page_w + gap),
                    y: bottom - page_h,
                    width: page_w,
                    height: page_h,
                });
                Plan { play, pages }
            }
            Layout::Narrow => {
                let page_w = (area.width - gap) / 2.0;
                let pages = std::array::from_fn(|i| Rect {
                    x: area.x + (i % 2) as f32 * (page_w + gap),
                    y: bottom - page_h - (1 - i / 2) as f32 * (page_h + gap),
                    width: page_w,
                    height: page_h,
                });
                let play = Rect {
                    x: area.x,
                    y: pages[0].y - gap - play_h,
                    width: area.width,
                    height: play_h,
                };
                Plan { play, pages }
            }
        }
    }

    /// Whether the page fits: its buttons inside the safe area with room for their labels,
    /// and room left for the island card, a row of extra buttons (Play anyway, Update, Back)
    /// and the hints.
    pub fn fits(&self) -> bool {
        let area = self.safe_area();
        if area.width <= 0.0 || area.height <= 0.0 {
            return false;
        }
        let plan = self.plan();
        if !plan.play.inside(&area) || !plan.pages.iter().all(|page| page.inside(&area)) {
            return false;
        }
        let gap = self.spacing();
        let page_h = self.page_button_height();
        let card_min = self.body() * CARD_MIN_EM;
        let label_fits = |label: &str, font: f32, width: f32| {
            label_width(label, font) + 2.0 * BUTTON_PAD_EM * font <= width
        };
        if !label_fits(LONGEST_PLAY, self.play_text(), plan.play.width)
            || !label_fits(LONGEST_PAGE, self.body(), plan.pages[0].width)
        {
            return false;
        }
        let top = area.y + self.title_height() + gap;
        match self.layout {
            // The action column holds Play and up to three more buttons beside the card.
            Layout::Wide => {
                let column = plan.play.height + 3.0 * (gap + page_h);
                let row_bottom = plan.pages[0].y - gap;
                label_fits(LONGEST_ACTION, self.play_text(), plan.play.width)
                    && top + column.max(card_min) <= row_bottom + 0.01
            }
            // Above Play: the card; between Play and the grid: one row of extra buttons.
            Layout::Narrow => {
                let extra_w = (area.width - 2.0 * gap) / 3.0;
                label_fits(LONGEST_ACTION, self.body(), extra_w)
                    && top + card_min + gap + gap + page_h <= plan.play.y + 0.01
            }
        }
    }
}

/// An estimate of `label`'s width at `font` pixels, never short of the drawn text.
fn label_width(label: &str, font: f32) -> f32 {
    label.chars().count() as f32 * CHAR_EM * font
}

/// The layout and theme for a window of `width_px` x `height_px` physical pixels at the
/// system's `scale_factor`, with `text_size`. Sizes follow the 1280x800 design scaled to the
/// window; a narrow screen (below 1.4:1) takes `Narrow`. When a layout does not fit, the other
/// one is tried, then both again a little smaller, so the buttons are always on screen.
pub fn choose(width_px: u32, height_px: u32, scale_factor: f32, text_size: TextSize) -> Theme {
    let scale_factor = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let width = (width_px as f32 / scale_factor).max(1.0);
    let height = (height_px as f32 / scale_factor).max(1.0);
    let preferred = if width / height < NARROW_BELOW {
        Layout::Narrow
    } else {
        Layout::Wide
    };
    let other = match preferred {
        Layout::Wide => Layout::Narrow,
        Layout::Narrow => Layout::Wide,
    };
    let theme = |layout: Layout, scale: f32| Theme {
        layout,
        width,
        height,
        scale,
        text_scale: scale * text_size.factor(),
        margin_x: width * SAFE_MARGIN,
        margin_y: height * SAFE_MARGIN,
    };
    let mut scale = (width.max(height) / DESIGN_LONG).min(width.min(height) / DESIGN_SHORT);
    while scale > MIN_SCALE {
        for layout in [preferred, other] {
            let candidate = theme(layout, scale);
            if candidate.fits() {
                return candidate;
            }
        }
        scale *= 0.95;
    }
    theme(preferred, MIN_SCALE)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The screens the launcher is tested at: Pixel Fold (6:5), iPad mini (3:2), 16:9,
    /// 16:10, the SteamOS handheld and the desktop window's minimum.
    const SCREENS: [(u32, u32, &str); 6] = [
        (2208, 1840, "6:5"),
        (2266, 1488, "3:2"),
        (1920, 1080, "16:9"),
        (2560, 1600, "16:10"),
        (1280, 800, "handheld"),
        (720, 480, "desktop minimum"),
    ];

    #[test]
    fn every_screen_and_text_size_fits_play_and_the_page_buttons_inside_the_safe_margin() {
        for (w, h, name) in SCREENS {
            for size in TextSize::ALL {
                for scale_factor in [1.0, 1.5, 2.0] {
                    let theme = choose(w, h, scale_factor, size);
                    assert!(theme.fits(), "{name} {size:?} x{scale_factor}: {theme:?}");
                    let area = theme.safe_area();
                    let window = Rect {
                        x: 0.0,
                        y: 0.0,
                        width: w as f32 / scale_factor,
                        height: h as f32 / scale_factor,
                    };
                    assert!(area.inside(&window), "{name} {size:?}");
                    assert!((area.x - window.width * 0.05).abs() < 0.01, "{name}");
                    assert!((area.y - window.height * 0.05).abs() < 0.01, "{name}");
                    let plan = theme.plan();
                    assert!(plan.play.inside(&area), "{name} {size:?}: {plan:?}");
                    for page in plan.pages {
                        assert!(page.inside(&area), "{name} {size:?}: {page:?}");
                    }
                    // The four page buttons never overlap each other or Play.
                    for (i, a) in plan.pages.iter().enumerate() {
                        assert!(!overlaps(a, &plan.play), "{name} {size:?}");
                        for b in &plan.pages[i + 1..] {
                            assert!(!overlaps(a, b), "{name} {size:?}");
                        }
                    }
                }
            }
        }
    }

    fn overlaps(a: &Rect, b: &Rect) -> bool {
        a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
    }

    #[test]
    fn six_by_five_is_narrow_and_sixteen_by_nine_and_ten_are_wide() {
        for size in TextSize::ALL {
            assert_eq!(
                choose(2208, 1840, 1.0, size).layout,
                Layout::Narrow,
                "{size:?}"
            );
            assert_eq!(
                choose(1920, 1080, 1.0, size).layout,
                Layout::Wide,
                "{size:?}"
            );
            assert_eq!(
                choose(2560, 1600, 1.0, size).layout,
                Layout::Wide,
                "{size:?}"
            );
            assert_eq!(
                choose(1280, 800, 1.0, size).layout,
                Layout::Wide,
                "{size:?}"
            );
            // The Pixel Fold at its own scale is still 6:5.
            assert_eq!(choose(2208, 1840, 2.625, size).layout, Layout::Narrow);
        }
        // 3:2 is wide at the sizes most people use.
        assert_eq!(
            choose(2266, 1488, 1.0, TextSize::Normal).layout,
            Layout::Wide
        );
        // Portrait is narrow.
        assert_eq!(
            choose(800, 1280, 1.0, TextSize::Normal).layout,
            Layout::Narrow
        );
    }

    #[test]
    fn body_text_is_at_least_22_px_on_the_handheld_with_normal_text() {
        let theme = choose(1280, 800, 1.0, TextSize::Normal);
        assert!(theme.body() >= 22.0, "{}", theme.body());
        assert_eq!(theme.layout, Layout::Wide);
        assert!(theme.ring() >= 3.0);
        // Bigger text sizes are bigger, Small is smaller.
        let body = |size| choose(1280, 800, 1.0, size).body();
        assert!(body(TextSize::Small) < body(TextSize::Normal));
        assert!(body(TextSize::Normal) < body(TextSize::Large));
        assert!(body(TextSize::Large) < body(TextSize::Larger));
        // A Retina-class 2560x1600 at 2x is the same handheld design.
        assert!(choose(2560, 1600, 2.0, TextSize::Normal).body() >= 22.0);
    }

    #[test]
    fn the_design_scales_with_the_screen_and_the_ring_never_thins() {
        let small = choose(720, 480, 1.0, TextSize::Normal);
        let big = choose(2560, 1600, 1.0, TextSize::Normal);
        assert!(small.body() < big.body());
        assert!((big.scale - 2.0).abs() < 0.01, "{}", big.scale);
        assert_eq!(small.ring(), 3.0);
        assert_eq!(big.ring(), 6.0);
    }

    #[test]
    fn a_zero_or_odd_window_still_gives_numbers() {
        let theme = choose(0, 0, 0.0, TextSize::Larger);
        assert!(theme.width >= 1.0 && theme.height >= 1.0);
        assert!(choose(100, 100, f32::NAN, TextSize::Normal).scale > 0.0);
    }

    #[test]
    fn window_mode_follows_the_flag_gamescope_and_steams_gamepad_ui() {
        assert_eq!(WindowMode::detect(false, None, false), WindowMode::Window);
        assert_eq!(
            WindowMode::detect(true, None, false),
            WindowMode::FullScreen
        );
        assert_eq!(
            WindowMode::detect(false, Some("gamescope"), false),
            WindowMode::FullScreen
        );
        assert_eq!(
            WindowMode::detect(false, None, true),
            WindowMode::FullScreen
        );
        assert_eq!(
            WindowMode::detect(false, Some("KDE"), false),
            WindowMode::Window
        );
        assert_eq!(WindowMode::Window.start_size(), (960.0, 600.0));
        assert_eq!(WindowMode::FullScreen.start_size(), (1280.0, 800.0));
    }

    #[test]
    fn text_size_round_trips_through_launcher_ini_and_keeps_the_other_lines() {
        let dir = crate::vm::scratch("text-size");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("launcher.ini");
        let before = "# the launcher's settings\ngame_folder = /games/acnh\n\n; hub\n[hub]\nname = kitchen\n";
        std::fs::write(&path, before).unwrap();
        assert_eq!(TextSize::load(&dir), TextSize::Normal);
        // The file without its text_size line is the file as it was: every other line and
        // comment kept, in order (a new key goes above the first section, where it stays flat).
        let without = |text: &str| {
            text.lines()
                .filter(|line| !line.starts_with("text_size"))
                .map(|line| {
                    format!(
                        "{line}
"
                    )
                })
                .collect::<String>()
        };
        for size in TextSize::ALL {
            size.save(&dir).unwrap();
            assert_eq!(TextSize::load(&dir), size);
            let text = std::fs::read_to_string(&path).unwrap();
            assert_eq!(without(&text), before, "{text}");
            assert_eq!(text.matches("text_size").count(), 1, "{text}");
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains(
                "
text_size = larger
[hub]
"
            ),
            "{text}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_missing_or_unknown_text_size_reads_as_normal() {
        let dir = crate::vm::scratch("text-size-unknown");
        assert_eq!(TextSize::load(&dir), TextSize::Normal);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("launcher.ini"), "text_size = huge\n").unwrap();
        assert_eq!(TextSize::load(&dir), TextSize::Normal);
        std::fs::write(dir.join("launcher.ini"), "text_size = LARGER\n").unwrap();
        assert_eq!(TextSize::load(&dir), TextSize::Larger);
        std::fs::write(dir.join("launcher.ini"), "not a setting\n").unwrap();
        assert_eq!(TextSize::load(&dir), TextSize::Normal);
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(TextSize::parse(None), TextSize::Normal);
        assert_eq!(TextSize::from_index(7), TextSize::Normal);
        assert_eq!(TextSize::from_index(-1), TextSize::Normal);
        for size in TextSize::ALL {
            assert_eq!(TextSize::from_index(size.index() as i32), size);
            assert_eq!(TextSize::parse(Some(size.as_str())), size);
        }
    }
}
