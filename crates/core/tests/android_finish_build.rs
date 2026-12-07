//! `build --target android` ends with exit 0 once Prepare's android target has delivered:
//! the APK is Android's player, so there is nothing to assemble on the hub.

use acnh_core::config::Config;
use acnh_core::platform::{AppDirs, Os};
use acnh_core::prepare::finish_local_build;

fn dirs(root: &std::path::Path) -> AppDirs {
    AppDirs {
        config: root.join("config"),
        data: root.join("data"),
    }
}

#[test]
fn android_has_nothing_to_assemble_on_the_hub() {
    let temp = tempfile::tempdir().unwrap();
    let dirs = dirs(temp.path());
    let done = finish_local_build(
        &dirs,
        temp.path(),
        &Config::default(),
        Os::Android,
        temp.path(),
    )
    .expect("an android build has no player to assemble: Ok, not an error");
    assert_eq!(done, (None, Vec::<String>::new()));
}

#[test]
fn android_leaves_the_install_folder_alone() {
    let temp = tempfile::tempdir().unwrap();
    let dirs = dirs(temp.path());
    let _ = finish_local_build(
        &dirs,
        temp.path(),
        &Config::default(),
        Os::Android,
        temp.path(),
    );
    assert!(
        !dirs.install().exists(),
        "nothing is written to the desktop install for android"
    );
}
