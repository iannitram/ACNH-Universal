//! `Prepare` runner integration tests for stage ordering, up-to-date fingerprint skipping, cancellation, and failure propagation.
// Prepare runner tests: stage order, skipping and failures. Split from prepare_runner.rs.
// Prepare needs the recompiler: a core without `recomp` (the phone players', #778) stops it.
#![cfg(feature = "recomp")]
mod common;

use common::*;

#[test]
fn stages_run_in_order_and_progress_sees_each_once() {
    let req = request("order", Os::Linux);
    let mut fake = Fake::default();
    fake.tools.push(("git", "false\n"));
    let mut seen = vec![];
    let out = prepare_with(
        &req,
        Hub::StrixHalo,
        &mut fake,
        Path::new("/home/me"),
        &mut |s| seen.push(s),
    )
    .unwrap();
    assert_eq!(out, req.out);
    assert_eq!(fake.ran, scripted());
    assert_eq!(seen, STAGES.to_vec());
}

#[test]
fn a_stage_with_its_output_is_skipped() {
    let req = request("skip", Os::Linux);
    let spirv = req.out.join("spirv");
    std::fs::create_dir_all(&spirv).unwrap();
    std::fs::write(spirv.join("summary.txt"), "x").unwrap();
    let mut fake = Fake::default();
    fake.tools.push(("git", "false\n"));
    let mut seen = Vec::new();
    prepare_with(&req, Hub::StrixHalo, &mut fake, Path::new("/h"), &mut |s| {
        seen.push(s)
    })
    .unwrap();
    assert!(!seen.contains(&Stage::Shaders));
    assert!(seen.contains(&Stage::Fonts));
    assert_eq!(fake.ran, vec![Stage::Recompile]);
}

#[test]
fn a_failing_script_stops_with_build_naming_the_stage() {
    let req = request("fail", Os::Linux);
    let mut fake = Fake {
        fail_at: Some(Stage::Recompile),
        ..Fake::default()
    };
    let err = prepare_with(
        &req,
        Hub::StrixHalo,
        &mut fake,
        Path::new("/home/me"),
        &mut |_| {},
    )
    .unwrap_err();
    match err {
        Error::Build(m) => {
            assert!(m.contains("recompile"), "{m}");
            assert!(m.contains("boom at ~/x"), "{m}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(fake.ran.last(), Some(&Stage::Recompile));
}

#[test]
fn a_target_the_hub_does_not_serve_is_unsupported() {
    let req = request("unsup", Os::Windows);
    let err = prepare_with(
        &req,
        Hub::StrixHalo,
        &mut Fake::default(),
        Path::new("/h"),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)));
}

#[test]
fn completed_tools_version_and_build_do_not_run_again() {
    let req = request("completed", Os::Linux);
    std::fs::write(req.out.join(".prepare-tools.json"), "{}").unwrap();
    std::fs::write(req.out.join("version.ini"), "synthetic version").unwrap();
    std::fs::create_dir_all(req.out.join("build")).unwrap();
    std::fs::write(req.out.join("build/acnh"), "synthetic executable").unwrap();
    stamp_player(&req.out, req.target);
    let mut fake = Fake::default();
    fake.tools.push(("git", "false\n"));
    let mut seen = Vec::new();
    prepare_with(&req, Hub::StrixHalo, &mut fake, Path::new("/h"), &mut |s| {
        seen.push(s)
    })
    .unwrap();
    assert_eq!(fake.ran, vec![Stage::Recompile]);
    assert_eq!(
        seen,
        vec![Stage::Game, Stage::Recompile, Stage::Shaders, Stage::Fonts]
    );
}

#[test]
fn incomplete_module_outputs_are_not_skipped() {
    let req = request("partial", Os::Linux);
    std::fs::create_dir_all(req.out.join("analysis")).unwrap();
    std::fs::write(req.out.join("analysis/main.bin"), "synthetic module").unwrap();
    std::fs::create_dir_all(req.out.join("gen/main")).unwrap();
    std::fs::write(req.out.join("gen/main/table.cpp"), "// synthetic table").unwrap();
    std::fs::write(req.out.join("gen/main/profile.txt"), "none\n").unwrap();
    let mut fake = Fake::default();
    fake.tools.push(("git", "false\n"));
    let mut seen = Vec::new();
    prepare_with(&req, Hub::StrixHalo, &mut fake, Path::new("/h"), &mut |s| {
        seen.push(s)
    })
    .unwrap();
    assert!(seen.contains(&Stage::Game));
    assert!(fake.ran.contains(&Stage::Recompile));
    for module in ["sdk", "subsdk0"] {
        std::fs::write(
            req.out.join("analysis").join(format!("{module}.bin")),
            "synthetic module",
        )
        .unwrap();
        std::fs::create_dir_all(req.out.join("gen").join(module)).unwrap();
        std::fs::write(
            req.out.join("gen").join(module).join("table.cpp"),
            "// synthetic table",
        )
        .unwrap();
        std::fs::write(
            req.out.join("gen").join(module).join("profile.txt"),
            "none\n",
        )
        .unwrap();
    }
    let mut fake = Fake::default();
    fake.tools.push(("git", "false\n"));
    let mut seen2 = Vec::new();
    prepare_with(&req, Hub::StrixHalo, &mut fake, Path::new("/h"), &mut |s| {
        seen2.push(s)
    })
    .unwrap();
    assert!(!seen2.contains(&Stage::Game));
    assert!(!fake.ran.contains(&Stage::Recompile));
}
