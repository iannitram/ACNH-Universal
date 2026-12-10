//! `Prepare` runner integration tests for Android APK + prepared `acnh-universal-game/android` delivery staging.
// Prepare runner tests: the Android delivery. Split from prepare_runner.rs.
// Prepare needs the recompiler: a core without `recomp` (the phone players', #778) stops it.
#![cfg(feature = "recomp")]
mod common;

use common::*;

/// An Android request with the prepared outputs the shared stages need, and the delivery
/// folder where the app downloads from, inside a fake `Apps/save-relay`.
fn android_request(name: &str) -> (Request, PathBuf, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut req = request(name, Os::Android);
    let app = tmp.path().join("Dropbox/Apps/save-relay");
    std::fs::create_dir_all(&app).unwrap();
    let delivery = delivery_folder(&Config::default(), tmp.path(), "android");
    assert_eq!(delivery, app.join("acnh-universal-game/android"));
    req.delivery = Some(delivery.clone());
    let romfs = req.out.join("game-romfs");
    std::fs::create_dir_all(&romfs).unwrap();
    std::fs::write(romfs.join("a.bin"), b"romfs-bytes").unwrap();
    req.game.romfs = romfs;
    std::fs::create_dir_all(req.out.join("spirv")).unwrap();
    std::fs::write(req.out.join("spirv/a.spv"), b"spv-bytes").unwrap();
    std::fs::create_dir_all(req.out.join("analysis")).unwrap();
    std::fs::write(req.out.join("analysis/main.bin"), b"main-bytes").unwrap();
    std::fs::write(
        req.out.join("version.ini"),
        "build_id = FCD2BB238ABE99E925B4E452DF1F41F1\n",
    )
    .unwrap();
    (req, delivery, tmp)
}

fn android_fake() -> Fake {
    let mut fake = Fake::default();
    fake.tools.push(("git", "false\n"));
    fake.android_builds = true;
    fake
}

#[test]
fn android_delivery_builds_from_the_prepared_folder_and_lands_where_the_app_downloads() {
    let (req, delivery, _tmp) = android_request("android-deliver");
    // No library is planted: the script is the only thing that makes one.
    assert!(!req.out.join("libacnh_game.so").exists());
    let mut fake = android_fake();
    let mut seen = Vec::new();
    let out = prepare_with(&req, Hub::StrixHalo, &mut fake, Path::new("/h"), &mut |s| {
        seen.push(s)
    })
    .unwrap();

    assert_eq!(out, delivery);
    // The Android build makes its own game library: the host player's stage is not run.
    assert!(!seen.is_empty() && !seen.contains(&Stage::Build));
    // The script gets NX_VPX_DIR and the folders Prepare made, not the checkout's own.
    let script = fake
        .args
        .iter()
        .find(|a| {
            without_env(a)
                .first()
                .is_some_and(|x| x == "tools/build_android.sh")
        })
        .expect("tools/build_android.sh ran");
    assert_eq!(script[0], "env");
    assert_eq!(
        script[1],
        format!("NX_VPX_DIR={}", req.out.join("vpx-android").display())
    );
    let after = |flag: &str| {
        let i = script.iter().position(|a| a == flag).unwrap();
        PathBuf::from(&script[i + 1])
    };
    assert_eq!(after("--gen"), req.out.join("gen"));
    assert_eq!(after("--build"), req.out.join("build-android"));
    assert_eq!(after("--out"), req.out.join("apk-android"));
    assert!(script.contains(&"--no-phone-prepare".to_owned()));

    let manifest_bytes = std::fs::read(delivery.join("manifest.json")).unwrap();
    let manifest = acnh_core::appgame::Manifest::from_json(&manifest_bytes).unwrap();
    assert_eq!(manifest.build_id, "FCD2BB238ABE99E925B4E452DF1F41F1");
    let abi = acnh_core::prepare::nx_game_abi(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    assert_eq!(manifest.nx_game_abi, abi);
    let paths: Vec<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"acnh.apk"));
    assert!(paths.contains(&"analysis/main.bin"));
    assert!(paths.contains(&"libacnh_game.so"));
    assert!(paths.contains(&"romfs.pak"));
    assert!(paths.contains(&"spirv.pak"));
    // The paks' digests come from the copy: they must still be the staged files' own.
    for file in &manifest.files {
        let staged = delivery.join(&file.path);
        assert_eq!(file.size, std::fs::metadata(&staged).unwrap().len());
        assert_eq!(
            file.sha256,
            acnh_core::appgame::sha256_file(&staged).unwrap()
        );
    }
}

#[test]
fn android_delivery_never_stages_a_library_it_did_not_build() {
    let (req, delivery, _tmp) = android_request("android-stale");
    // A library an earlier run left in the folder the script writes, and one in the old places.
    let apk = req.out.join("apk-android");
    std::fs::create_dir_all(&apk).unwrap();
    std::fs::write(apk.join("libacnh_game.so"), b"stale-elf").unwrap();
    std::fs::write(apk.join("acnh.apk"), b"stale-apk").unwrap();
    std::fs::write(req.out.join("libacnh_game.so"), b"stale-elf").unwrap();
    // The script runs but makes no library (the game target is not in the build).
    let mut fake = android_fake();
    fake.android_builds = false;
    let error = prepare_with(
        &req,
        Hub::StrixHalo,
        &mut fake,
        Path::new("/h"),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(
        matches!(&error, Error::Build(m) if m.contains("libacnh_game.so was not built")),
        "{error:?}"
    );
    assert!(fake.args.iter().any(|a| without_env(a)
        .first()
        .is_some_and(|x| x == "tools/build_android.sh")));
    assert!(!delivery.exists());
}

#[test]
fn android_refuses_a_prepared_folder_without_a_build_id_before_any_script() {
    for ini in [
        "version = 3.0.2\n",
        "build_id = \nversion = 3.0.2\n",
        "build_id = xyz\n",
    ] {
        let (req, delivery, _tmp) = android_request("android-bad-build-id");
        let mut fake = android_fake();
        fake.ini = Some(ini);
        // The Version stage writes `ini` when no version.ini is there yet.
        std::fs::remove_file(req.out.join("version.ini")).unwrap();
        let error = prepare_with(
            &req,
            Hub::StrixHalo,
            &mut fake,
            Path::new("/h"),
            &mut |_| {},
        )
        .unwrap_err();
        assert!(
            matches!(&error, Error::Build(m) if m.contains("32 hex digit build id")),
            "{error:?}"
        );
        assert!(
            fake.args.iter().all(|a| without_env(a)
                .first()
                .is_none_or(|x| x != "tools/build_android.sh")),
            "{ini:?}"
        );
        assert!(!delivery.exists());
    }
}

#[test]
fn android_refuses_when_the_runtime_headers_are_missing_before_any_script() {
    let (req, delivery, _tmp) = android_request("android-no-headers");
    let mut fake = android_fake();
    fake.source_dir = Some(req.out.join("empty-source"));
    let error = prepare_with(
        &req,
        Hub::StrixHalo,
        &mut fake,
        Path::new("/h"),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(
        matches!(&error, Error::Build(m) if m.contains("ABI of the Android game folder is unknown")),
        "{error:?}"
    );
    assert!(fake.args.iter().all(|a| without_env(a)
        .first()
        .is_none_or(|x| x != "tools/build_android.sh")));
    assert!(!delivery.exists());
}

#[test]
fn android_without_the_relay_app_folder_stops_before_the_first_stage() {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut req = request("android-no-app-folder", Os::Android);
    req.delivery = Some(delivery_folder(&Config::default(), tmp.path(), "android"));
    let mut fake = android_fake();
    let mut seen = vec![];
    let error = prepare_with(&req, Hub::StrixHalo, &mut fake, Path::new("/h"), &mut |s| {
        seen.push(s)
    })
    .unwrap_err();
    assert!(
        matches!(&error, Error::Build(m) if m.contains("relay_app_folder")),
        "{error:?}"
    );
    assert!(fake.ran.is_empty() && seen.is_empty());
}

#[test]
fn the_android_delivery_folder_is_the_relay_app_folder_key_or_dropbox_apps() {
    let home = Path::new("/Users/user");
    let game = |app: &str| PathBuf::from(app).join("acnh-universal-game/android");
    assert_eq!(
        delivery_folder(&Config::default(), home, "android"),
        game("/Users/user/Dropbox/Apps/save-relay")
    );
    let dropbox = Config::parse("dropbox = /d\n").unwrap();
    assert_eq!(
        delivery_folder(&dropbox, home, "android"),
        game("/d/Apps/save-relay")
    );
    let keyed = Config::parse("dropbox = /d\nrelay_app_folder = /r/app\n").unwrap();
    assert_eq!(delivery_folder(&keyed, home, "android"), game("/r/app"));
    let empty = Config::parse("relay_app_folder = \n").unwrap();
    assert_eq!(
        delivery_folder(&empty, home, "android"),
        game("/Users/user/Dropbox/Apps/save-relay")
    );
}

#[test]
fn android_delivery_rebuilds_a_truncated_pack_whose_key_record_is_missing() {
    let (req, _delivery, _tmp) = android_request("android-truncated");
    let run = |req: &Request| {
        let mut fake = android_fake();
        prepare_with(req, Hub::StrixHalo, &mut fake, Path::new("/h"), &mut |_| {}).unwrap();
    };
    run(&req);
    let pak = req.out.join("romfs.pak");
    let whole = std::fs::read(&pak).unwrap();
    // A kill mid-write: the record is removed before the work, the pack is cut short.
    std::fs::remove_file(req.out.join(".romfs.pak.key")).unwrap();
    std::fs::write(&pak, &whole[..whole.len() / 2]).unwrap();
    run(&req);
    assert_eq!(std::fs::read(&pak).unwrap(), whole);
}

#[cfg(unix)]
struct StagesFaked(ProcessRunner);

#[cfg(unix)]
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

#[cfg(unix)]
#[test]
fn android_stub_script_receives_nx_vpx_dir_and_delivers_apk_with_manifest_hash() {
    use std::os::unix::fs::PermissionsExt;

    let (req, delivery, tmp) = android_request("android-stub-script");
    let root = tmp.path().join("src");
    let headers = root.join("runtime/include/nx");
    std::fs::create_dir_all(&headers).unwrap();
    for h in ["cpu.h", "module.h", "runtime.h"] {
        std::fs::write(headers.join(h), h.as_bytes()).unwrap();
    }
    let tools = root.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let env_log = tmp.path().join("nx_vpx_dir.txt");
    let script_path = tools.join("build_android.sh");
    std::fs::write(
        &script_path,
        format!(
            "#!/bin/sh\nset -eu\nout=\"\"\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    --out) out=$2; shift 2 ;;\n    *) shift ;;\n  esac\ndone\nprintf '%s\\n' \"${{NX_VPX_DIR:-}}\" > '{}'\nmkdir -p \"$out\"\nprintf 'fake lib' > \"$out/libacnh_game.so\"\nprintf 'fake apk' > \"$out/acnh.apk\"\n",
            env_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut runner = StagesFaked(ProcessRunner::new(root, 0));
    let out = prepare_with(&req, Hub::StrixHalo, &mut runner, tmp.path(), &mut |_| {}).unwrap();
    assert_eq!(out, delivery);

    let recorded_vpx = std::fs::read_to_string(&env_log).unwrap();
    assert_eq!(
        recorded_vpx.trim_end_matches('\n'),
        req.out.join("vpx-android").display().to_string()
    );

    let delivered_apk = delivery.join("acnh.apk");
    assert_eq!(std::fs::read(&delivered_apk).unwrap(), b"fake apk");
    let manifest_bytes = std::fs::read(delivery.join("manifest.json")).unwrap();
    let manifest = acnh_core::appgame::Manifest::from_json(&manifest_bytes).unwrap();
    let apk_entry = manifest
        .files
        .iter()
        .find(|f| f.path == "acnh.apk")
        .expect("acnh.apk is in manifest.json");
    assert_eq!(apk_entry.size, b"fake apk".len() as u64);
    assert_eq!(
        apk_entry.sha256,
        acnh_core::appgame::sha256_file(&delivered_apk).unwrap()
    );
}
