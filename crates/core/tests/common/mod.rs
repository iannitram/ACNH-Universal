//! Shared fake toolchains, synthetic NSO/RomFS builders, and harness helpers for `prepare_runner_*` integration tests.
#![allow(dead_code, unused_imports)]

// Shared helpers for the prepare runner tests (split out of prepare_runner.rs).
pub use acnh_core::config::Config;
pub use acnh_core::error::Error;
pub use acnh_core::gamefolder::GameFolder;
pub use acnh_core::platform::{AppDirs, Os, Vars};
pub use acnh_core::prepare::{
    delivery_folder, delivery_subfolder, find_speedfix_patch, install_mod_archive, install_mods,
    player_hash, prepare_installed, prepare_with, recomp_hash, recomp_hash_with, rust_version,
    speedfix_args, toolchain_with, wanted_profile, Missing, ProcessRunner, Request, ScriptRunner,
};
pub use acnh_core::recipe::{Hub, Stage, STAGES};
pub use acnh_core::version::Version;
pub use std::path::{Path, PathBuf};

pub fn request(name: &str, target: Os) -> Request {
    let d = std::env::temp_dir().join(format!("acnh-prep-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join(".fan-mod-settings"), "false false\n").unwrap();
    Request {
        game: GameFolder {
            root: PathBuf::from("/game"),
            exefs: PathBuf::from("/game/exefs"),
            romfs: PathBuf::from("/game/romfs"),
            aoc: vec![],
            from_importer: false,
            version: Version::V3_0_2,
        },
        out: d,
        target,
        jobs: 0,
        source: None,
        fan_mods: Default::default(),
        delivery: None,
        install: None,
    }
}

/// The stages that run a script: only recompile (`python3 -m recomp` until #49).
pub fn scripted() -> Vec<Stage> {
    vec![Stage::Recompile]
}

#[derive(Default)]
pub struct Fake {
    pub ran: Vec<Stage>,
    pub args: Vec<Vec<String>>,
    pub fail_at: Option<Stage>,
    /// Fails the script `tools/bundle_mods.sh` (the network is down), whatever the stage.
    pub fail_bundle: bool,
    /// The warnings the stages raised (`bundle_mods_optional` reports a failed bundle here).
    pub warnings: Vec<String>,
    pub root: Option<PathBuf>,
    /// The programs `probe` finds (and what they print); the others are not there.
    pub tools: Vec<(&'static str, &'static str)>,
    pub probed: Vec<String>,
    /// The `(build, install)` folders the Mac's app was assembled from and into.
    pub assembled: Vec<(PathBuf, PathBuf)>,
    /// What the Version stage writes to version.ini (`IOS_VERSION_INI` when `None`).
    pub ini: Option<&'static str>,
    /// The source folder `root` answers with (the checkout when `None`).
    pub source_dir: Option<PathBuf>,
    /// The tools under the source folder are gone or out of date (the record in `out` stands).
    pub tools_lost: bool,
    /// `tools/build_android.sh` makes `libacnh_game.so` in the folder named by its `--out`.
    pub android_builds: bool,
    /// The Recompile stage writes each module's wanted `profile.txt`, as the Rust recompile
    /// does, and records the modules whose profile was stale (#680).
    pub recompile_profiles: bool,
    pub recompiled: Vec<String>,
    /// `git` cannot be started at all. Otherwise a `git` with no answer in `tools` says the
    /// folder is no repository, as it does for a temp folder: every target's pre-flight asks
    /// it (#774).
    pub no_git: bool,
}

/// A script call without the `env PATH=...` a Mac that has Homebrew puts before it.
pub fn without_env(args: &[String]) -> &[String] {
    if args.first().is_some_and(|program| program == "env") {
        let set = args[1..].iter().take_while(|arg| arg.contains('=')).count();
        &args[1 + set..]
    } else {
        args
    }
}

/// What git says about a folder in no repository.
pub const NOT_A_REPOSITORY: &str =
    "fatal: not a git repository (or any of the parent directories): .git
";

impl Fake {
    /// A Mac whose prepared folder is no git repository (the Mac target needs no other tool).
    pub fn with_mac_tools() -> Fake {
        Fake {
            tools: vec![(
                "git:stderr",
                "fatal: not a git repository (or any of the parent directories): .git\n",
            )],
            ..Fake::default()
        }
    }

    /// A Mac with Xcode, cargo and the iOS Rust target.
    pub fn with_ios_tools() -> Fake {
        Fake {
            tools: vec![
                ("xcrun", "/Applications/Xcode.app/iPhoneOS.sdk\n"),
                ("cargo", "cargo 1.90.0\n"),
                ("rustup", "aarch64-apple-darwin\naarch64-apple-ios\n"),
                // `git` fails (it is not found in the fake), saying the folder is no repository.
                (
                    "git:stderr",
                    "fatal: not a git repository (or any of the parent directories): .git\n",
                ),
            ],
            ..Fake::default()
        }
    }
}

impl ScriptRunner for Fake {
    fn run(&mut self, stage: Stage, args: &[String]) -> Result<(), Vec<String>> {
        self.ran.push(stage);
        self.args.push(args.to_vec());
        if self.fail_bundle && args.iter().any(|a| a == "tools/bundle_mods.sh") {
            return Err(vec!["curl: could not resolve host".to_owned()]);
        }
        if self.fail_at == Some(stage) {
            return Err(vec!["boom at /home/me/x".to_owned()]);
        }
        if self.android_builds
            && without_env(args)
                .first()
                .is_some_and(|a| a == "tools/build_android.sh")
        {
            let out = args.iter().position(|a| a == "--out").map(|i| &args[i + 1]);
            let out = PathBuf::from(out.expect("the script is given --out"));
            std::fs::create_dir_all(&out).unwrap();
            std::fs::write(out.join("libacnh_game.so"), b"elf-bytes").unwrap();
            std::fs::write(out.join("acnh.apk"), b"fake apk").unwrap();
        }
        Ok(())
    }

    fn set_root(&mut self, root: &Path) {
        self.root = Some(root.to_owned());
    }

    fn warn(&mut self, message: &str) {
        self.warnings.push(message.to_owned());
    }

    fn tools(&mut self, _req: &Request) -> Result<(), Error> {
        self.tools_lost = false;
        Ok(())
    }

    fn tools_current(&self) -> bool {
        !self.tools_lost
    }

    fn game(&mut self, _req: &Request) -> Result<(), Error> {
        Ok(())
    }

    fn version(&mut self, req: &Request) -> Result<(), Error> {
        // What the Version stage writes.
        std::fs::create_dir_all(&req.out).unwrap();
        std::fs::write(
            req.out.join("version.ini"),
            self.ini.unwrap_or(IOS_VERSION_INI),
        )
        .unwrap();
        Ok(())
    }

    fn root(&self) -> PathBuf {
        self.source_dir
            .clone()
            .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
    }

    fn recompile(&mut self, req: &Request) -> Result<(), Error> {
        self.ran.push(Stage::Recompile);
        if self.fail_at == Some(Stage::Recompile) {
            return Err(Error::Build("stage recompile: boom at ~/x".to_owned()));
        }
        if self.recompile_profiles {
            for module in ["sdk", "subsdk0", "main"] {
                let gen = req.out.join("gen").join(module);
                let current = std::fs::read_to_string(gen.join("profile.txt")).unwrap_or_default();
                let wanted = wanted_profile(req, &self.root(), module)?;
                if current.trim() != wanted {
                    self.recompiled.push(module.to_owned());
                    std::fs::create_dir_all(&gen).unwrap();
                    std::fs::write(gen.join("profile.txt"), format!("{wanted}\n")).unwrap();
                }
            }
        }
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

    fn assemble(&mut self, build: &Path, install: &Path) -> acnh_core::Result<PathBuf> {
        self.assembled.push((build.to_owned(), install.to_owned()));
        Ok(install.join("ACNH-Universal.app"))
    }

    fn probe_stderr(&mut self, program: &str, _args: &[&str]) -> Option<(bool, String)> {
        let found = self
            .tools
            .iter()
            .find(|(name, _)| *name == format!("{program}:stderr"))
            .map(|(_, error)| (false, (*error).to_owned()));
        if found.is_none() && program == "git" && !self.no_git {
            return Some((false, NOT_A_REPOSITORY.to_owned()));
        }
        found
    }

    fn probe(&mut self, program: &str, args: &[&str]) -> Option<String> {
        self.probed.push(format!("{program} {}", args.join(" ")));
        self.tools
            .iter()
            .find(|(name, _)| *name == program)
            .map(|(_, output)| (*output).to_owned())
    }
}

/// The files a stage leaves in the build folder (tools: none there).
pub fn outputs(out: &Path, stage: Stage) -> Vec<PathBuf> {
    let modules = ["main", "sdk", "subsdk0"];
    match stage {
        Stage::Tools => vec![],
        Stage::Game => modules
            .iter()
            .map(|m| out.join("analysis").join(format!("{m}.bin")))
            .collect(),
        Stage::Version => vec![out.join("version.ini")],
        Stage::Recompile => modules
            .iter()
            .map(|m| out.join("gen").join(m).join("table.cpp"))
            .collect(),
        Stage::Shaders => vec![out.join("spirv").join("summary.txt")],
        Stage::Fonts => {
            vec![out.join("fonts/glyphs_xbox/console/romfs/Font/ScalableFont.sarc.zs")]
        }
        Stage::Build => vec![out.join("build").join("acnh")],
    }
}

pub fn make(paths: &[PathBuf]) {
    for path in paths {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "synthetic").unwrap();
    }
}

/// Record the player stamp a prepared folder needs for the Build stage to be skipped, as a
/// real build would (the tests' runner builds from this checkout).
pub fn stamp_player(out: &Path, target: Os) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let hash = player_hash(&root, target).unwrap();
    std::fs::create_dir_all(out.join("build")).unwrap();
    std::fs::write(out.join("build/.player-hash"), format!("{hash}\n")).unwrap();
}

pub fn toolchain_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("acnh-tool-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn file(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "synthetic").unwrap();
}

pub fn find<'a>(missing: &'a [Missing], what: &str) -> Option<&'a Missing> {
    missing.iter().find(|piece| piece.what == what)
}

/// A dropbox folder with `_transfers/ACNH-Universal/` in it, and the request that delivers to
/// its `ios` folder.
/// The version the Apple deliveries are named with: `tools/build_version.sh`'s short build
/// (`<BASE_VER>-<VCODE>`, as the script prints them in this checkout), not the crate's own.
pub fn apple_version() -> String {
    let output = std::process::Command::new("bash")
        .arg("tools/build_version.sh")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .output();
    // Where the script cannot run (Windows runners have no usable bash), Prepare's
    // package_version falls back to the crate version, and so does this.
    let Some(output) = output.ok().filter(|o| o.status.success()) else {
        return env!("CARGO_PKG_VERSION").to_owned();
    };
    let text = String::from_utf8(output.stdout).unwrap();
    let value = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
            .unwrap()
            .to_owned()
    };
    let version = format!(
        "{}-{}",
        value("BASE_VER").split('+').next().unwrap(),
        value("VCODE")
    );
    // The package scripts refuse a `+`; the name is the build's, not the crate's.
    assert!(!version.contains('+'), "{version}");
    assert!(version.contains('-'), "{version}");
    assert!(
        version
            .split('-')
            .next_back()
            .unwrap()
            .parse::<u64>()
            .unwrap()
            >= 1100,
        "{version}"
    );
    version
}

pub const IOS_VERSION_INI: &str =
    "# Written by acnh_core::prepare: the version this folder holds and its build profile.\n\
    build_id = fcd2bb238abe99e925b4e452df1f41f1\nversion = 3.0.2\ntitle_version = 0\nhooks = -\n";
