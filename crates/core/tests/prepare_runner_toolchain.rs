// Prepare runner tests: the toolchain, a packaged source, speedfix and mods. Split from prepare_runner.rs.
mod common;

use common::*;

#[test]
fn mac_finds_homebrew_off_path_and_names_a_missing_molten_vk() {
    let base = toolchain_dir("mac-brew");
    let bin = base.join("app/usr/bin");
    for tool in [
        "clang",
        "clang++",
        "curl",
        "python3",
        "xcode-select",
        "cargo",
        "tar",
        "zstd",
    ] {
        file(&bin.join(tool));
    }
    // No brew on PATH: the fake prefix is found through toolchain_with, as the Finder's
    // missing PATH is handled by the real /opt/homebrew.
    let prefix = base.join("homebrew");
    file(&prefix.join("bin/brew"));
    std::fs::create_dir_all(prefix.join("opt/sdl3")).unwrap();
    std::fs::create_dir_all(prefix.join("opt/vulkan-loader")).unwrap();
    std::fs::create_dir_all(prefix.join("opt/libvpx")).unwrap();
    std::fs::create_dir_all(prefix.join("opt/libvorbis")).unwrap();

    let missing = toolchain_with(Os::Mac, &bin, std::slice::from_ref(&prefix));
    let molten = find(&missing, "molten-vk").expect("molten-vk is named");
    assert!(
        molten.message.contains("brew install molten-vk"),
        "{molten:?}"
    );
    assert!(!molten.warning);
    assert!(find(&missing, "Homebrew").is_none(), "{missing:?}");
}

#[test]
fn linux_names_a_missing_clang_and_warns_about_missing_libvpx() {
    let base = toolchain_dir("linux-clang");
    let bin = base.join("usr/bin");
    for tool in [
        "clang++", "curl", "python3", "cargo", "tar", "zstd", "patchelf",
    ] {
        file(&bin.join(tool));
    }
    let prefix = base.join("usr");
    file(&prefix.join("include/SDL3/SDL.h"));

    let missing = toolchain_with(Os::Linux, &bin, &[]);
    let clang = find(&missing, "clang").expect("clang is named");
    assert!(!clang.warning);
    assert!(
        clang.install.contains("sudo apt install clang"),
        "{clang:?}"
    );
    let vpx = find(&missing, "libvpx").expect("libvpx is named");
    assert!(vpx.warning, "{vpx:?}");
}

#[test]
fn a_missing_cargo_is_named_on_every_desktop_os() {
    let base = toolchain_dir("no-cargo");
    let bin = base.join("usr/bin");
    for tool in ["clang", "clang++", "curl", "python3", "tar", "zstd"] {
        file(&bin.join(tool));
    }
    let missing = toolchain_with(Os::Linux, &bin, &[]);
    let cargo = find(&missing, "cargo").expect("cargo is named");
    assert!(!cargo.warning);
    assert!(cargo.install.contains("rustup"), "{cargo:?}");
    let missing = toolchain_with(Os::Windows, base.join("empty"), &[]);
    assert!(find(&missing, "cargo").is_some(), "{missing:?}");
}

#[test]
fn a_complete_toolchain_has_nothing_missing() {
    let base = toolchain_dir("linux-complete");
    let bin = base.join("usr/bin");
    for tool in [
        "clang", "clang++", "curl", "python3", "cargo", "tar", "zstd", "patchelf", "patch",
    ] {
        file(&bin.join(tool));
    }
    let prefix = base.join("usr");
    file(&prefix.join("include/SDL3/SDL.h"));
    file(&prefix.join("lib/pkgconfig/vpx.pc"));
    file(&prefix.join("lib/pkgconfig/vorbis.pc"));

    assert_eq!(toolchain_with(Os::Linux, &bin, &[]), Vec::new());
}

#[test]
fn linux_names_a_missing_patch_as_required_with_a_steamos_hint() {
    let base = toolchain_dir("linux-no-patch");
    let bin = base.join("usr/bin");
    for tool in [
        "clang", "clang++", "curl", "python3", "cargo", "tar", "zstd", "patchelf",
    ] {
        file(&bin.join(tool));
    }
    let prefix = base.join("usr");
    file(&prefix.join("include/SDL3/SDL.h"));
    file(&prefix.join("lib/pkgconfig/vpx.pc"));
    file(&prefix.join("lib/pkgconfig/vorbis.pc"));

    let missing = toolchain_with(Os::Linux, &bin, &[]);
    let patch = find(&missing, "patch").expect("patch is named");
    assert!(!patch.warning, "{patch:?}");
    assert!(patch.install.contains("pacman -S patch"), "{patch:?}");

    // Only Linux runs the shader tool's build with `patch`.
    assert!(find(&toolchain_with(Os::Mac, &bin, &[]), "patch").is_none());
    assert!(find(&toolchain_with(Os::Windows, &bin, &[]), "patch").is_none());
}

/// A fake installed layout: `<base>/app/usr/bin/acnh-app` and the source under
/// `<base>/app/usr/share/acnh-universal/source`.
fn installed(name: &str, commit: &str) -> (PathBuf, PathBuf, AppDirs) {
    let base = toolchain_dir(name);
    let exe = base.join("app/usr/bin/acnh-app");
    file(&exe);
    let source = base.join("app/usr/share/acnh-universal/source");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("SOURCE"), format!("{commit}\n")).unwrap();
    std::fs::write(source.join("CMakeLists.txt"), "synthetic source").unwrap();
    let dirs = AppDirs::new(&Vars {
        home: base.join("home"),
        data: base.join("data"),
        config: base.join("config"),
    });
    (base, exe, dirs)
}

#[test]
fn a_packaged_source_is_copied_to_the_data_folder_and_the_runner_runs_there() {
    let req = request("installed-copy", Os::Linux);
    let (_base, exe, dirs) = installed("installed-copy", "abc123");
    let mut fake = Fake::default();
    fake.tools.push(("git", "false\n"));
    let mut seen = Vec::new();
    let out = prepare_installed(
        &req,
        Hub::StrixHalo,
        &exe,
        &dirs,
        Some("abc123"),
        &[],
        &mut fake,
        Path::new("/home/me"),
        &mut |stage| seen.push(stage),
    )
    .unwrap();
    assert_eq!(out, req.out);
    let copy = dirs.data.join("source/abc123");
    assert!(copy.join("CMakeLists.txt").is_file());
    assert_eq!(fake.root.as_deref(), Some(copy.as_path()));
    assert_eq!(fake.ran, scripted());
    assert_eq!(seen, STAGES.to_vec());
}

#[test]
fn a_packaged_source_from_another_commit_is_refused() {
    let req = request("installed-other", Os::Linux);
    let (_base, exe, dirs) = installed("installed-other", "abc123");
    let mut fake = Fake::default();
    fake.tools.push(("git", "false\n"));
    let error = prepare_installed(
        &req,
        Hub::StrixHalo,
        &exe,
        &dirs,
        Some("different"),
        &[],
        &mut fake,
        Path::new("/home/me"),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(
        matches!(&error, Error::Io(message) if message.contains("abc123") && message.contains("different")),
        "{error:?}"
    );
    assert!(!dirs.data.join("source/abc123").exists());
    assert!(fake.ran.is_empty());
}

/// A runner that keeps the default `shaders` step and a source folder given by `set_root`, as
/// an installed launcher's runner does.
#[derive(Default)]
struct Rooted {
    root: Option<PathBuf>,
}

impl ScriptRunner for Rooted {
    fn run(&mut self, _stage: Stage, _args: &[String]) -> Result<(), Vec<String>> {
        Ok(())
    }

    fn tools(&mut self, _req: &Request) -> Result<(), Error> {
        Ok(())
    }

    fn game(&mut self, _req: &Request) -> Result<(), Error> {
        Ok(())
    }

    fn version(&mut self, _req: &Request) -> Result<(), Error> {
        Ok(())
    }

    fn recompile(&mut self, _req: &Request) -> Result<(), Error> {
        Ok(())
    }

    fn fonts(&mut self, _req: &Request) -> Result<(), Error> {
        Ok(())
    }

    fn build(&mut self, _req: &Request) -> Result<(), Error> {
        Ok(())
    }

    fn set_root(&mut self, root: &Path) {
        self.root = Some(root.to_owned());
    }

    fn root(&self) -> PathBuf {
        self.root.clone().expect("root set")
    }
}

#[test]
fn shaders_step_looks_for_its_tools_under_the_runners_root() {
    let mut req = request("shaders-root", Os::Linux);
    let romfs = req.out.join("romfs");
    std::fs::create_dir_all(&romfs).unwrap();
    req.game.romfs = romfs;
    let root = req.out.join("installed-source");
    std::fs::create_dir_all(&root).unwrap();

    let mut runner = Rooted::default();
    runner.set_root(&root);
    let message = prepare_with(
        &req,
        Hub::StrixHalo,
        &mut runner,
        Path::new("/home/me"),
        &mut |_| {},
    )
    .unwrap_err()
    .to_string();
    // The refusal names the runner's root, not the checkout this test was built in.
    assert!(message.contains("installed-source"), "{message}");
}

#[test]
fn speedfix_patch_selection_preserves_sources_and_rejects_old_output_after_game_change() {
    let dir = std::env::temp_dir().join(format!("acnh-speedfix-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let game = dir.join("game");
    let out = dir.join("out");
    std::fs::create_dir_all(&game).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    let old = out.join("speedfix_main.pchtxt");
    std::fs::write(&old, "synthetic old patch").unwrap();
    assert_eq!(
        speedfix_patch(&game, &out, "3.0.3", false),
        Some(old.clone())
    );
    assert_eq!(speedfix_patch(&game, &out, "3.0.3", true), None);
    let patch302 = game.join("speedfix_main_302.pchtxt");
    std::fs::write(&patch302, "synthetic patch").unwrap();
    assert_eq!(
        speedfix_patch(&game, &out, "3.0.2", true),
        Some(patch302.clone())
    );
    assert!(old.is_file() && patch302.is_file());
    assert_eq!(
        speedfix_args(false, "main", "3.0.2", &game, &out, true).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        speedfix_args(true, "main", "3.0.2", &game, &out, true).unwrap(),
        vec!["--variant".to_owned(), patch302.display().to_string()]
    );
    for version in ["1.0.0", "2.0.7"] {
        assert_eq!(
            speedfix_args(true, "main", version, &game, &out, true).unwrap(),
            Vec::<String>::new()
        );
    }
    assert_eq!(
        speedfix_args(true, "sdk", "3.0.2", &game, &out, true).unwrap(),
        Vec::<String>::new()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A zip of `(name, contents)`; a `None` is a folder entry.
fn write_zip(path: &Path, entries: &[(&str, Option<&str>)]) {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for (name, body) in entries {
        match body {
            Some(body) => {
                zip.start_file(*name, options).unwrap();
                zip.write_all(body.as_bytes()).unwrap();
            }
            None => zip.add_directory(*name, options).unwrap(),
        }
    }
    zip.finish().unwrap();
}

#[test]
fn incomplete_mod_archive_preserves_previous_and_opt_in_then_off_preserves_other_mods() {
    let dir = std::env::temp_dir().join(format!("acnh-mods-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let game = dir.join("game");
    let out = dir.join("out");
    let root = dir.join("repo");
    let installed = out.join("mods/ptbr/romfs/previous.txt");
    std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
    std::fs::write(&installed, "previous translation").unwrap();
    let bad_zip = dir.join("bad.zip");
    // Empty zip with only romfs/ directory entry and no files.
    write_zip(&bad_zip, &[("romfs/", None)]);
    assert!(install_mod_archive(&out.join("mods"), "ptbr", &bad_zip, &dir).is_err());
    assert_eq!(
        std::fs::read_to_string(&installed).unwrap(),
        "previous translation"
    );

    // Clean ptbr and test opt-in then off preserving other mods.
    std::fs::remove_dir_all(out.join("mods/ptbr")).unwrap();
    std::fs::create_dir_all(&game).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    let ptbr_zip = game.join("ptbr.zip");
    write_zip(&ptbr_zip, &[("romfs/synthetic.txt", Some("translation"))]);
    let other = out.join("mods/other/romfs/file");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::write(&other, "other").unwrap();

    install_mods(&out, &dir, &game, &root, false, &[]).unwrap();
    assert!(!out.join("mods/ptbr").exists());
    install_mods(&out, &dir, &game, &root, true, &[]).unwrap();
    assert_eq!(
        std::fs::read_to_string(out.join("mods/ptbr/romfs/synthetic.txt")).unwrap(),
        "translation"
    );
    install_mods(&out, &dir, &game, &root, false, &[]).unwrap();
    assert!(!out.join("mods/ptbr").exists());
    assert!(ptbr_zip.is_file());
    assert_eq!(std::fs::read_to_string(&other).unwrap(), "other");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rust_version_reads_build_id_and_writes_version_ini() {
    let mut req = request("version", Os::Linux);
    let exefs = req.out.join("exefs");
    std::fs::create_dir_all(&exefs).unwrap();
    let mut nso = vec![0u8; 0x60];
    nso[..4].copy_from_slice(b"NSO0");
    // 3.0.2 build id: FCD2BB238ABE99E925B4E452DF1F41F1
    let bid = [
        0xFC, 0xD2, 0xBB, 0x23, 0x8A, 0xBE, 0x99, 0xE9, 0x25, 0xB4, 0xE4, 0x52, 0xDF, 0x1F, 0x41,
        0xF1,
    ];
    nso[0x40..0x50].copy_from_slice(&bid);
    std::fs::write(exefs.join("main"), &nso).unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    rust_version(&req, &repo).unwrap();
    let ini = std::fs::read_to_string(req.out.join("version.ini")).unwrap();
    assert!(
        ini.contains("build_id = FCD2BB238ABE99E925B4E452DF1F41F1"),
        "{ini}"
    );
    assert!(ini.contains("version = 3.0.2"), "{ini}");
    assert!(ini.contains("hooks = games/acnh/hooks.txt"), "{ini}");
    req.game.root = PathBuf::from("/game");
}
