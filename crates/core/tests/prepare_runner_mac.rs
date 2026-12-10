//! `Prepare` runner integration tests for macOS `.app` bundle assembly and Application Support delivery.
// Prepare runner tests: the Mac delivery. Split from prepare_runner.rs.
// Prepare needs the recompiler: a core without `recomp` (the phone players', #778) stops it.
#![cfg(feature = "recomp")]
mod common;

use common::*;

/// A dropbox folder with `_transfers/ACNH-Universal/` in it, and the Mac request that delivers
/// to its `mac` folder and assembles in `<out>/install`.
fn mac_request(name: &str) -> (Request, PathBuf) {
    let mut req = request(name, Os::Mac);
    let dropbox = req.out.join("dropbox");
    std::fs::create_dir_all(dropbox.join("_transfers/ACNH-Universal")).unwrap();
    let config = Config::parse(&format!("dropbox = {}\n", dropbox.display())).unwrap();
    let delivery = delivery_folder(&config, Path::new("/Users/user"), "mac");
    req.delivery = Some(delivery.clone());
    req.install = Some(req.out.join("install"));
    (req, delivery)
}

#[test]
fn mac_skips_upstreams_native_executable() {
    let (req, _) = mac_request("native-mac");
    std::fs::create_dir_all(req.out.join("build")).unwrap();
    std::fs::write(req.out.join("build/acnh"), "synthetic executable").unwrap();
    stamp_player(&req.out, req.target);
    let mut fake = Fake::with_mac_tools();
    prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |_| {}).unwrap();
    assert!(!fake.ran[..fake.ran.len() - 2].contains(&Stage::Build));
}

#[test]
fn mac_runs_the_stages_the_packs_the_assembly_and_the_package_script() {
    let (req, delivery) = mac_request("mac-order");
    let romfs = req.out.join("game-romfs");
    let mut req = req;
    std::fs::create_dir_all(&romfs).unwrap();
    std::fs::write(romfs.join("a.bin"), b"a").unwrap();
    req.game.romfs = romfs;
    std::fs::create_dir_all(req.out.join("spirv")).unwrap();
    std::fs::write(req.out.join("spirv/a.spv"), b"spv").unwrap();
    let mut fake = Fake::with_mac_tools();
    let mut seen = vec![];
    let zip = prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |s| {
        seen.push(s)
    })
    .unwrap();
    assert_eq!(seen, STAGES.to_vec());
    // The packs were missing, so they were made in the prepared folder.
    assert!(req.out.join("romfs.pak").is_file());
    assert!(req.out.join("spirv.pak").is_file());
    let mut stages = scripted();
    stages.extend([Stage::Build, Stage::Build]);
    assert_eq!(fake.ran, stages);
    let install = req.out.join("install");
    let version = apple_version();
    let mods = req.out.join("bundle-mods");
    assert_eq!(fake.assembled, [(req.out.join("build"), install.clone())]);
    let n = fake.args.len();
    // The SpeedFix's files are bundled, then carried in the app.
    assert_eq!(
        fake.args[n - 2],
        [
            "env".to_owned(),
            format!("ACNH_MODS_CACHE={}", req.out.join("mods-cache").display()),
            "tools/bundle_mods.sh".to_owned(),
            mods.display().to_string()
        ]
    );
    assert_eq!(
        fake.args[n - 1],
        [
            "tools/package_mac.sh".to_owned(),
            version.clone(),
            install.join("ACNH-Universal.app").display().to_string(),
            req.out.display().to_string(),
            delivery.display().to_string(),
            "--mods".to_owned(),
            mods.join("mods").display().to_string(),
        ]
    );
    assert_eq!(zip, delivery.join(format!("ACNH-Universal-{version}.zip")));
}

#[test]
fn mac_packages_without_the_mods_when_they_cannot_be_fetched() {
    let (req, delivery) = mac_request("mac-no-mods");
    let mut fake = Fake::with_mac_tools();
    fake.fail_bundle = true;
    let zip = prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |_| {}).unwrap();
    // The failure is reported, not swallowed: the package goes on without the mods.
    assert!(
        fake.warnings
            .iter()
            .any(|warning| warning.contains("could not resolve host")),
        "{:?}",
        fake.warnings
    );
    let n = fake.args.len();
    assert!(fake.args[n - 2].iter().any(|a| a == "tools/bundle_mods.sh"));
    assert_eq!(fake.args[n - 1][0], "tools/package_mac.sh");
    assert!(!fake.args[n - 1].iter().any(|a| a == "--mods"));
    assert!(zip.starts_with(&delivery));
}

#[test]
fn mac_keeps_packs_that_are_already_there() {
    let (req, _) = mac_request("mac-packs");
    std::fs::write(req.out.join("romfs.pak"), b"r").unwrap();
    std::fs::write(req.out.join("spirv.pak"), b"s").unwrap();
    let mut fake = Fake::with_mac_tools();
    prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |_| {}).unwrap();
    assert_eq!(std::fs::read(req.out.join("romfs.pak")).unwrap(), b"r");
    assert_eq!(std::fs::read(req.out.join("spirv.pak")).unwrap(), b"s");
}

#[test]
fn the_mac_delivery_is_homes_dropbox_without_the_key_and_follows_it() {
    let home = Path::new("/Users/user");
    assert_eq!(
        delivery_folder(&Config::default(), home, "mac"),
        Path::new("/Users/user/Dropbox/_transfers/ACNH-Universal/mac/")
    );
    let keyed = Config::parse("dropbox = /Volumes/Cloud\n").unwrap();
    assert_eq!(
        delivery_folder(&keyed, home, "mac"),
        Path::new("/Volumes/Cloud/_transfers/ACNH-Universal/mac/")
    );
}

#[test]
fn mac_without_the_transfers_folder_stops_before_the_first_stage() {
    let (mut req, _) = mac_request("mac-no-transfers");
    let home = Path::new("/Users/user");
    req.delivery = Some(delivery_folder(&Config::default(), home, "mac"));
    let mut fake = Fake::with_mac_tools();
    let mut seen = vec![];
    let error = prepare_with(&req, Hub::Mac, &mut fake, home, &mut |s| seen.push(s)).unwrap_err();
    match error {
        Error::Build(message) => {
            assert!(message.contains("`dropbox`"), "{message}");
            assert!(message.contains("ACNH-Universal"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert!(fake.ran.is_empty() && seen.is_empty() && fake.assembled.is_empty());
}

#[test]
fn mac_needs_a_delivery_folder() {
    let (mut req, _) = mac_request("mac-no-delivery");
    req.delivery = None;
    let mut fake = Fake::with_mac_tools();
    let error = prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |_| {}).unwrap_err();
    assert!(matches!(error, Error::Env(_)));
    assert!(fake.ran.is_empty());
}

#[test]
fn mac_refuses_a_prepared_folder_inside_a_git_work_tree() {
    let (req, _) = mac_request("mac-in-git");
    let mut fake = Fake::with_mac_tools();
    fake.tools.push(("git", "true\n"));
    let error = prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |_| {}).unwrap_err();
    assert!(matches!(error, Error::Build(message) if message.contains("git work tree")));
    assert!(fake.ran.is_empty() && fake.assembled.is_empty());
}

#[test]
fn a_failed_package_script_is_a_build_error_after_the_assembly() {
    let (req, _) = mac_request("mac-package-fails");
    let mut fake = Fake::with_mac_tools();
    fake.fail_at = Some(Stage::Build);
    // The stages skip Build (the player is there); only the package script runs it.
    std::fs::create_dir_all(req.out.join("build")).unwrap();
    std::fs::write(req.out.join("build/acnh"), "x").unwrap();
    stamp_player(&req.out, req.target);
    let error = prepare_with(&req, Hub::Mac, &mut fake, Path::new("/h"), &mut |_| {}).unwrap_err();
    assert!(matches!(error, Error::Build(_)));
    assert_eq!(fake.assembled.len(), 1);
}
