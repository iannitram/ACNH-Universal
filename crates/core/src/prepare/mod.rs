//! Prepare (SPEC.md M1, M13): from a checked game folder to a build for one device family, on
//! a hub. The Rust replacement of upstream's `tools/setup_acnh.py` and the scripts it ran
//! (`acnh_version.py`, `nso2bin.py`, `pack_romfs.py`, `pack_spirv.py`, `extract_shaders.py`,
//! `sarc_endian.py`, `msg_rewrap.py`, `make_button_font.py`, `make_button_glyphs.py`), stage by
//! stage (`recipe::Stage`), each skipped when its output is already there. Every stage runs in
//! Rust, including the shaders (`shaders.rs`).
//!
//! Everything a prepare writes is made from my game folder: it stays in `out` on the hub, and
//! reaches my other devices only through the hub, over the home network (M11, M14).

pub use crate::assemble::assemble;
use crate::config::Config;
use crate::error::{Error, Result};
use crate::gamefolder::GameFolder;
pub use crate::pack_folder::{
    app_out_dir, app_out_dir_for, pack_folder, pack_folder_with, PackContext,
};
use crate::platform::{AppDirs, Os, Vars};
use crate::recipe::{hub_for, output, serves, Hub, Stage, STAGES};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

mod build;
mod deliver;
mod dev;
mod game;
mod level;
mod local;
mod media;
mod recompile;
mod redact;
mod runner;
mod shaders;
mod toolchain;
mod tools;

pub use build::*;
pub use deliver::*;
pub use dev::*;
pub use game::*;
pub use level::*;
pub use local::*;
pub use recompile::*;
pub use redact::*;
pub use runner::*;
pub use shaders::*;
pub use toolchain::*;
pub use tools::*;

/// The file a packaged source holds at its root: the commit the tree was cut from.
const SOURCE_FILE: &str = "SOURCE";

/// Fan mod choices: pt-BR is off on a fresh install; SpeedFix is on by default on computers
/// (Linux, Windows, macOS) and off on Android and iOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FanMods {
    pub ptbr: bool,
    pub speedfix: bool,
}

impl FanMods {
    /// The choices `config` gives `target`: pt-BR stays opt-in everywhere; SpeedFix is on by
    /// default on a computer unless `mods.speedfix` says otherwise, and off by default on
    /// Android and iOS.
    pub fn for_target(config: &Config, target: Os) -> FanMods {
        let speedfix = match config.get("mods.speedfix") {
            Some(value) => matches!(value, "1" | "true" | "on"),
            None => target.is_computer(),
        };
        FanMods {
            ptbr: config.enabled("mods.ptbr"),
            speedfix,
        }
    }
}

/// What a prepare is asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub game: GameFolder,
    /// The build folder (upstream's `--out`).
    pub out: PathBuf,
    pub target: Os,
    /// Compile jobs; 0 lets the stage choose (upstream: free RAM / 700 MB, at most the cores).
    pub jobs: u32,
    /// The source tree to build from. `None` finds the packaged source beside the executable,
    /// and keeps the checkout when there is none (a `cargo run`).
    pub source: Option<PathBuf>,
    /// Snapshot of the two opt-in settings for the whole prepare.
    pub fan_mods: FanMods,
    /// Where a target's final deliverable goes (`delivery_folder`): `<dropbox>/_transfers/
    /// ACNH-Universal/<ios|mac>/`, or for `android` the folder the app downloads from,
    /// `<relay app folder>/acnh-universal-game/android/`. These targets need it; the others
    /// ignore it.
    pub delivery: Option<PathBuf>,
    /// The folder the `mac` target assembles its app in (`<data>/install`); the other targets
    /// ignore it.
    pub install: Option<PathBuf>,
}

/// Where a passed tools stage is recorded: upstream keeps its tools in the repo's `private/`
/// folder, so the stage leaves nothing of its own in `out`.
fn tools_record(req: &Request) -> PathBuf {
    req.out.join(".prepare-tools.json")
}

/// Where the recompiler input hash is recorded beside `gen/`.
fn recomp_hash_file(req: &Request) -> PathBuf {
    req.out.join("gen").join(".recomp-hash")
}

/// Where the build stage records the hash of the player's inputs beside `build/`.
fn player_hash_file(req: &Request) -> PathBuf {
    req.out.join("build").join(".player-hash")
}

/// The player a build leaves in `build/`.
fn player_output(req: &Request) -> PathBuf {
    req.out
        .join("build")
        .join(if matches!(req.target, Os::Mac | Os::Ios) {
            "acnh"
        } else {
            output(req.target)
        })
}

/// Whether everything `stage` leaves in `req.out` is there. Game and recompile leave one
/// file per module; upstream's build leaves the bare player in `build/` (on the Mac the
/// plain executable), which `assemble` then makes self-contained in the install folder.
fn stage_complete(
    stage: Stage,
    req: &Request,
    root: &Path,
    expected_recomp_hash: &str,
    expected_player_hash: &str,
) -> bool {
    const MODULES: [&str; 3] = ["main", "sdk", "subsdk0"];
    match stage {
        Stage::Tools => tools_record(req).is_file(),
        Stage::Version => req.out.join("version.ini").is_file(),
        Stage::Game => MODULES.iter().all(|module| {
            req.out
                .join("analysis")
                .join(format!("{module}.bin"))
                .is_file()
        }),
        Stage::Recompile => {
            std::fs::read_to_string(recomp_hash_file(req))
                .ok()
                .is_some_and(|recorded| recorded.trim() == expected_recomp_hash)
                && MODULES.iter().all(|module| {
                    let gen = req.out.join("gen").join(module);
                    gen.join("table.cpp").is_file()
                        && wanted_profile(req, root, module).is_ok_and(|wanted| {
                            std::fs::read_to_string(gen.join("profile.txt"))
                                .ok()
                                .is_some_and(|profile| profile.trim() == wanted)
                        })
                })
        }
        Stage::Shaders => req.out.join("spirv").join("summary.txt").is_file(),
        Stage::Fonts => req
            .out
            .join("fonts")
            .join("glyphs_xbox")
            .join("console")
            .join("romfs")
            .join("Font")
            .join("ScalableFont.sarc.zs")
            .is_file(),
        Stage::Build => build_stage_complete(req, level::host_level(), expected_player_hash),
    }
}

/// Whether the Build stage's player is there, was made at the level a CPU at `host` asks for,
/// and was made from the sources the current hash names. A build of another level is built
/// again (`cpu.txt`, `bb18f27`), as a folder prepared on another computer is not kept as it
/// is; a build from other sources (a newer CLI, a pulled checkout) is built again too, and so
/// is one with no recorded hash (every device prepared before it was kept).
fn build_stage_complete(req: &Request, host: u8, expected_player_hash: &str) -> bool {
    player_output(req).is_file()
        && level::prepared_matches(&req.out, host)
        && std::fs::read_to_string(player_hash_file(req))
            .ok()
            .is_some_and(|recorded| recorded.trim() == expected_player_hash)
}

/// The repo root upstream's scripts run from: the checkout this was built from (as
/// upstream's launcher falls back to its own source folder).
pub(crate) fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The packaged source beside an executable: `source/` in the Windows zip, `../Resources/source`
/// in the Mac app, and `../share/acnh-universal/source` in the AppImage.
fn packaged_source(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    [
        "source",
        "../Resources/source",
        "../share/acnh-universal/source",
    ]
    .into_iter()
    .map(|relative| dir.join(relative))
    .find(|source| source.join(SOURCE_FILE).is_file())
}

/// The commit a packaged source names, or `None` when the folder is a checkout.
fn source_commit(source: &Path) -> Option<String> {
    let text = std::fs::read_to_string(source.join(SOURCE_FILE)).ok()?;
    let commit = text.lines().next()?.trim();
    (!commit.is_empty()).then(|| commit.to_owned())
}

/// Copy a source tree, replacing the last copy of its commit.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    if to.exists() {
        std::fs::remove_dir_all(to)?;
    }
    crate::fsutil::copy_tree_skipping(from, to, &|_| false)
}

/// Copy `source` over `copy` like `copy_tree`, but keep the tools in `copy/private` (CMake, Ninja,
/// headers, imgui, Ryubing, .NET and the shader harness are slow to fetch). A first copy for a
/// new commit (an app update) takes over the `private` of the newest earlier commit's copy:
/// `rust_tools` refetches only the pieces whose pins changed.
pub(super) fn refresh_source_copy(source: &Path, copy: &Path) -> Result<()> {
    let keep = copy.with_file_name(format!(
        ".private-keep-{}",
        copy.file_name().and_then(OsStr::to_str).unwrap_or("source")
    ));
    let _ = std::fs::remove_dir_all(&keep);
    let own = copy.join("private");
    let donor = if own.is_dir() {
        Some(own)
    } else {
        copy.parent()
            .and_then(|dir| std::fs::read_dir(dir).ok())
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path().join("private"))
            .filter(|path| path.is_dir())
            .max_by_key(|path| std::fs::metadata(path).and_then(|m| m.modified()).ok())
    };
    let kept = match donor {
        Some(donor) if !source.join("private").exists() => std::fs::rename(&donor, &keep).is_ok(),
        _ => false,
    };
    let result = copy_tree(source, copy);
    if kept {
        if result.is_ok() && !copy.join("private").exists() {
            std::fs::rename(&keep, copy.join("private"))?;
        } else {
            let _ = std::fs::remove_dir_all(&keep);
        }
    }
    result
}

/// The folder the script runs in: the named source, else the packaged source beside `exe`,
/// else the checkout. A packaged source is copied to `<data>/source/<commit>/` because the
/// package may be read-only and the script writes into `private/`. A package from another
/// commit is refused.
fn source_root(req: &Request, exe: &Path, dirs: &AppDirs, commit: Option<&str>) -> Result<PathBuf> {
    let source = req
        .source
        .clone()
        .or_else(|| packaged_source(exe))
        .unwrap_or_else(repo_root);
    let Some(found) = source_commit(&source) else {
        return Ok(source);
    };
    let expected = commit.unwrap_or(found.as_str());
    if found.as_str() != expected {
        return Err(Error::Io(format!(
            "the source in this package is commit {found}, not {expected}: use the package \
             built from the app's own source"
        )));
    }
    let copy = dirs.data.join("source").join(&found);
    refresh_source_copy(&source, &copy)?;
    Ok(copy)
}

/// The commit this binary was built from (the release sets `ACNH_SOURCE_COMMIT`).
fn app_commit() -> Option<&'static str> {
    option_env!("ACNH_SOURCE_COMMIT")
        .map(str::trim)
        .filter(|commit| !commit.is_empty())
}

/// Run every stage in order, calling `progress` as each one starts, and return `req.out`. A
/// stage whose output was already in `req.out` is skipped. When all outputs exist, Prepare
/// only recovers interrupted message reflow. A failed stage is `Error::Build` naming it,
/// with the last 20 lines of its log, run
/// through `redact`. Missing required tools are `Error::Build` before the first stage. A
/// target this hub does not serve (`recipe::serves`) is `Error::Unsupported`. For the `ios`
/// target (Mac hub, `Request::delivery` set) it runs `preflight`, the shared stages, the
/// iPhone build and the packaging, and returns the `.ipa`'s path in the delivery folder
/// instead of `Request::out`. The `mac` target (`Request::install` too) does the same with the
/// contained app and returns the `.zip`'s path. The `android` target (`Request::delivery`
/// set) builds the game library and the APK, stages them with the prepared game files, and
/// returns the delivery folder (`android_deliver`).
pub fn prepare(req: &Request, progress: &mut dyn FnMut(Stage)) -> Result<PathBuf> {
    prepare_with_warnings(req, progress).map(|(out, _)| out)
}

/// `prepare`, also returning the warnings the stages raised (a missing tool that leaves part
/// of the work for a later run), for the caller to show where its user will see them.
pub fn prepare_with_warnings(
    req: &Request,
    progress: &mut dyn FnMut(Stage),
) -> Result<(PathBuf, Vec<String>)> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    let exe = std::env::current_exe()
        .map_err(|e| Error::Io(format!("cannot find this app's executable: {e}")))?;
    let vars = Vars::from_lookup(Os::current(), |name| std::env::var(name).ok())?;
    let dirs = AppDirs::new(&vars);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let missing = toolchain(Os::current(), &path);
    let mut runner = ProcessRunner::new(repo_root(), req.jobs);
    let out = prepare_installed(
        req,
        hub_for(Os::current()),
        &exe,
        &dirs,
        app_commit(),
        &missing,
        &mut runner,
        &home,
        progress,
    )?;
    Ok((out, runner.take_warnings()))
}

/// `prepare` for an executable at `exe`, the app folders `dirs`, the source's `commit` and the
/// toolchain `missing` (the seam the tests use). A packaged source is copied into `dirs` and
/// the runner runs there.
#[allow(clippy::too_many_arguments)]
pub fn prepare_installed(
    req: &Request,
    hub: Hub,
    exe: &Path,
    dirs: &AppDirs,
    commit: Option<&str>,
    missing: &[Missing],
    runner: &mut dyn ScriptRunner,
    home: &Path,
    progress: &mut dyn FnMut(Stage),
) -> Result<PathBuf> {
    let source = source_root(req, exe, dirs, commit)?;
    runner.set_root(&source);
    run_stages(req, hub, missing, runner, home, progress)
}

/// `prepare` for a given hub, script runner and home folder, with no toolchain check (the
/// seam the runner tests use).
pub fn prepare_with(
    req: &Request,
    hub: Hub,
    runner: &mut dyn ScriptRunner,
    home: &Path,
    progress: &mut dyn FnMut(Stage),
) -> Result<PathBuf> {
    run_stages(req, hub, &[], runner, home, progress)
}

fn run_stages(
    req: &Request,
    hub: Hub,
    missing: &[Missing],
    runner: &mut dyn ScriptRunner,
    home: &Path,
    progress: &mut dyn FnMut(Stage),
) -> Result<PathBuf> {
    if !serves(hub).contains(&req.target) {
        return Err(Error::Unsupported(format!(
            "the {} hub does not build for {}: that is built on the {} hub{}",
            hub.key(),
            req.target.key(),
            hub_for(req.target).key(),
            if hub_for(req.target) == Hub::Mac {
                " (the Mac)"
            } else {
                ""
            }
        )));
    }
    let required: Vec<&Missing> = missing.iter().filter(|piece| !piece.warning).collect();
    if !required.is_empty() {
        let mut message = String::from("missing build tools:");
        for piece in required {
            message.push_str("\n  ");
            message.push_str(&piece.message);
        }
        return Err(Error::Build(message));
    }
    // The steps and the work-tree check name the same, absolute folder.
    let absolute_req;
    let req = if matches!(req.target, Os::Ios | Os::Mac | Os::Android) {
        absolute_req = Request {
            out: absolute(&req.out)?,
            ..req.clone()
        };
        &absolute_req
    } else {
        req
    };
    preflight(req, runner, home)?;
    // Recover a mod left by a previous child, even when every stage is cached.
    // Its font comes from that run's linked RomFS if the caller selected a new source.
    let prepared_romfs = req.out.join("extract").join("romfs");
    let recovery_romfs = if prepared_romfs.is_dir() {
        &prepared_romfs
    } else {
        &req.game.romfs
    };
    for warning in crate::msg::finish_pending(recovery_romfs, &req.out)
        .map_err(|error| build_error(Stage::Game, &[error.to_string()], home))?
    {
        runner.warn(&warning);
    }
    // What was there before anything ran. A script that runs on while we look may have
    // finished its next stage already: only an output from before skips a stage.
    let flags = format!("{} {}\n", req.fan_mods.ptbr, req.fan_mods.speedfix);
    let record = req.out.join(".fan-mod-settings");
    let changed = std::fs::read_to_string(&record).ok().as_deref() != Some(flags.as_str());
    let source_changed = std::fs::read_to_string(req.out.join("game_source.txt"))
        .ok()
        .is_some_and(|source| Path::new(source.trim()) != req.game.root);
    // Recheck opted-in inputs for changed archives and patches, and migrate old builds.
    let ptbr_present = std::fs::symlink_metadata(req.out.join("mods/ptbr")).is_ok();
    let speedfix_present = std::fs::read_to_string(req.out.join("gen/main/profile.txt"))
        .is_ok_and(|profile| profile.split_whitespace().any(|arg| arg == "--variant"));
    let recheck = changed
        || source_changed
        || req.fan_mods.ptbr
        || req.fan_mods.speedfix
        || ptbr_present
        || speedfix_present;
    let root = runner.root();
    let expected_recomp_hash = recomp_hash(&root)?;
    let expected_player_hash = player_hash(&runner.root(), req.target)?;
    let player_stamp_current = std::fs::read_to_string(player_hash_file(req))
        .ok()
        .is_some_and(|recorded| recorded.trim() == expected_player_hash);
    let before = STAGES.map(|stage| {
        stage_complete(
            stage,
            req,
            &root,
            &expected_recomp_hash,
            &expected_player_hash,
        ) && (stage != Stage::Tools || runner.tools_current())
            && !(recheck
                && matches!(
                    stage,
                    Stage::Game | Stage::Recompile | Stage::Shaders | Stage::Build
                ))
    });
    // The RomFS is walked once for every key of this run.
    let _keys = RunKeys::begin();
    let mut last = None;
    for (stage, was_there) in STAGES.into_iter().zip(before) {
        // The iOS and Android builds carry their own player (`build_ios.sh`, `build_android.sh`):
        // the host player this stage builds is for the hosts that run it.
        if stage == Stage::Build && matches!(req.target, Os::Ios | Os::Android) {
            continue;
        }
        if was_there
            && stage_complete(
                stage,
                req,
                &root,
                &expected_recomp_hash,
                &expected_player_hash,
            )
        {
            continue;
        }
        if stage == Stage::Build && player_output(req).is_file() && !player_stamp_current {
            runner.warn("build: the player's sources changed since the last build: rebuilding");
        }
        progress(stage);
        match stage {
            Stage::Tools => runner.tools(req)?,
            Stage::Game => runner.game(req)?,
            Stage::Version => runner.version(req)?,
            Stage::Recompile => runner.recompile(req)?,
            Stage::Shaders => {
                runner
                    .before_shaders()
                    .map_err(|log| build_error(stage, &log, home))?;
                runner.shaders(req)?;
            }
            Stage::Fonts => runner.fonts(req)?,
            Stage::Build => runner.build(req)?,
        }
        if stage == Stage::Tools {
            std::fs::create_dir_all(&req.out)?;
            std::fs::write(tools_record(req), "{\"tools\": \"ready\"}\n")?;
        }
        if stage == Stage::Recompile {
            let hash_file = recomp_hash_file(req);
            if let Some(parent) = hash_file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(hash_file, format!("{expected_recomp_hash}\n"))?;
        }
        if stage == Stage::Build {
            let hash_file = player_hash_file(req);
            if let Some(parent) = hash_file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(hash_file, format!("{expected_player_hash}\n"))?;
        }
        last = Some(stage);
    }
    if let Some(stage) = last {
        runner
            .finish()
            .map_err(|log| build_error(stage, &log, home))?;
    }
    std::fs::write(record, flags)?;
    match req.target {
        Os::Ios => ios_deliver(req, runner, home),
        Os::Mac => mac_deliver(req, runner, home),
        Os::Android => android_deliver(req, runner, home),
        _ => Ok(req.out.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::Version;

    fn request(out: PathBuf) -> Request {
        Request {
            game: GameFolder {
                root: PathBuf::from("game"),
                exefs: PathBuf::from("game/exefs"),
                romfs: PathBuf::from("game/romfs"),
                aoc: Vec::new(),
                from_importer: false,
                version: Version::V3_0_2,
            },
            out,
            target: Os::Linux,
            jobs: 0,
            source: None,
            fan_mods: FanMods::default(),
            delivery: None,
            install: None,
        }
    }

    #[test]
    fn fan_mods_default_to_speedfix_on_computers_only() {
        for target in [Os::Linux, Os::Windows, Os::Mac] {
            let mods = FanMods::for_target(&Config::default(), target);
            assert!(!mods.ptbr, "{target:?}: pt-BR stays opt-in");
            assert!(
                mods.speedfix,
                "{target:?}: a computer's SpeedFix is on by default"
            );
        }
        for target in [Os::Android, Os::Ios] {
            let mods = FanMods::for_target(&Config::default(), target);
            assert!(!mods.ptbr);
            assert!(!mods.speedfix, "{target:?} keeps the SpeedFix off");
        }
    }

    #[test]
    fn explicit_fan_mod_settings_win_over_the_target_default() {
        let mut config = Config::default();
        config.set("mods.ptbr", "1");
        config.set("mods.speedfix", "0");
        for target in [Os::Linux, Os::Windows, Os::Mac, Os::Android, Os::Ios] {
            let mods = FanMods::for_target(&config, target);
            assert!(mods.ptbr);
            assert!(!mods.speedfix, "{target:?}: the explicit off wins");
        }
        config.set("mods.speedfix", "on");
        for target in [Os::Android, Os::Ios] {
            let mods = FanMods::for_target(&config, target);
            assert!(mods.speedfix, "{target:?}: an explicit on wins");
        }
    }

    /// The Build stage is kept only when the player is there at the level this CPU asks for:
    /// a folder built at another level is built again (`cpu.txt`, `bb18f27`).
    #[test]
    fn the_build_stage_is_incomplete_when_the_level_differs_from_the_one_asked() {
        let temp = tempfile::tempdir().unwrap();
        let req = request(temp.path().to_path_buf());
        std::fs::create_dir_all(req.out.join("build")).unwrap();
        std::fs::write(req.out.join("build").join(output(req.target)), b"").unwrap();
        std::fs::write(req.out.join("build/.player-hash"), "hash\n").unwrap();

        assert!(!build_stage_complete(&req, level::V2, "hash"));

        level::write_prepared_level(&req.out, level::V2, level::REVISION).unwrap();
        assert!(build_stage_complete(&req, level::V2, "hash"));
        assert!(!build_stage_complete(&req, level::V3, "hash"));

        std::fs::write(req.out.join("cpu.txt"), "x86-64-v3\n").unwrap();
        assert!(build_stage_complete(&req, level::V3, "hash"));
        assert!(!build_stage_complete(&req, level::V2, "hash"));
    }

    #[test]
    fn the_build_stage_is_incomplete_without_the_player() {
        let temp = tempfile::tempdir().unwrap();
        let req = request(temp.path().to_path_buf());
        std::fs::write(req.out.join("cpu.txt"), "x86-64-v2\n").unwrap();
        assert!(!build_stage_complete(&req, level::V2, "hash"));
    }

    /// A player with no recorded hash (every device prepared before it was kept) or with one
    /// from other sources is built again; one recorded from these sources is kept.
    #[test]
    fn the_build_stage_is_incomplete_when_the_player_stamp_differs_or_is_missing() {
        let temp = tempfile::tempdir().unwrap();
        let req = request(temp.path().to_path_buf());
        std::fs::create_dir_all(req.out.join("build")).unwrap();
        std::fs::write(req.out.join("build").join(output(req.target)), b"").unwrap();
        level::write_prepared_level(&req.out, level::V2, level::REVISION).unwrap();

        assert!(!build_stage_complete(&req, level::V2, "hash"));

        std::fs::write(req.out.join("build/.player-hash"), "hash\n").unwrap();
        assert!(build_stage_complete(&req, level::V2, "hash"));

        std::fs::write(req.out.join("build/.player-hash"), "other\n").unwrap();
        assert!(!build_stage_complete(&req, level::V2, "hash"));
    }

    /// A runner that starts nothing and leaves a player in `build/` when the Build stage runs.
    struct BuildRunner {
        source: PathBuf,
        ran: Vec<Stage>,
    }

    impl ScriptRunner for BuildRunner {
        fn run(&mut self, _stage: Stage, _args: &[String]) -> std::result::Result<(), Vec<String>> {
            Ok(())
        }

        fn root(&self) -> PathBuf {
            self.source.clone()
        }

        fn tools(&mut self, _req: &Request) -> Result<()> {
            Ok(())
        }

        fn game(&mut self, _req: &Request) -> Result<()> {
            Ok(())
        }

        fn version(&mut self, _req: &Request) -> Result<()> {
            Ok(())
        }

        fn recompile(&mut self, _req: &Request) -> Result<()> {
            Ok(())
        }

        fn shaders(&mut self, _req: &Request) -> Result<()> {
            Ok(())
        }

        fn fonts(&mut self, _req: &Request) -> Result<()> {
            Ok(())
        }

        fn build(&mut self, req: &Request) -> Result<()> {
            self.ran.push(Stage::Build);
            std::fs::create_dir_all(req.out.join("build"))?;
            std::fs::write(req.out.join("build").join(output(req.target)), b"player")?;
            Ok(())
        }
    }

    fn seed_completed_stages(out: &Path, source: &Path) {
        const MODULES: [&str; 3] = ["main", "sdk", "subsdk0"];
        std::fs::create_dir_all(out).unwrap();
        std::fs::write(out.join(".prepare-tools.json"), "{}").unwrap();
        std::fs::write(out.join("version.ini"), "").unwrap();
        for module in MODULES {
            std::fs::create_dir_all(out.join("analysis")).unwrap();
            std::fs::write(out.join("analysis").join(format!("{module}.bin")), "").unwrap();
            std::fs::create_dir_all(out.join("gen").join(module)).unwrap();
            std::fs::write(out.join("gen").join(module).join("table.cpp"), "").unwrap();
        }
        std::fs::write(
            out.join("gen/.recomp-hash"),
            format!("{}\n", recomp_hash(source).unwrap()),
        )
        .unwrap();
        std::fs::create_dir_all(out.join("spirv")).unwrap();
        std::fs::write(out.join("spirv/summary.txt"), "").unwrap();
        let font = out.join("fonts/glyphs_xbox/console/romfs/Font/ScalableFont.sarc.zs");
        std::fs::create_dir_all(font.parent().unwrap()).unwrap();
        std::fs::write(font, "").unwrap();
        std::fs::write(out.join(".fan-mod-settings"), "false false\n").unwrap();
    }

    /// A second Prepare with the same sources keeps the player; a changed source builds it.
    #[test]
    #[cfg_attr(not(feature = "recomp"), ignore = "needs the recompiler")]
    fn a_changed_player_stamp_rebuilds_and_the_same_one_does_not() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        std::fs::create_dir_all(source.join("crates")).unwrap();
        std::fs::write(source.join("Cargo.toml"), "[workspace]\n").unwrap();
        std::fs::write(source.join("crates/lib.rs"), "one\n").unwrap();

        let req = request(temp.path().join("out"));
        seed_completed_stages(&req.out, &source);

        let mut first = BuildRunner {
            source: source.clone(),
            ran: Vec::new(),
        };
        prepare_with(
            &req,
            Hub::StrixHalo,
            &mut first,
            Path::new("/h"),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(first.ran, vec![Stage::Build]);
        assert!(req.out.join("build/.player-hash").is_file());

        let mut same = BuildRunner {
            source: source.clone(),
            ran: Vec::new(),
        };
        prepare_with(
            &req,
            Hub::StrixHalo,
            &mut same,
            Path::new("/h"),
            &mut |_| {},
        )
        .unwrap();
        assert!(same.ran.is_empty(), "the same sources keep the player");

        std::fs::write(source.join("crates/lib.rs"), "two\n").unwrap();
        let mut changed = BuildRunner {
            source: source.clone(),
            ran: Vec::new(),
        };
        prepare_with(
            &req,
            Hub::StrixHalo,
            &mut changed,
            Path::new("/h"),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(changed.ran, vec![Stage::Build]);
    }
}
