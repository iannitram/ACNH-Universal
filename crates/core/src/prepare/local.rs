//! The local build: one set of steps that turns a checked game folder into a player on this
//! device, used by the CLI's `build`, the launcher's first run and its Build action alike
//! (#348). It reads the two settings files, makes the [`Request`], and after the prepare
//! assembles the player, packs the contained folder and remembers the game folder.

use super::{
    app_out_dir_for, assemble, bundle_mods_optional, bundled_mods_folder, delivery_folder,
    delivery_subfolder, pack_folder, FanMods, ProcessRunner, Request,
};
use crate::config::Config;
use crate::error::{Error, Result};
use crate::gamefolder::GameFolder;
use crate::platform::{AppDirs, Os};
use std::fs;
use std::path::{Path, PathBuf};

/// The settings file at `path`; a missing file is empty settings.
pub fn read_settings(path: &Path) -> Result<Config> {
    match std::fs::read_to_string(path) {
        Ok(text) => Config::parse(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(error) => Err(Error::Io(format!(
            "cannot read {}: {error}",
            path.display()
        ))),
    }
}

/// The request to prepare `target` into `out`. `deliver` says whether the Apple targets'
/// deliverable goes to the Dropbox delivery folder (it does on the Mac, and for the CLI).
pub fn local_request(
    dirs: &AppDirs,
    home: &Path,
    game: GameFolder,
    target: Os,
    out: PathBuf,
    deliver: bool,
) -> Result<Request> {
    let config = read_settings(&dirs.data_root().join("config.ini"))?;
    let launcher = read_settings(&dirs.config.join("launcher.ini"))?;
    Ok(Request {
        game,
        out,
        target,
        jobs: 0,
        source: None,
        fan_mods: FanMods::for_target(&config, target),
        delivery: delivery_subfolder(target)
            .filter(|_| deliver)
            .map(|subfolder| delivery_folder(&launcher, home, subfolder)),
        install: (target == Os::Mac).then(|| dirs.install()),
    })
}

/// Puts the bundled mods (`tools/bundle_mods.sh`) beside the player in the install folder, so
/// the runtime finds `<install>/mods/bundle.txt` and copies the SpeedFix's files into the data
/// root. They are optional: offline, the install goes without them and the runtime's fallback
/// log says why 60 runs at 30. A failure is returned as a warning, naming the reason.
fn install_bundled_mods(dirs: &AppDirs, out: &Path, install: &Path) -> Result<Vec<String>> {
    let (dest, mods, cache) = bundled_mods_folder(out);
    let Some(root) = mods_source_root(dirs) else {
        return Ok(vec![format!(
            "the bundled mods (mods/speedfix60, mods/ptbr) were not made: tools/bundle_mods.sh \
             is not in the source this build runs from ({})",
            super::repo_root().display()
        )]);
    };
    let mut runner = ProcessRunner::new(root, 0);
    let bundle = bundle_mods_optional(&mut runner, &dest, &cache, &mods);
    let warnings = runner.take_warnings();
    let Some(bundle) = bundle else {
        return Ok(warnings);
    };
    fs::create_dir_all(install)?;
    let staging = install.join(".mods-new");
    let _ = fs::remove_dir_all(&staging);
    crate::fsutil::copy_tree_following_links(&bundle, &staging)?;
    let target = install.join("mods");
    let old = install.join(".mods-old");
    let _ = fs::remove_dir_all(&old);
    if target.exists() {
        fs::rename(&target, &old)?;
    }
    fs::rename(&staging, &target)?;
    let _ = fs::remove_dir_all(&old);
    Ok(warnings)
}

/// The source folder `tools/bundle_mods.sh` runs from: the checkout this was built in, else the
/// packaged source (or Prepare's writable copy of it under the data root). A release's install
/// has no checkout beside it, and the path baked in at build time does not exist there.
fn mods_source_root(dirs: &AppDirs) -> Option<PathBuf> {
    let checkout = super::repo_root();
    if checkout.join("tools/bundle_mods.sh").is_file() {
        return Some(checkout);
    }
    if let Some(commit) = super::app_commit() {
        let copy = dirs.data.join("source").join(commit);
        if copy.join("tools/bundle_mods.sh").is_file() {
            return Some(copy);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let packaged = super::packaged_source(&exe)?;
    packaged
        .join("tools/bundle_mods.sh")
        .is_file()
        .then_some(packaged)
}

/// The launcher's assets a Steam shortcut needs, by target: the picture its artwork is made
/// from, and on Windows the icon too.
fn launcher_assets(target: Os) -> &'static [&'static str] {
    if target == Os::Windows {
        &[crate::steam::LAUNCHER_PICTURE, "acnhrecomp.ico"]
    } else {
        &[crate::steam::LAUNCHER_PICTURE]
    }
}

/// Copies the launcher's assets (`launcher_assets`) from `assets` (`steam::assets_dir`) into
/// the install folder beside the player, so a build a hub publishes carries them and a device
/// that pulls it can add the Steam shortcut with its artwork (#668; `steam::launcher_picture`
/// finds the copy). A copy already there is kept when the launcher has none; one missing from
/// both is a warning, not a failure.
pub fn install_launcher_assets(assets: &Path, install: &Path, target: Os) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    fs::create_dir_all(install)?;
    for name in launcher_assets(target) {
        let from = assets.join(name);
        let to = install.join(name);
        if from.is_file() {
            // The launcher may run from the install folder itself: never copy a file onto itself.
            let same = fs::canonicalize(&to)
                .is_ok_and(|to| fs::canonicalize(&from).is_ok_and(|from| from == to));
            if !same {
                fs::copy(&from, &to)?;
            }
        } else if !to.is_file() {
            warnings.push(format!(
                "the launcher's {name} is not in {}: a device that pulls this build cannot add \
                 the Steam shortcut's artwork",
                assets.display()
            ));
        }
    }
    Ok(warnings)
}

/// What follows a prepare that made `out` for `target`: the bare player becomes a
/// self-contained one in the install folder, and on this device's own Linux or Windows the
/// contained folder is packed. The Apple targets have nothing to assemble here (their
/// deliverable is in Dropbox), and neither has Android (the APK is its player). Returns the assembled player, and the warnings of the bundled
/// mods (a failure is not fatal: the install runs at 30 fps without them).
pub fn finish_local_build(
    dirs: &AppDirs,
    home: &Path,
    launcher: &Config,
    target: Os,
    out: &Path,
) -> Result<(Option<PathBuf>, Vec<String>)> {
    if matches!(target, Os::Ios | Os::Mac | Os::Android) {
        return Ok((None, Vec::new()));
    }
    let player = assemble(target, &out.join("build"), &dirs.install())?;
    let mut warnings = Vec::new();
    if target == Os::current() && matches!(target, Os::Linux | Os::Windows) {
        warnings = install_bundled_mods(dirs, out, &dirs.install())?;
        let assets = crate::steam::assets_dir()?;
        warnings.extend(install_launcher_assets(&assets, &dirs.install(), target)?);
        let local_data = dirs.data.parent().unwrap_or(&dirs.data);
        let app_dir = app_out_dir_for(target, launcher, local_data, home);
        pack_folder(&std::env::current_exe()?, &dirs.install(), out, &app_dir)?;
    }
    Ok((Some(player), warnings))
}

/// Remember `game` as this device's game folder (`launcher.ini`'s `game_folder`).
pub fn save_game_folder(dirs: &AppDirs, game: &Path) -> Result<()> {
    let value = game.to_string_lossy();
    if value.contains(['\r', '\n']) {
        return Err(Error::Config("game_folder must be a single line".into()));
    }
    let path = dirs.config.join("launcher.ini");
    let mut launcher = read_settings(&path)?;
    launcher.set("game_folder", &value);
    std::fs::create_dir_all(&dirs.config)?;
    crate::platform::atomic_write(&path, launcher.to_text().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::Version;

    fn dirs(root: &Path) -> AppDirs {
        AppDirs {
            config: root.join("config"),
            data: root.join("data"),
        }
    }

    fn game() -> GameFolder {
        GameFolder {
            root: PathBuf::from("game"),
            exefs: PathBuf::from("game/exefs"),
            romfs: PathBuf::from("game/romfs"),
            aoc: Vec::new(),
            from_importer: false,
            version: Version::V3_0_2,
        }
    }

    #[test]
    fn the_launcher_assets_go_beside_the_player_by_target() {
        let temp = tempfile::tempdir().unwrap();
        let assets = temp.path().join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::write(assets.join("acnhrecomp.png"), b"picture").unwrap();
        std::fs::write(assets.join("acnhrecomp.ico"), b"icon").unwrap();
        for (target, ico) in [(Os::Linux, false), (Os::Windows, true)] {
            let install = temp.path().join(target.key());
            assert!(install_launcher_assets(&assets, &install, target)
                .unwrap()
                .is_empty());
            assert_eq!(
                fs::read(install.join("acnhrecomp.png")).unwrap(),
                b"picture"
            );
            assert_eq!(install.join("acnhrecomp.ico").is_file(), ico);
        }
        // The launcher runs from the install folder: its own files stay as they are.
        let linux = temp.path().join("linux");
        assert!(install_launcher_assets(&linux, &linux, Os::Linux)
            .unwrap()
            .is_empty());
        assert_eq!(fs::read(linux.join("acnhrecomp.png")).unwrap(), b"picture");
    }

    #[test]
    fn missing_launcher_assets_keep_the_installed_copy_or_warn() {
        let temp = tempfile::tempdir().unwrap();
        let empty = temp.path().join("empty");
        let install = temp.path().join("install");
        std::fs::create_dir_all(&install).unwrap();
        let warnings = install_launcher_assets(&empty, &install, Os::Linux).unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("acnhrecomp.png"));
        std::fs::write(install.join("acnhrecomp.png"), b"pulled").unwrap();
        assert!(install_launcher_assets(&empty, &install, Os::Linux)
            .unwrap()
            .is_empty());
        assert_eq!(fs::read(install.join("acnhrecomp.png")).unwrap(), b"pulled");
    }

    #[test]
    fn a_missing_settings_file_is_empty() {
        let temp = tempfile::tempdir().unwrap();
        let config = read_settings(&temp.path().join("none.ini")).unwrap();
        assert_eq!(config.get("game_folder"), None);
    }

    #[test]
    fn the_game_folder_is_saved_beside_the_other_launcher_settings() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = dirs(temp.path());
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(dirs.config.join("launcher.ini"), "hub_name=kitchen\n").unwrap();
        save_game_folder(&dirs, Path::new("/example/game")).unwrap();
        let launcher = read_settings(&dirs.config.join("launcher.ini")).unwrap();
        assert_eq!(launcher.get("game_folder"), Some("/example/game"));
        assert_eq!(launcher.get("hub_name"), Some("kitchen"));
        assert!(save_game_folder(&dirs, Path::new("a\nb")).is_err());
    }

    #[test]
    fn the_request_follows_the_two_settings_files() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = dirs(temp.path());
        std::fs::create_dir_all(dirs.data_root()).unwrap();
        std::fs::write(dirs.data_root().join("config.ini"), "mods.ptbr=true\n").unwrap();
        let home = temp.path().join("home");
        let out = temp.path().join("out");
        let request = local_request(&dirs, &home, game(), Os::Linux, out.clone(), true).unwrap();
        assert_eq!(request.out, out);
        assert!(request.fan_mods.ptbr);
        assert!(request.fan_mods.speedfix);
        assert_eq!(request.delivery, None);
        assert_eq!(request.install, None);
        let apple = local_request(&dirs, &home, game(), Os::Ios, out.clone(), true).unwrap();
        assert_eq!(
            apple.delivery,
            Some(delivery_folder(&Config::default(), &home, "ios"))
        );
        let held_back = local_request(&dirs, &home, game(), Os::Ios, out, false).unwrap();
        assert_eq!(held_back.delivery, None);
    }

    #[test]
    fn the_apple_targets_have_nothing_to_assemble_here() {
        let temp = tempfile::tempdir().unwrap();
        let dirs = dirs(temp.path());
        let done = finish_local_build(&dirs, temp.path(), &Config::default(), Os::Ios, temp.path())
            .unwrap();
        assert_eq!(done, (None, Vec::new()));
    }
}
