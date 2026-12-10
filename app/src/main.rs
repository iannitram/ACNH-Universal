//! Desktop binary entry point for the Slint launcher (`acnh-app`).
//!
//! Resolves platform directories, detects whether `--fullscreen`, `gamescope`, or Steam Game Mode
//! requires borderless fullscreen layout, ensures the cached save-card thumbnail directory exists,
//! and hands control to [`acnh_app::shell::run`].

use acnh_app::shell::{run, ShellConfig};
use acnh_app::vm::layout::WindowMode;
use acnh_core::platform::{AppDirs, Os, Vars};

/// Full screen for the Steam shortcut (`--fullscreen`), gamescope and Steam's gamepad UI:
/// no window chrome, the 5% safe margins. Anything else is a window: 960x600 to start,
/// 720x480 at the least (`ui/main.slint`).
fn window_mode(flag: bool, desktop: Option<&str>, gamepad_ui: bool) -> WindowMode {
    WindowMode::detect(flag, desktop, gamepad_ui)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let os = Os::current();
    let vars = Vars::from_lookup(os, |name| std::env::var(name).ok())?;
    let dirs = AppDirs::for_os(os, &vars);
    // A game an older `acnh-universal build` left in its old folder moves into the prepared
    // folder, where Prepare, Continue and Share this build look (#834).
    if let Err(error) = acnh_core::prepare::adopt_old_build_folder(os, &dirs) {
        eprintln!("could not move the game build made here into the prepared folder: {error}");
    }
    let launcher = std::env::current_exe()?;
    let picture = acnh_core::steam::launcher_picture(&dirs);
    let config = ShellConfig {
        vars,
        dirs,
        os,
        launcher,
        picture,
        fullscreen: window_mode(
            std::env::args_os().any(|arg| arg == "--fullscreen"),
            std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref(),
            std::env::var_os("SteamGamepadUI").is_some(),
        ) == WindowMode::FullScreen,
    };
    run(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_mode_follows_arguments_and_gamescope() {
        assert_eq!(window_mode(false, None, false), WindowMode::Window);
        assert_eq!(window_mode(true, None, false), WindowMode::FullScreen);
        assert_eq!(
            window_mode(false, Some("gamescope"), false),
            WindowMode::FullScreen
        );
        assert_eq!(window_mode(false, None, true), WindowMode::FullScreen);
        assert_eq!(
            window_mode(false, Some("desktop"), false),
            WindowMode::Window
        );
    }
}
