use acnh_core::platform::{AppDirs, Os, Vars};
use std::fs;
use std::path::{Path, PathBuf};

fn vars(root: &Path) -> Vars {
    Vars {
        home: root.join("home"),
        data: root.join("data"),
        config: root.join("config"),
    }
}

fn value(env: &[(String, String)], key: &str) -> Option<PathBuf> {
    env.iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| PathBuf::from(value))
}

fn launcher(root: &Path, os: Os) -> PathBuf {
    let program = if os == Os::Windows {
        "acnh.exe"
    } else {
        "acnh-app"
    };
    root.join("Applications/ACNH-Universal").join(program)
}

#[test]
fn play_reads_the_build_it_made_when_no_packed_game_is_beside_it() {
    for os in [Os::Linux, Os::Windows] {
        let root = tempfile::tempdir().unwrap();
        let vars = vars(root.path());
        let dirs = AppDirs::for_os(os, &vars);
        let prepared = dirs.data_root().join("prepared");
        fs::create_dir_all(prepared.join("analysis")).unwrap();
        fs::write(prepared.join("analysis/main.bin"), b"").unwrap();

        let env = acnh_cli::play_env(os, &vars, &launcher(root.path(), os)).unwrap();

        assert_eq!(value(&env, "NX_GAME_ROOT"), Some(prepared), "{os:?}");
        assert_eq!(value(&env, "NX_DATA_ROOT"), Some(dirs.data_root()));
    }
}

#[test]
fn a_packed_game_beside_the_player_still_wins() {
    for os in [Os::Linux, Os::Windows] {
        let root = tempfile::tempdir().unwrap();
        let vars = vars(root.path());
        let dirs = AppDirs::for_os(os, &vars);
        let prepared = dirs.data_root().join("prepared");
        fs::create_dir_all(prepared.join("analysis")).unwrap();
        fs::write(prepared.join("analysis/main.bin"), b"").unwrap();
        let launcher = launcher(root.path(), os);
        let packed = launcher.parent().unwrap().join("game");
        fs::create_dir_all(packed.join("analysis")).unwrap();
        fs::write(packed.join("analysis/main.bin"), b"").unwrap();

        let env = acnh_cli::play_env(os, &vars, &launcher).unwrap();

        assert_eq!(value(&env, "NX_GAME_ROOT"), Some(packed), "{os:?}");
    }
}
