//! Integration tests verifying `pack_folder` dereferences directory/file symlinks into real files while rejecting symlink loops (`#591`).
// Locked tests for pack_folder (issue 591: packaging follows directory links).
// Temp folders only, made up here: no game data (M14). Links are made with the crate's own
// `link_dir`: a junction on Windows, a symlink on Unix.
use acnh_core::platform::{is_dir_link, link_dir, Os};
use acnh_core::prepare::{pack_folder_with, PackContext};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn write(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn no_git(_: &Path) -> acnh_core::Result<bool> {
    Ok(false)
}

fn host_copy(from: &Path, to: &Path) -> acnh_core::Result<()> {
    fs::copy(from, to)?;
    Ok(())
}

/// Every file under `dir` as `rel/path -> body`, never following a link: a link found while
/// walking is reported as `rel/path -> <link>`, so a link left in the package shows up.
fn snapshot(root: &Path, dir: &Path, out: &mut BTreeSet<String>) {
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .unwrap()
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let kind = fs::symlink_metadata(&path).unwrap().file_type();
        if kind.is_symlink() {
            out.insert(format!("{rel} -> <link>"));
        } else if kind.is_dir() {
            snapshot(root, &path, out);
        } else {
            out.insert(format!("{rel} -> {}", fs::read_to_string(&path).unwrap()));
        }
    }
}

struct Rig {
    tmp: tempfile::TempDir,
}

impl Rig {
    fn new() -> Rig {
        let rig = Rig {
            tmp: tempfile::tempdir().unwrap(),
        };
        // The three files `pack_folder` requires, plus the launcher it copies.
        let appdir = rig.root("mount");
        write(&appdir.join("usr/bin/acnh-app"), "");
        write(&appdir.join("usr/bin/acnh-universal"), "");
        write(&appdir.join("usr/share/acnh-universal/acnhrecomp.png"), "");
        write(&appdir.join("usr/share/acnh-universal/source/SOURCE"), "");
        write(&rig.root("install/acnh"), "");
        write(&rig.prepared().join("analysis/main.bin"), "");
        write(&rig.prepared().join("romfs.pak"), "");
        write(&rig.prepared().join("spirv.pak"), "");
        rig
    }

    fn root(&self, rel: &str) -> PathBuf {
        self.tmp.path().join(rel)
    }

    fn prepared(&self) -> PathBuf {
        self.root("prepared")
    }

    /// `<tmp>/game/<rel>`: stands in for the game folder the links point into.
    fn game(&self, rel: &str) -> PathBuf {
        self.root("game").join(rel)
    }

    fn pack(&self) -> acnh_core::Result<PathBuf> {
        let appdir = self.root("mount");
        let home = self.root("home");
        let data_root = self.root("data/root");
        let mut git_probe = no_git;
        let mut copy = host_copy;
        let mut ctx = PackContext {
            os: Os::Linux,
            appdir: Some(&appdir),
            home: &home,
            data_root: &data_root,
            game_folder: None,
            dropbox: None,
            onedrive: None,
            ci: false,
            runner_temp: None,
            git_in_work_tree: &mut git_probe,
            copy_file: &mut copy,
        };
        pack_folder_with(
            &appdir.join("usr/bin/acnh-app"),
            &self.root("install"),
            &self.prepared(),
            &self.root("out"),
            &mut ctx,
        )
    }

    fn packed_aoc(&self, packed: &Path) -> BTreeSet<String> {
        let aoc = packed.join("game/aoc");
        let mut files = BTreeSet::new();
        snapshot(&aoc, &aoc, &mut files);
        files
    }
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_directory_link_is_packed_as_a_real_folder_of_real_files() {
    let rig = Rig::new();
    write(&rig.game("aoc/1000/Model/a.bin"), "model-a");
    write(&rig.game("aoc/1000/Model/deep/b.bin"), "model-b");
    write(&rig.game("aoc/1000/info.txt"), "info");
    link_dir(&rig.game("aoc/1000"), &rig.prepared().join("aoc/1000")).unwrap();
    assert!(is_dir_link(&rig.prepared().join("aoc/1000")));

    let packed = rig.pack().unwrap();

    assert_eq!(
        rig.packed_aoc(&packed),
        set(&[
            "1000/Model/a.bin -> model-a",
            "1000/Model/deep/b.bin -> model-b",
            "1000/info.txt -> info",
        ])
    );
    let dest = packed.join("game/aoc/1000");
    assert!(!is_dir_link(&dest));
    assert!(dest.is_dir());
    // The inputs are untouched: the link is still a link and the game files are still there.
    assert!(is_dir_link(&rig.prepared().join("aoc/1000")));
    assert_eq!(
        fs::read_to_string(rig.game("aoc/1000/Model/a.bin")).unwrap(),
        "model-a"
    );
}

#[test]
fn a_real_add_on_folder_still_packs_as_before() {
    let rig = Rig::new();
    write(&rig.prepared().join("aoc/1/data"), "plain");
    write(&rig.prepared().join("aoc/1/sub/more"), "plain-more");

    let packed = rig.pack().unwrap();

    assert_eq!(
        rig.packed_aoc(&packed),
        set(&["1/data -> plain", "1/sub/more -> plain-more"])
    );
}

#[test]
fn a_link_beside_a_real_folder_packs_both() {
    let rig = Rig::new();
    write(&rig.game("aoc/1000/Model/a.bin"), "model-a");
    link_dir(&rig.game("aoc/1000"), &rig.prepared().join("aoc/1000")).unwrap();
    write(&rig.prepared().join("aoc/2/data"), "two");
    write(&rig.prepared().join("fonts/shared.ttf"), "font");

    let packed = rig.pack().unwrap();

    assert_eq!(
        rig.packed_aoc(&packed),
        set(&["1000/Model/a.bin -> model-a", "2/data -> two"])
    );
    assert_eq!(
        fs::read_to_string(packed.join("game/fonts/shared.ttf")).unwrap(),
        "font"
    );
}

#[test]
fn nested_links_are_followed_all_the_way_down() {
    let rig = Rig::new();
    write(&rig.game("shared/textures/t.bin"), "tex");
    write(&rig.game("shared/textures/more/u.bin"), "tex-u");
    write(&rig.game("aoc/1000/info.txt"), "info");
    // A link inside a linked folder, and a link whose target is itself reached by a link.
    link_dir(&rig.game("shared/textures"), &rig.game("aoc/1000/Textures")).unwrap();
    link_dir(&rig.game("aoc/1000"), &rig.game("aoc/alias")).unwrap();
    link_dir(&rig.game("aoc/alias"), &rig.prepared().join("aoc/1000")).unwrap();

    let packed = rig.pack().unwrap();

    assert_eq!(
        rig.packed_aoc(&packed),
        set(&[
            "1000/Textures/more/u.bin -> tex-u",
            "1000/Textures/t.bin -> tex",
            "1000/info.txt -> info",
        ])
    );
    assert!(!is_dir_link(&packed.join("game/aoc/1000/Textures")));
}

#[test]
fn a_link_to_a_missing_folder_is_an_error_naming_the_link() {
    let rig = Rig::new();
    write(&rig.game("aoc/9999/Model/a.bin"), "gone");
    link_dir(&rig.game("aoc/9999"), &rig.prepared().join("aoc/9999")).unwrap();
    fs::remove_dir_all(rig.game("aoc/9999")).unwrap();
    assert!(is_dir_link(&rig.prepared().join("aoc/9999")));

    let err = rig.pack().unwrap_err().to_string();

    assert!(err.contains("9999"), "the error must name the link: {err}");
    assert!(
        !rig.root("out/ACNH-Universal").exists(),
        "a failed pack leaves no package"
    );
}

#[test]
fn a_link_loop_is_a_clear_error_and_does_not_run_forever() {
    let rig = Rig::new();
    write(&rig.game("aoc/1000/info.txt"), "info");
    // `1000/back` points at `1000` itself.
    link_dir(&rig.game("aoc/1000"), &rig.game("aoc/1000/back")).unwrap();
    link_dir(&rig.game("aoc/1000"), &rig.prepared().join("aoc/1000")).unwrap();

    let err = rig.pack().unwrap_err().to_string();

    assert!(err.contains("back"), "the error must name the link: {err}");
    assert!(
        !rig.root("out/ACNH-Universal").exists(),
        "a failed pack leaves no package"
    );
}

#[cfg(unix)]
mod unix {
    use super::*;

    #[test]
    fn a_file_symlink_still_packs_as_a_real_file() {
        let rig = Rig::new();
        write(&rig.game("blobs/real.bin"), "real-bytes");
        write(&rig.game("aoc/1000/Model/a.bin"), "model-a");
        std::os::unix::fs::symlink(
            rig.game("blobs/real.bin"),
            rig.game("aoc/1000/Model/linked.bin"),
        )
        .unwrap();
        link_dir(&rig.game("aoc/1000"), &rig.prepared().join("aoc/1000")).unwrap();

        let packed = rig.pack().unwrap();

        assert_eq!(
            rig.packed_aoc(&packed),
            set(&[
                "1000/Model/a.bin -> model-a",
                "1000/Model/linked.bin -> real-bytes",
            ])
        );
        let file = packed.join("game/aoc/1000/Model/linked.bin");
        assert!(!fs::symlink_metadata(file).unwrap().file_type().is_symlink());
    }
}
