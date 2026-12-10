//! `Prepare` runner integration tests for subprocess execution logging and pure-Rust asset/font/pack stages.
// Prepare runner tests: the process runner and the Rust stages. Split from prepare_runner.rs.
// Prepare needs the recompiler: a core without `recomp` (the phone players', #778) stops it.
#![cfg(feature = "recomp")]
mod common;

use common::*;

#[test]
fn process_runner_keeps_stdout_and_stderr_lines_separate() {
    // The system's shell, so the test needs nothing a build machine may lack.
    let command = if cfg!(windows) {
        ["cmd", "/C", "echo stdout& echo stderr>&2& exit /b 1"]
    } else {
        ["sh", "-c", "printf stdout; printf stderr >&2; exit 1"]
    }
    .map(str::to_owned);
    let log = ProcessRunner::new(std::env::temp_dir(), 0)
        .run(Stage::Shaders, &command)
        .unwrap_err();
    assert_eq!(log, vec!["stdout", "stderr"]);
}

/// A runner that starts nothing: the Rust shaders stage must not need a script.
struct Idle;

impl ScriptRunner for Idle {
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
}

fn prepare_error(req: &Request) -> String {
    prepare_with(
        req,
        Hub::StrixHalo,
        &mut Idle,
        Path::new("/home/me"),
        &mut |_| {},
    )
    .unwrap_err()
    .to_string()
}

#[test]
fn prepare_reaches_the_rust_sarc_fix_for_a_mod() {
    // The shaders stage runs `sarc::fix_archives` on each mod's romfs: an archive that is
    // not a SARC is refused with the sarc reader's own message.
    let req = request("sarc-live", Os::Linux);
    let mod_romfs = req.out.join("mods").join("tr").join("romfs");
    std::fs::create_dir_all(&mod_romfs).unwrap();
    std::fs::write(mod_romfs.join("bad.sarc.zs"), b"not an archive").unwrap();

    let message = prepare_error(&req);
    assert!(message.contains("stage shaders"), "{message}");
    assert!(
        message.contains("SARC archive")
            || message.contains("zstd")
            || message.contains("translator"),
        "{message}"
    );
}

#[test]
fn prepare_reaches_the_rust_shader_extraction() {
    // With a RomFS and no translator installed, the stage runs the Rust extraction (it makes
    // `shaders_extracted`) and then refuses plainly, without starting the script.
    let mut req = request("shaders-live", Os::Linux);
    let romfs = req.out.join("romfs");
    std::fs::create_dir_all(&romfs).unwrap();
    req.game.romfs = romfs;

    let message = prepare_error(&req);
    assert!(req.out.join("shaders_extracted").exists(), "{message}");
    assert!(message.contains("stage shaders"), "{message}");
}

fn make_completed_stage(out: &Path, stage: Stage, target: Os) {
    make(&outputs(out, stage));
    if stage == Stage::Recompile {
        for module in ["main", "sdk", "subsdk0"] {
            std::fs::write(out.join("gen").join(module).join("profile.txt"), "none\n").unwrap();
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let hash = recomp_hash(&root).unwrap();
        std::fs::write(out.join("gen/.recomp-hash"), format!("{hash}\n")).unwrap();
    }
    if stage == Stage::Build {
        stamp_player(out, target);
    }
}

#[test]
fn the_tools_stage_reruns_when_the_tools_are_gone_though_its_record_stands() {
    let req = request("tools-lost", Os::Linux);
    std::fs::write(req.out.join(".prepare-tools.json"), "{}").unwrap();
    for stage in STAGES {
        make_completed_stage(&req.out, stage, req.target);
    }
    let mut fake = stand_in_fake();
    fake.tools_lost = true;
    let mut seen = vec![];
    prepare_with(&req, Hub::StrixHalo, &mut fake, Path::new("/h"), &mut |s| {
        seen.push(s)
    })
    .unwrap();
    assert_eq!(seen, vec![Stage::Tools]);
    // Once it has run, the next Prepare finds them and runs nothing.
    let mut again = vec![];
    prepare_with(&req, Hub::StrixHalo, &mut fake, Path::new("/h"), &mut |s| {
        again.push(s)
    })
    .unwrap();
    assert!(again.is_empty());
}

fn stand_in_fake() -> Fake {
    Fake::default()
}
