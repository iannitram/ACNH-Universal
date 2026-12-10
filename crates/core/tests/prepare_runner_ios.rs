//! `Prepare` runner integration tests for macOS-hosted iOS `.ipa` + SideStore/Dropbox delivery packaging.
// Prepare runner tests: the iOS delivery. Split from prepare_runner.rs.
// Prepare needs the recompiler: a core without `recomp` (the phone players', #778) stops it.
#![cfg(feature = "recomp")]
mod common;

use common::*;

fn ios_request(name: &str) -> (Request, PathBuf) {
    let mut req = request(name, Os::Ios);
    let dropbox = req.out.join("dropbox");
    std::fs::create_dir_all(dropbox.join("_transfers/ACNH-Universal")).unwrap();
    let config = Config::parse(&format!("dropbox = {}\n", dropbox.display())).unwrap();
    let delivery = delivery_folder(&config, Path::new("/Users/user"), "ios");
    req.delivery = Some(delivery.clone());
    (req, delivery)
}

/// The game's RomFS and one translated shader, so the two packs can be made.
fn ios_pack_inputs(req: &mut Request) {
    let romfs = req.out.join("game-romfs");
    std::fs::create_dir_all(&romfs).unwrap();
    std::fs::write(romfs.join("a.bin"), b"a").unwrap();
    req.game.romfs = romfs;
    std::fs::create_dir_all(req.out.join("spirv")).unwrap();
    std::fs::write(req.out.join("spirv/a.spv"), b"spv").unwrap();
}

#[test]
fn the_delivery_folder_is_the_dropbox_keys_or_homes() {
    let home = Path::new("/Users/user");
    assert_eq!(
        delivery_folder(&Config::default(), home, "ios"),
        Path::new("/Users/user/Dropbox/_transfers/ACNH-Universal/ios")
    );
    assert_eq!(
        delivery_folder(&Config::default(), home, "mac"),
        Path::new("/Users/user/Dropbox/_transfers/ACNH-Universal/mac")
    );
    let keyed = Config::parse("dropbox = /Volumes/Cloud\n").unwrap();
    assert_eq!(
        delivery_folder(&keyed, home, "ios"),
        Path::new("/Volumes/Cloud/_transfers/ACNH-Universal/ios")
    );
    // A key that is empty is not set.
    let empty = Config::parse("dropbox =\n").unwrap();
    assert_eq!(
        delivery_folder(&empty, home, "ios"),
        Path::new("/Users/user/Dropbox/_transfers/ACNH-Universal/ios")
    );
    assert_eq!(delivery_subfolder(Os::Ios), Some("ios"));
    assert_eq!(delivery_subfolder(Os::Mac), Some("mac"));
    assert_eq!(delivery_subfolder(Os::Android), Some("android"));
    assert_eq!(delivery_subfolder(Os::Linux), None);
}

#[test]
fn ios_runs_the_stages_the_packs_and_the_two_scripts() {
    let (mut req, delivery) = ios_request("ios-order");
    ios_pack_inputs(&mut req);
    // Decoy bytes (never game data), a stray .DS_Store, and files the game folder must not take.
    for (name, bytes) in [
        ("analysis/main.bin", &b"analysis decoy"[..]),
        ("aoc/1/data", b"aoc decoy"),
        ("fonts/shared.ttf", b"font decoy"),
        ("fonts/.DS_Store", b"junk"),
        ("config.ini", b"x = 1\n"),
        ("gen/a.cpp", b"decoy"),
        ("exefs/main", b"decoy"),
    ] {
        let path = req.out.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    let mut fake = Fake::with_ios_tools();
    let mut seen = vec![];
    let ipa = prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |s| {
        seen.push(s)
    })
    .unwrap();
    // The iOS build carries its own player: the host player's stage is not run.
    let host_stages: Vec<Stage> = STAGES.into_iter().filter(|s| *s != Stage::Build).collect();
    assert_eq!(seen, host_stages);
    assert!(req.out.join("romfs.pak").is_file());
    assert!(req.out.join("spirv.pak").is_file());
    let mut stages = scripted();
    stages.extend([Stage::Build; 4]);
    assert_eq!(fake.ran, stages);
    let n = fake.args.len();
    let build = req.out.join("build-ios");
    let version = apple_version();
    let abi = acnh_core::prepare::nx_game_abi(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let mods = req.out.join("bundle-mods");
    assert_eq!(
        without_env(&fake.args[n - 4]),
        [
            "tools/build_ios.sh".to_owned(),
            "iphoneos".to_owned(),
            req.out.join("gen").display().to_string(),
            build.display().to_string(),
        ]
    );
    // The SpeedFix's files are bundled, then carried in the app.
    assert_eq!(
        fake.args[n - 3],
        [
            "env".to_owned(),
            format!("ACNH_MODS_CACHE={}", req.out.join("mods-cache").display()),
            "tools/bundle_mods.sh".to_owned(),
            mods.display().to_string()
        ]
    );
    assert_eq!(
        fake.args[n - 2],
        [
            "tools/package_ios.sh".to_owned(),
            version.clone(),
            build.display().to_string(),
            "--game".to_owned(),
            req.out.display().to_string(),
            delivery.display().to_string(),
            "--mods".to_owned(),
            mods.join("mods").display().to_string(),
        ]
    );
    // The small .ipa: the same mods, the build id of version.ini (upper case), the ABI of the
    // runtime headers, and no game folder from the script (Prepare writes it, below).
    let small = delivery.join("small");
    assert_eq!(
        fake.args[n - 1],
        [
            "tools/package_ios.sh".to_owned(),
            version.clone(),
            build.display().to_string(),
            "--small".to_owned(),
            req.out.display().to_string(),
            "--build-id".to_owned(),
            "FCD2BB238ABE99E925B4E452DF1F41F1".to_owned(),
            "--abi".to_owned(),
            abi.clone(),
            "--no-folder".to_owned(),
            small.display().to_string(),
            "--mods".to_owned(),
            mods.join("mods").display().to_string(),
        ]
    );
    // The game folder for Dropbox: every file Prepare wrote, a manifest that matches them.
    let files = small.join("acnh-universal-game/ios");
    let manifest = acnh_core::appgame::Manifest::from_json(
        &std::fs::read(files.join("manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(manifest.version, 1);
    assert_eq!(manifest.build_id, "FCD2BB238ABE99E925B4E452DF1F41F1");
    assert_eq!(manifest.nx_game_abi, abi);
    let paths: Vec<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "analysis/main.bin",
            "aoc/1/data",
            "fonts/shared.ttf",
            "romfs.pak",
            "spirv.pak"
        ]
    );
    let mut on_disk = vec![];
    let mut stack = vec![files.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                // The manifest's paths use '/' on every host; Windows lists them with '\\'.
                let rel = path.strip_prefix(&files).unwrap();
                let parts: Vec<String> = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                on_disk.push(parts.join("/"));
            }
        }
    }
    on_disk.sort();
    let mut listed: Vec<String> = paths.iter().map(|p| (*p).to_owned()).collect();
    listed.push("manifest.json".to_owned());
    listed.sort();
    assert_eq!(
        on_disk, listed,
        "the folder holds only what the manifest lists"
    );
    for file in &manifest.files {
        let bytes = std::fs::read(files.join(&file.path)).unwrap();
        assert_eq!(file.size, bytes.len() as u64, "{}", file.path);
        assert_eq!(
            file.sha256,
            acnh_core::appgame::sha256_file(&files.join(&file.path)).unwrap()
        );
        // The file is the prepared one.
        assert_eq!(bytes, std::fs::read(req.out.join(&file.path)).unwrap());
    }
    // Decoys the folder must not take.
    for decoy in [
        "gen",
        "build-ios",
        "exefs",
        "config.ini",
        "version.ini",
        ".DS_Store",
    ] {
        assert!(!files.join(decoy).exists(), "{decoy}");
    }
    assert_eq!(ipa, delivery.join(format!("ACNH-Universal-{version}.ipa")));
}

#[test]
fn ios_without_the_transfers_folder_stops_before_the_first_stage() {
    let (mut req, _) = ios_request("ios-no-transfers");
    let home = Path::new("/Users/user");
    req.delivery = Some(delivery_folder(&Config::default(), home, "ios"));
    let mut fake = Fake::with_ios_tools();
    let mut seen = vec![];
    let error = prepare_with(&req, Hub::Mac, &mut fake, home, &mut |s| seen.push(s)).unwrap_err();
    match error {
        Error::Build(message) => {
            assert!(message.contains("`dropbox`"), "{message}");
            // The home folder is `~` and the separators are the platform's.
            assert!(message.starts_with("the folder ~"), "{message}");
            assert!(message.contains("ACNH-Universal"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert!(fake.ran.is_empty() && seen.is_empty());
}

#[test]
fn ios_refuses_a_prepared_folder_without_a_build_id_before_any_script() {
    for ini in [
        "version = 3.0.2\n",
        "build_id = \nversion = 3.0.2\n",
        "build_id = xyz\n",
    ] {
        let (req, delivery) = ios_request("ios-bad-build-id");
        let mut fake = Fake::with_ios_tools();
        fake.ini = Some(ini);
        let mut seen = vec![];
        let error = prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |s| {
            seen.push(s)
        })
        .unwrap_err();
        assert!(
            matches!(&error, Error::Build(m) if m.contains("32 hex digit build id")),
            "{error:?}"
        );
        assert!(!fake.ran.contains(&Stage::Build), "{ini:?}");
        assert!(fake
            .args
            .iter()
            .all(|a| !a.iter().any(|x| x.contains("package_ios"))));
        assert!(!delivery.join("acnh-universal-game").exists());
    }
}

#[test]
fn ios_refuses_when_the_runtime_headers_are_missing_before_any_script() {
    let (req, _) = ios_request("ios-no-headers");
    let mut fake = Fake::with_ios_tools();
    fake.source_dir = Some(req.out.join("empty-source"));
    let mut seen = vec![];
    let error = prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |s| {
        seen.push(s)
    })
    .unwrap_err();
    assert!(
        matches!(&error, Error::Build(m) if m.contains("ABI of the small .ipa is unknown")),
        "{error:?}"
    );
    assert!(!fake.ran.contains(&Stage::Build));
}

#[test]
fn ios_without_the_iphoneos_sdk_stops_before_the_first_stage() {
    let (req, _) = ios_request("ios-no-sdk");
    // The command-line tools alone: `xcrun` fails for the iphoneos SDK.
    let mut fake = Fake::default();
    fake.tools.push(("git", "false\n"));
    let mut seen = vec![];
    let error = prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |s| {
        seen.push(s)
    })
    .unwrap_err();
    assert!(matches!(error, Error::Build(message) if message.contains("Xcode")));
    assert!(fake.probed[0].starts_with("xcrun --sdk iphoneos --show-sdk-path"));
    assert!(fake.ran.is_empty() && seen.is_empty());
}

#[test]
fn ios_without_cargo_or_its_rust_target_stops_before_the_first_stage() {
    let (req, _) = ios_request("ios-no-rust");
    let mut no_cargo = Fake::with_ios_tools();
    no_cargo.tools.retain(|(name, _)| *name != "cargo");
    let error =
        prepare_with(&req, Hub::Mac, &mut no_cargo, Path::new("/h"), &mut |_| {}).unwrap_err();
    assert!(matches!(error, Error::Build(message) if message.contains("cargo")));
    assert!(no_cargo.ran.is_empty());

    let mut no_target = Fake::with_ios_tools();
    no_target.tools.retain(|(name, _)| *name != "rustup");
    no_target
        .tools
        .push(("rustup", "aarch64-apple-darwin\naarch64-apple-ios-sim\n"));
    let error =
        prepare_with(&req, Hub::Mac, &mut no_target, Path::new("/h"), &mut |_| {}).unwrap_err();
    assert!(matches!(
        error,
        Error::Build(message) if message.contains("rustup target add aarch64-apple-ios")
    ));
    assert!(no_target.ran.is_empty());
}

#[test]
fn ios_on_another_hub_is_unsupported_and_names_the_mac() {
    for hub in [Hub::StrixHalo, Hub::Desktop] {
        let (req, _) = ios_request("ios-wrong-hub");
        let mut fake = Fake::with_ios_tools();
        let error = prepare_with(&req, hub, &mut fake, Path::new("/h"), &mut |_| {}).unwrap_err();
        assert!(matches!(error, Error::Unsupported(message) if message.contains("the Mac")));
        assert!(fake.ran.is_empty() && fake.probed.is_empty());
    }
}

#[test]
fn ios_needs_a_delivery_folder() {
    let mut req = request("ios-no-delivery", Os::Ios);
    req.delivery = None;
    let mut fake = Fake::with_ios_tools();
    let error = prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |_| {}).unwrap_err();
    assert!(matches!(error, Error::Env(_)));
    assert!(fake.ran.is_empty());
}

/// The macOS job's runner: the shared stages are faked, everything else runs.
struct StagesFaked(ProcessRunner);

impl ScriptRunner for StagesFaked {
    fn run(&mut self, stage: Stage, args: &[String]) -> Result<(), Vec<String>> {
        self.0.run(stage, args)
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

    fn shaders(&mut self, _req: &Request) -> Result<(), Error> {
        Ok(())
    }

    fn fonts(&mut self, _req: &Request) -> Result<(), Error> {
        Ok(())
    }

    fn build(&mut self, _req: &Request) -> Result<(), Error> {
        Ok(())
    }

    fn root(&self) -> PathBuf {
        self.0.root()
    }

    fn finish(&mut self) -> Result<(), Vec<String>> {
        self.0.finish()
    }
}

/// macOS job only (`ACNH_IOS_PREPARE_DIR` names a scratch folder outside the checkout): the
/// stages are faked, the two scripts are real, on the stub gen folder, and the delivery
/// folder is under the scratch folder. An `.ipa` is made there.
#[test]
fn ios_real_scripts_make_an_ipa_on_the_stub_gen() {
    let Some(scratch) = std::env::var_os("ACNH_IOS_PREPARE_DIR").map(PathBuf::from) else {
        eprintln!("skipped: ACNH_IOS_PREPARE_DIR is not set");
        return;
    };
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let _ = std::fs::remove_dir_all(&scratch);
    let out = scratch.join("prepared");
    let delivery = scratch.join("Dropbox/_transfers/ACNH-Universal/ios");
    std::fs::create_dir_all(delivery.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join(".fan-mod-settings"), "false false\n").unwrap();
    std::fs::write(out.join("version.ini"), IOS_VERSION_INI).unwrap();
    // No game is prepared here: empty files stand in for what the packaging script reads
    // (it allows only empty files under CI).
    std::fs::create_dir_all(out.join("analysis")).unwrap();
    for file in ["analysis/main.bin", "romfs.pak", "spirv.pak"] {
        std::fs::write(out.join(file), b"").unwrap();
    }
    // The stub gen folder stands in for the recompiled code.
    let status = std::process::Command::new("cp")
        .arg("-R")
        .arg(repo.join("tests/ios_stub_gen"))
        .arg(out.join("gen"))
        .status()
        .unwrap();
    assert!(status.success());
    let mut req = request("ios-real", Os::Ios);
    req.out = out;
    req.delivery = Some(delivery.clone());
    let mut runner = StagesFaked(ProcessRunner::new(repo, 0));
    let ipa = prepare_with(&req, Hub::Mac, &mut runner, Path::new("/h"), &mut |_| {}).unwrap();
    assert!(ipa.is_file(), "{} was not made", ipa.display());
    assert!(ipa.starts_with(&delivery));
}

#[cfg(unix)]
#[test]
fn cargo_found_only_under_the_cargo_home_bin_is_put_first_on_the_build_path() {
    let (mut req, _) = ios_request("ios-cargo-home");
    ios_pack_inputs(&mut req);
    let mut fake = Fake::with_ios_tools();
    fake.tools
        .retain(|(name, _)| !matches!(*name, "cargo" | "rustup"));
    fake.tools.push(("/h/.cargo/bin/cargo", "cargo 1.90.0\n"));
    fake.tools
        .push(("/h/.cargo/bin/rustup", "aarch64-apple-ios\n"));
    prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |_| {}).unwrap();
    let build = &fake.args[fake.args.len() - 4];
    assert_eq!(build[0], "env");
    assert!(build[1].starts_with("PATH=/h/.cargo/bin:"), "{}", build[1]);
    assert!(build[2].starts_with("NX_VPX_DIR="), "{}", build[2]);
    assert!(build[2].ends_with("/vpx-ios"), "{}", build[2]);
    assert_eq!(build[3], "tools/build_ios.sh");
    // With cargo on the PATH the script is called as it is.
    let mut plain = Fake::with_ios_tools();
    prepare_with(&req, Hub::Mac, &mut plain, Path::new("/h"), &mut |_| {}).unwrap();
    let plain_build = &plain.args[plain.args.len() - 4];
    assert!(!plain_build.iter().any(|arg| arg.contains("/h/.cargo/bin")));
    assert_eq!(without_env(plain_build)[0], "tools/build_ios.sh");
}

#[test]
fn ios_refuses_a_prepared_folder_inside_a_git_work_tree() {
    let (req, _) = ios_request("ios-in-git");
    let mut fake = Fake::with_ios_tools();
    fake.tools.push(("git", "true\n"));
    let mut seen = vec![];
    let error = prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |s| {
        seen.push(s)
    })
    .unwrap_err();
    assert!(matches!(error, Error::Build(message) if message.contains("git work tree")));
    assert!(fake.ran.is_empty() && seen.is_empty());
    assert!(fake.probed.iter().any(|p| p.starts_with("git -C ")));
}

#[test]
fn a_relative_out_is_made_absolute_before_the_work_tree_check_and_the_steps() {
    let (mut req, _) = ios_request("ios-relative");
    // A relative folder is made in the test's working folder: removed again on the way out.
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    req.out = PathBuf::from(format!("relative-prepared-{}", std::process::id()));
    let _cleanup = Cleanup(req.out.clone());
    ios_pack_inputs(&mut req);
    let mut fake = Fake::with_ios_tools();
    // The check is told the absolute folder, and says it is a work tree.
    fake.tools.push(("git", "true\n"));
    let error = prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |_| {}).unwrap_err();
    assert!(matches!(error, Error::Build(message) if message.contains("git work tree")));
    let git = fake
        .probed
        .iter()
        .find(|p| p.starts_with("git -C "))
        .unwrap();
    let folder = git.split_whitespace().nth(2).unwrap();
    assert!(Path::new(folder).is_absolute(), "{git}");
    // Outside a work tree the steps name the absolute folder too.
    let mut fake = Fake::with_ios_tools();
    prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |_| {}).unwrap();
    let build = without_env(&fake.args[fake.args.len() - 4]);
    assert!(Path::new(&build[2]).is_absolute(), "{build:?}");
    assert!(Path::new(&build[3]).is_absolute(), "{build:?}");
}

#[test]
fn the_work_tree_check_fails_closed_when_git_cannot_answer() {
    let (req, _) = ios_request("ios-git-fails");
    // Git is missing: neither answer nor a word that this is no repository.
    let mut missing = Fake::with_ios_tools();
    missing.tools.retain(|(name, _)| *name != "git:stderr");
    missing.no_git = true;
    let error =
        prepare_with(&req, Hub::Mac, &mut missing, Path::new("/h"), &mut |_| {}).unwrap_err();
    assert!(matches!(error, Error::Build(message) if message.contains("cannot tell")));
    assert!(missing.ran.is_empty());
    // Git fails for another reason.
    let mut broken = Fake::with_ios_tools();
    broken.tools.retain(|(name, _)| *name != "git:stderr");
    broken
        .tools
        .push(("git:stderr", "fatal: detected dubious ownership\n"));
    let error =
        prepare_with(&req, Hub::Mac, &mut broken, Path::new("/h"), &mut |_| {}).unwrap_err();
    assert!(matches!(error, Error::Build(message) if message.contains("cannot tell")));
    assert!(broken.ran.is_empty());
}

#[test]
fn ios_packages_without_the_mods_when_they_cannot_be_fetched() {
    let (mut req, _) = ios_request("ios-no-mods");
    let romfs = req.out.join("game-romfs");
    std::fs::create_dir_all(&romfs).unwrap();
    std::fs::write(romfs.join("a.bin"), b"a").unwrap();
    req.game.romfs = romfs;
    std::fs::create_dir_all(req.out.join("spirv")).unwrap();
    std::fs::write(req.out.join("spirv/a.spv"), b"spv").unwrap();
    let mut fake = Fake::with_ios_tools();
    fake.fail_bundle = true;
    prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |_| {}).unwrap();
    // The failure is reported, not swallowed: the build goes on without the mods.
    assert!(
        fake.warnings
            .iter()
            .any(|warning| warning.contains("could not resolve host")),
        "{:?}",
        fake.warnings
    );
    // The mods, then the big .ipa and the small one (#306): neither package gets --mods.
    let n = fake.args.len();
    assert!(fake.args[n - 3].iter().any(|a| a == "tools/bundle_mods.sh"));
    for args in &fake.args[n - 2..] {
        assert_eq!(args[0], "tools/package_ios.sh");
        assert!(!args.iter().any(|a| a == "--mods"));
    }
    assert!(fake.args[n - 1].iter().any(|a| a == "--small"));
}
