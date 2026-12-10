//! Integration tests for `platform::link_dir` and `unlink_dir` across Unix symlinks and Windows `mklink /J` directory junctions (`#551`).
// Locked tests for platform::link_dir (issue 551: Windows Prepare, junction paths with `/`).
// Temp folders only, made up here: no game data (M14).
use acnh_core::platform::{is_dir_link, link_dir};
use std::fs;
use std::path::{Path, PathBuf};

/// A fresh `<tmp>/game/romfs` holding `marker.txt` ("romfs-marker"), plus the temp guard.
fn game_tree() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("game").join("romfs");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("marker.txt"), "romfs-marker").unwrap();
    (tmp, target)
}

/// The same path with every `\` turned into `/`.
#[cfg(windows)]
fn fwd(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().replace('\\', "/"))
}

fn read_through(link: &Path) -> String {
    fs::read_to_string(link.join("marker.txt")).unwrap()
}

#[cfg(windows)]
mod windows {
    use super::*;
    use acnh_core::platform::unlink_dir;

    #[test]
    fn target_and_link_with_forward_slashes_make_a_junction() {
        let (tmp, target) = game_tree();
        let target = fwd(&target);
        let link = fwd(&tmp.path().join("out")).join("extract/romfs");
        assert!(link.to_string_lossy().contains("extract/romfs"));
        link_dir(&target, &link).unwrap();
        assert!(is_dir_link(&link));
        assert_eq!(read_through(&link), "romfs-marker");
        assert_eq!(
            fs::canonicalize(&link).unwrap(),
            fs::canonicalize(&target).unwrap()
        );
    }

    #[test]
    fn link_with_a_forward_slash_and_target_with_backslashes() {
        let (tmp, target) = game_tree();
        let link = tmp.path().join("out").join("extract/romfs");
        link_dir(&target, &link).unwrap();
        assert_eq!(read_through(&link), "romfs-marker");
    }

    #[test]
    fn target_with_forward_slashes_and_link_with_backslashes() {
        let (tmp, target) = game_tree();
        let link = tmp.path().join("out").join("extract").join("romfs");
        link_dir(&fwd(&target), &link).unwrap();
        assert_eq!(read_through(&link), "romfs-marker");
    }

    #[test]
    fn mixed_separators_in_one_path() {
        let (tmp, target) = game_tree();
        let mixed_target = PathBuf::from(format!(
            "{}/game\\romfs",
            tmp.path().to_string_lossy().replace('/', "\\")
        ));
        let mixed_link = PathBuf::from(format!(
            "{}\\out/extract\\romfs",
            tmp.path().to_string_lossy().replace('/', "\\")
        ));
        link_dir(&mixed_target, &mixed_link).unwrap();
        assert_eq!(read_through(&mixed_link), "romfs-marker");
        assert_eq!(
            fs::canonicalize(&mixed_link).unwrap(),
            fs::canonicalize(&target).unwrap()
        );
    }

    #[test]
    fn spaces_in_both_paths_with_forward_slashes() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("my games").join("ACNH 3.0.3").join("romfs");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("marker.txt"), "romfs-marker").unwrap();
        let link = fwd(&tmp.path().join("out dir")).join("extract/romfs");
        link_dir(&fwd(&target), &link).unwrap();
        assert!(is_dir_link(&link));
        assert_eq!(read_through(&link), "romfs-marker");
    }

    #[test]
    fn missing_parent_folders_of_the_link_are_created() {
        let (tmp, target) = game_tree();
        let link = fwd(&tmp.path().join("a")).join("b/c/romfs");
        link_dir(&fwd(&target), &link).unwrap();
        assert_eq!(read_through(&link), "romfs-marker");
    }

    #[test]
    fn an_existing_link_to_the_same_target_is_left_alone() {
        let (tmp, target) = game_tree();
        let link = fwd(&tmp.path().join("out")).join("extract/romfs");
        link_dir(&fwd(&target), &link).unwrap();
        link_dir(&fwd(&target), &link).unwrap();
        assert!(is_dir_link(&link));
        assert_eq!(read_through(&link), "romfs-marker");
        // The same link, asked for again with backslashes, is also the same link.
        link_dir(&target, &link).unwrap();
        assert!(is_dir_link(&link));
        assert_eq!(read_through(&link), "romfs-marker");
    }

    #[test]
    fn an_existing_link_to_another_target_is_replaced() {
        let (tmp, target) = game_tree();
        let other = tmp.path().join("game2").join("romfs");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("marker.txt"), "other-marker").unwrap();
        let link = fwd(&tmp.path().join("out")).join("extract/romfs");
        link_dir(&fwd(&other), &link).unwrap();
        assert_eq!(read_through(&link), "other-marker");
        link_dir(&fwd(&target), &link).unwrap();
        assert!(is_dir_link(&link));
        assert_eq!(read_through(&link), "romfs-marker");
        // The old target was not touched by the swap.
        assert_eq!(read_through(&other), "other-marker");
    }

    #[test]
    fn a_real_folder_at_the_link_is_replaced() {
        let (tmp, target) = game_tree();
        let link = tmp.path().join("out").join("extract").join("romfs");
        fs::create_dir_all(&link).unwrap();
        fs::write(link.join("stale.txt"), "stale").unwrap();
        link_dir(&fwd(&target), &fwd(&link)).unwrap();
        assert!(is_dir_link(&link));
        assert_eq!(read_through(&link), "romfs-marker");
        assert!(!link.join("stale.txt").exists());
    }

    #[test]
    fn unlinking_a_forward_slash_junction_keeps_the_target() {
        let (tmp, target) = game_tree();
        let link = fwd(&tmp.path().join("out")).join("extract/romfs");
        link_dir(&fwd(&target), &link).unwrap();
        unlink_dir(&link).unwrap();
        assert!(!link.exists());
        assert_eq!(read_through(&target), "romfs-marker");
    }

    #[test]
    fn a_missing_target_is_an_error_and_makes_no_link() {
        let tmp = tempfile::tempdir().unwrap();
        let link = fwd(&tmp.path().join("out")).join("extract/romfs");
        let missing = fwd(&tmp.path().join("nope").join("romfs"));
        assert!(link_dir(&missing, &link).is_err());
        assert!(!is_dir_link(&link));
    }
}

#[cfg(unix)]
mod unix {
    use super::*;

    #[test]
    fn a_symlink_reads_through_to_the_target() {
        let (tmp, target) = game_tree();
        let link = tmp.path().join("out").join("extract/romfs");
        link_dir(&target, &link).unwrap();
        assert!(is_dir_link(&link));
        assert_eq!(read_through(&link), "romfs-marker");
        assert_eq!(fs::read_link(&link).unwrap(), target);
    }
}
