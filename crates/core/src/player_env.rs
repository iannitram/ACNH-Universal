//! The environment the launcher hands the player at start, one builder for the app and the
//! command line (SPEC.md M1, M4; #171). On the Mac the data root and its `logs/` are made
//! first (the player opens its log with `fopen` and makes no folder for it), and the player
//! reads the game from inside the app.

use crate::error::Result;
use crate::platform::{AppDirs, Os};
use std::path::{Path, PathBuf};

/// The contained `game` folder beside `launcher` (Mac `.app/Contents/Resources/game` or
/// Linux/Windows `<folder>/game`).
fn own_game(os: Os, launcher: &Path) -> Option<PathBuf> {
    match os {
        Os::Mac => Some(launcher.parent()?.parent()?.join("Resources/game")),
        Os::Linux | Os::Windows => Some(launcher.parent()?.join("game")),
        _ => None,
    }
}

/// The packed game beside `launcher`, when it can be played: the Mac app's `game` folder,
/// or Linux/Windows' `<folder>/game` holding `analysis/main.bin`.
pub fn packed_game(os: Os, launcher: &Path) -> Option<PathBuf> {
    match os {
        Os::Mac => own_game(os, launcher).filter(|game| game.is_dir()),
        Os::Linux | Os::Windows => {
            own_game(os, launcher).filter(|game| game.join("analysis/main.bin").is_file())
        }
        _ => None,
    }
}

/// Make the data root's logs folder where needed, then build the player's environment.
/// `game_root` is the game folder the caller already settled on (the app's local prepare);
/// `None` lets the launcher's own contained game stand in.
///
/// - Every OS: `NX_DATA_ROOT` is the data root.
/// - Mac: the data root and `logs/` are created; `NX_LOG` is `<data root>/logs/nx.log`;
///   `NX_GAME_ROOT` is the app's own `Contents/Resources/game` when it holds one; it wins over
///   a local prepare on the same Mac.
/// - Linux and Windows: `NX_GAME_ROOT` is `<folder>/game` when running inside a packed folder
///   (it holds `analysis/main.bin`), winning over a local prepare; otherwise `NX_GAME_ROOT` is
///   set only when a local prepare names one.
/// - Other OSes: `NX_GAME_ROOT` only when a local prepare names one.
pub fn player_env(
    os: Os,
    dirs: &AppDirs,
    launcher: &Path,
    mut game_root: Option<PathBuf>,
) -> Result<Vec<(String, String)>> {
    let mut env = vec![(
        "NX_DATA_ROOT".to_string(),
        dirs.data_root().display().to_string(),
    )];
    if os == Os::Mac {
        std::fs::create_dir_all(dirs.logs())?;
        env.push((
            "NX_LOG".into(),
            dirs.logs().join("nx.log").display().to_string(),
        ));
        if game_root.is_none() {
            game_root = packed_game(Os::Mac, launcher);
        }
    } else if matches!(os, Os::Linux | Os::Windows) {
        if let Some(packed) = packed_game(os, launcher) {
            game_root = Some(packed);
        }
    }
    if let Some(game_root) = game_root {
        env.push(("NX_GAME_ROOT".into(), game_root.display().to_string()));
    }
    Ok(env)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Vars;

    fn vars(root: &Path) -> Vars {
        Vars {
            home: root.join("home"),
            data: root.join("data"),
            config: root.join("config"),
        }
    }

    fn value<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
        env.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    fn path(env: &[(String, String)], key: &str) -> Option<PathBuf> {
        value(env, key).map(PathBuf::from)
    }

    fn mac_app(root: &Path, with_game: bool) -> PathBuf {
        let contents = root.join("ACNH-Universal.app/Contents");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        if with_game {
            std::fs::create_dir_all(contents.join("Resources/game/analysis")).unwrap();
        }
        contents.join("MacOS/acnh-app")
    }

    #[test]
    fn the_mac_app_gets_its_log_its_data_root_and_its_own_game() {
        let root = tempfile::tempdir().unwrap();
        let dirs = AppDirs::for_os(Os::Mac, &vars(root.path()));
        let launcher = mac_app(root.path(), true);
        let env = player_env(Os::Mac, &dirs, &launcher, None).unwrap();
        assert_eq!(path(&env, "NX_DATA_ROOT"), Some(dirs.data_root()));
        assert_eq!(
            path(&env, "NX_LOG"),
            Some(dirs.data_root().join("logs/nx.log"))
        );
        assert_eq!(
            path(&env, "NX_GAME_ROOT"),
            Some(
                root.path()
                    .join("ACNH-Universal.app/Contents/Resources/game")
            )
        );
        assert!(dirs.logs().is_dir());
    }

    #[test]
    fn the_mac_without_a_game_folder_sets_no_game_root_but_still_makes_the_logs() {
        let root = tempfile::tempdir().unwrap();
        let dirs = AppDirs::for_os(Os::Mac, &vars(root.path()));
        let launcher = mac_app(root.path(), false);
        let env = player_env(Os::Mac, &dirs, &launcher, None).unwrap();
        assert_eq!(value(&env, "NX_GAME_ROOT"), None);
        assert!(value(&env, "NX_LOG").is_some());
        assert!(dirs.logs().is_dir());
    }

    #[test]
    fn a_game_root_the_caller_chose_is_kept_where_nothing_contained_wins() {
        let root = tempfile::tempdir().unwrap();
        let chosen = root.path().join("prepared");
        for os in [Os::Linux, Os::Windows, Os::Mac] {
            let dirs = AppDirs::for_os(os, &vars(root.path()));
            let env = player_env(
                os,
                &dirs,
                &root.path().join("x/acnh-app"),
                Some(chosen.clone()),
            )
            .unwrap();
            assert_eq!(path(&env, "NX_GAME_ROOT"), Some(chosen.clone()), "{os:?}");
        }
    }

    #[test]
    fn a_packed_game_beside_the_launcher_wins_over_a_caller_game_root_on_linux_and_windows() {
        for (os, launcher) in [(Os::Linux, "acnh-app"), (Os::Windows, "acnh-app.exe")] {
            let root = tempfile::tempdir().unwrap();
            let dirs = AppDirs::for_os(os, &vars(root.path()));
            let chosen = root.path().join("prepared");
            std::fs::create_dir_all(chosen.join("analysis")).unwrap();
            std::fs::write(chosen.join("analysis/main.bin"), b"").unwrap();
            let packed = root.path().join("Applications/ACNH-Universal");
            std::fs::create_dir_all(packed.join("game/analysis")).unwrap();
            std::fs::write(packed.join("game/analysis/main.bin"), b"").unwrap();
            let env = player_env(os, &dirs, &packed.join(launcher), Some(chosen.clone())).unwrap();
            assert_eq!(
                path(&env, "NX_GAME_ROOT"),
                Some(packed.join("game")),
                "{os:?}"
            );
        }
    }

    #[test]
    fn a_packed_folder_on_linux_and_windows_plays_its_own_game() {
        for (os, launcher) in [(Os::Linux, "acnh-app"), (Os::Windows, "acnh-app.exe")] {
            let root = tempfile::tempdir().unwrap();
            let dirs = AppDirs::for_os(os, &vars(root.path()));
            let packed = root.path().join("Applications/ACNH-Universal");
            std::fs::create_dir_all(packed.join("game/analysis")).unwrap();
            std::fs::write(packed.join("game/analysis/main.bin"), b"").unwrap();
            let env = player_env(os, &dirs, &packed.join(launcher), None).unwrap();
            assert_eq!(path(&env, "NX_GAME_ROOT"), Some(packed.join("game")));
            assert_eq!(path(&env, "NX_DATA_ROOT"), Some(dirs.data_root()));
            assert_eq!(value(&env, "NX_LOG"), None);
        }
    }

    #[test]
    fn a_launcher_without_a_game_sets_no_game_root_and_makes_no_folders() {
        for os in [Os::Linux, Os::Windows] {
            let root = tempfile::tempdir().unwrap();
            let dirs = AppDirs::for_os(os, &vars(root.path()));
            let env =
                player_env(os, &dirs, &root.path().join("mount/usr/bin/acnh-app"), None).unwrap();
            assert_eq!(value(&env, "NX_GAME_ROOT"), None);
            assert_eq!(value(&env, "NX_LOG"), None);
            assert!(!root.path().join("data").exists());
        }
    }

    #[test]
    fn other_systems_set_only_the_data_root() {
        let root = tempfile::tempdir().unwrap();
        let dirs = AppDirs::for_os(Os::Android, &vars(root.path()));
        let env = player_env(Os::Android, &dirs, Path::new("/x/y/z"), None).unwrap();
        assert_eq!(env.len(), 1);
        assert_eq!(path(&env, "NX_DATA_ROOT"), Some(dirs.data_root()));
    }
}
