//! Cloud-first game download and initial island save sync for the first-run wizard.
//!
//! Streams the prepared Linux game bundle from Dropbox `/acnh-universal-game/<os>/` using the
//! configured `save-relay` credentials, verifies per-file sizes and SHA-256 digests before atomic
//! placement so cancelled downloads can resume cleanly, and pulls the latest island save.

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use super::runner::{os_slug, sync_island};
use crate::vm::first_run::Event;
use acnh_core::platform::AppDirs;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use acnh_core::platform::Os;
use std::path::Path;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::path::PathBuf;
use std::sync::atomic::AtomicU8;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::sync::Arc;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(super) fn cloud_download_and_sync(
    dirs: &AppDirs,
    home: &Path,
    sender: &Sender<(u64, Event)>,
    generation: u64,
    cancelled: &AtomicU8,
) -> acnh_core::Result<Option<String>> {
    let sr_vars = save_relay::platform::PathVars::current()
        .map_err(|e| acnh_core::Error::Saves(e.to_string()))?;
    let sr_dirs = save_relay::platform::AppDirs::from_vars(&sr_vars);
    let creds = acnh_core::relay::system_credentials(dirs);
    let transport = Arc::new(save_relay::http::UreqTransport::new());
    let relay = acnh_core::relay::open(&sr_dirs, &*creds, transport)?
        .ok_or_else(|| acnh_core::Error::Saves("Save sync is not set up. Sign in first.".into()))?;
    std::fs::create_dir_all(&dirs.data)?;
    let mut last = u8::MAX;
    let mut watch = |done: u64, total: u64| {
        if cancelled.load(Ordering::SeqCst) != 0 {
            return false;
        }
        if let Some(percent) = (done.min(total) * 100).checked_div(total) {
            let percent = percent as u8;
            if percent != last {
                last = percent;
                let _ = sender.send((generation, Event::Progress(percent)));
            }
        }
        true
    };
    let game_dir = acnh_core::relay::download_game_from_relay_watched(
        &relay,
        &dirs.data,
        &dirs.data.join("game"),
        crate::fleet_report::free_bytes(dirs),
        os_slug(Os::current()),
        // What this app accepts, never the manifest's own: the supported versions' build ids and
        // the runtime ABI this app was built with (#339).
        &acnh_core::appgame::supported_build_ids(),
        acnh_core::appgame::EXPECTED_NX_GAME_ABI,
        &mut watch,
    )?;
    // From here the install runs to its end: a cancel now is told so (as the Build does).
    if cancelled
        .compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err(acnh_core::Error::Build("download cancelled".into()));
    }
    install_downloaded_desktop_game(&game_dir, &dirs.install())?;
    let save_dir = dirs.data_root().join("user/device_save");
    std::fs::create_dir_all(&save_dir)?;
    Ok(sync_island(&relay, &save_dir, home))
}

/// Put the downloaded game in place from a staged folder, all or nothing: every file is first
/// set beside the install (the downloaded tree is the stage), then each is swapped in with the
/// file it replaces kept aside; an error puts the old files back and removes the new ones, so
/// a failed install never leaves a mix. `root/config.ini` and `root/user` (the player's) are
/// never touched.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn install_downloaded_desktop_game(game_dir: &Path, install_dir: &Path) -> acnh_core::Result<()> {
    make_tree_writable(game_dir)?;
    std::fs::create_dir_all(install_dir)?;
    let backup = install_dir.with_file_name("install.previous");
    let _ = make_tree_writable(&backup);
    let _ = std::fs::remove_dir_all(&backup);
    let mut journal = Vec::new();
    let result =
        move_game_tree(game_dir, game_dir, install_dir, &backup, &mut journal).and_then(|()| {
            let manifest_src = game_dir.join("manifest.json");
            if manifest_src.is_file() {
                swap_in(
                    &manifest_src,
                    &install_dir.join("manifest.json"),
                    false,
                    &backup.join("manifest.json"),
                    &mut journal,
                )?;
            }
            Ok(())
        });
    if let Err(error) = result {
        roll_back(&journal);
        let _ = make_tree_writable(&backup);
        let _ = std::fs::remove_dir_all(&backup);
        return Err(error);
    }
    let _ = make_tree_writable(&backup);
    let _ = std::fs::remove_dir_all(&backup);
    let _ = std::fs::remove_dir_all(game_dir);
    Ok(())
}

/// One swapped-in file: where it went, and where the file it replaced was set aside.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct Swapped {
    src: PathBuf,
    dst: PathBuf,
    aside: Option<PathBuf>,
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn roll_back(journal: &[Swapped]) {
    for swapped in journal.iter().rev() {
        // The new file goes back to the stage, the old one back to its place.
        if std::fs::rename(&swapped.dst, &swapped.src).is_err() {
            let _ = std::fs::remove_file(&swapped.dst);
        }
        if let Some(aside) = &swapped.aside {
            if std::fs::rename(aside, &swapped.dst).is_err()
                && std::fs::copy(aside, &swapped.dst).is_ok()
            {
                let _ = std::fs::remove_file(aside);
            }
        }
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn make_tree_writable(path: &Path) -> acnh_core::Result<()> {
    let Ok(meta) = std::fs::metadata(path) else {
        return Ok(());
    };
    let mut perms = meta.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = perms.mode();
        perms.set_mode(if meta.is_dir() {
            mode | 0o700
        } else {
            mode | 0o200
        });
    }
    #[cfg(not(unix))]
    {
        // Windows has only the read-only attribute: clearing it is what "writable" means there.
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
    }
    std::fs::set_permissions(path, perms)?;
    if meta.is_dir() {
        for entry in std::fs::read_dir(path)? {
            make_tree_writable(&entry?.path())?;
        }
    }
    Ok(())
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn move_game_tree(
    root: &Path,
    dir: &Path,
    install_dir: &Path,
    backup: &Path,
    journal: &mut Vec<Swapped>,
) -> acnh_core::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .map_err(|e| acnh_core::Error::Io(e.to_string()))?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str == "manifest.json"
            || rel_str == "root/config.ini"
            || rel_str == "root/user"
            || rel_str.starts_with("root/user/")
        {
            continue;
        }
        if path.is_dir() {
            move_game_tree(root, &path, install_dir, backup, journal)?;
        } else if path.is_file() {
            let executable = rel_str == "acnh"
                || rel_str.ends_with(".exe")
                || rel_str.contains(".so")
                || rel_str.ends_with(".dylib");
            swap_in(
                &path,
                &install_dir.join(rel),
                executable,
                &backup.join(rel),
                journal,
            )?;
        }
    }
    Ok(())
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn swap_in(
    src: &Path,
    dst: &Path,
    executable: bool,
    aside: &Path,
    journal: &mut Vec<Swapped>,
) -> acnh_core::Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut set_aside = None;
    if dst.exists() {
        let _ = make_tree_writable(dst);
        if let Some(parent) = aside.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(dst, aside)?;
        set_aside = Some(aside.to_path_buf());
    }
    // Journalled before the move, so a half-done move is undone too.
    journal.push(Swapped {
        src: src.to_path_buf(),
        dst: dst.to_path_buf(),
        aside: set_aside,
    });
    if std::fs::rename(src, dst).is_err() {
        std::fs::copy(src, dst)?;
        let _ = std::fs::remove_file(src);
    }
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dst, std::fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    Ok(())
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub(super) fn cloud_download_and_sync(
    _dirs: &AppDirs,
    _home: &Path,
    _sender: &Sender<(u64, Event)>,
    _generation: u64,
    _cancelled: &AtomicU8,
) -> acnh_core::Result<Option<String>> {
    Err(acnh_core::Error::Unsupported(
        "Cloud download uses the mobile app downloader on this platform.".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn a_downloaded_game_replaces_the_old_files_and_keeps_the_players_own() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path().join("game");
        let install = root.path().join("install");
        write(&game.join("acnh"), "new player");
        write(&game.join("romfs.pak"), "new pak");
        write(&game.join("manifest.json"), "{}");
        write(&game.join("root/config.ini"), "downloaded");
        write(&install.join("acnh"), "old player");
        write(&install.join("root/config.ini"), "mine");
        write(&install.join("root/user/save"), "island");
        install_downloaded_desktop_game(&game, &install).unwrap();
        let read = |p: &str| std::fs::read_to_string(install.join(p)).unwrap();
        assert_eq!(read("acnh"), "new player");
        assert_eq!(read("romfs.pak"), "new pak");
        assert_eq!(read("manifest.json"), "{}");
        assert_eq!(read("root/config.ini"), "mine");
        assert_eq!(read("root/user/save"), "island");
        assert!(!game.exists());
        assert!(!root.path().join("install.previous").exists());
    }

    #[test]
    fn a_failed_install_puts_the_old_game_back_whole() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path().join("game");
        let install = root.path().join("install");
        write(&game.join("a.bin"), "new a");
        write(&game.join("z/inner"), "new z");
        write(&install.join("a.bin"), "old a");
        // A file where the game needs a folder: whichever is swapped first, the other fails.
        write(&install.join("z"), "old z");
        assert!(install_downloaded_desktop_game(&game, &install).is_err());
        assert_eq!(
            std::fs::read_to_string(install.join("a.bin")).unwrap(),
            "old a"
        );
        assert_eq!(std::fs::read_to_string(install.join("z")).unwrap(), "old z");
        assert!(!root.path().join("install.previous").exists());
        // The staged game is whole again for another try.
        assert_eq!(
            std::fs::read_to_string(game.join("a.bin")).unwrap(),
            "new a"
        );
        assert_eq!(
            std::fs::read_to_string(game.join("z/inner")).unwrap(),
            "new z"
        );
    }
}
