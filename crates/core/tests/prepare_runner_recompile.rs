// Prepare runner tests: recompile caching. Split from prepare_runner.rs.
mod common;

use common::*;

fn seed_all_stages_without_recomp_hash(out: &Path, target: Os) {
    std::fs::write(out.join(".prepare-tools.json"), "{}").unwrap();
    for stage in STAGES {
        make(&outputs(out, stage));
        if stage == Stage::Build {
            stamp_player(out, target);
        }
    }
}

#[test]
fn recompile_with_missing_hash_reruns_and_writes_hash() {
    let req = request("recomp-missing-hash", Os::Linux);
    seed_all_stages_without_recomp_hash(&req.out, req.target);
    assert!(!req.out.join("gen/.recomp-hash").exists());

    let mut fake = Fake::default();
    fake.tools.push(("git", "false\n"));
    prepare_with(
        &req,
        Hub::StrixHalo,
        &mut fake,
        Path::new("/h"),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(fake.ran, vec![Stage::Recompile]);

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let expected = recomp_hash(&root).unwrap();
    let recorded = std::fs::read_to_string(req.out.join("gen/.recomp-hash")).unwrap();
    assert_eq!(recorded.trim(), expected);
}

#[test]
fn recompile_with_changed_hash_reruns_and_updates_hash() {
    let req = request("recomp-changed-hash", Os::Linux);
    seed_all_stages_without_recomp_hash(&req.out, req.target);
    std::fs::write(req.out.join("gen/.recomp-hash"), "stale-hash\n").unwrap();

    let mut fake = Fake::default();
    fake.tools.push(("git", "false\n"));
    prepare_with(
        &req,
        Hub::StrixHalo,
        &mut fake,
        Path::new("/h"),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(fake.ran, vec![Stage::Recompile]);

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let expected = recomp_hash(&root).unwrap();
    let recorded = std::fs::read_to_string(req.out.join("gen/.recomp-hash")).unwrap();
    assert_eq!(recorded.trim(), expected);
}

#[test]
fn recompile_with_matching_hash_stays_cached() {
    let req = request("recomp-matching-hash", Os::Linux);
    seed_all_stages_without_recomp_hash(&req.out, req.target);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let expected = recomp_hash(&root).unwrap();
    std::fs::write(req.out.join("gen/.recomp-hash"), format!("{expected}\n")).unwrap();

    let mut fake = Fake::default();
    fake.tools.push(("git", "false\n"));
    prepare_with(
        &req,
        Hub::StrixHalo,
        &mut fake,
        Path::new("/h"),
        &mut |_| {},
    )
    .unwrap();
    assert!(!fake.ran.contains(&Stage::Recompile));
    assert!(fake.ran.is_empty());
}

#[test]
fn recompile_hash_changes_with_the_emitter_fingerprint_and_the_regcache_switches() {
    let none = |_: &str| None::<String>;
    let h1 = recomp_hash_with("emitter-1", none);
    let h2 = recomp_hash_with("emitter-2", none);
    assert_ne!(h1, h2);
    let switched = |name: &str| (name == "NX_REGCACHE").then(|| "0".to_owned());
    assert_ne!(h1, recomp_hash_with("emitter-1", switched));
    // The old python files under the source are no longer an input.
    let source = std::env::temp_dir().join(format!("acnh-recomp-src-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&source);
    std::fs::create_dir_all(source.join("recomp")).unwrap();
    std::fs::write(source.join("recomp/emit.py"), "def emit(): return 1\n").unwrap();
    let before = recomp_hash(&source).unwrap();
    std::fs::write(source.join("recomp/emit.py"), "def emit(): return 2\n").unwrap();
    assert_eq!(before, recomp_hash(&source).unwrap());
    let _ = std::fs::remove_dir_all(&source);
}
