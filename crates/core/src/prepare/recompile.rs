//! The recompile stage: the recompiled game code from the game executable.

use super::*;

/// The `NX_REGCACHE*` switches the emitter reads (`crates/recomp/src/emit/regcache.rs`): they
/// change the code it writes, so their values are inputs of the recompile.
const REGCACHE_SWITCHES: [&str; 4] = [
    "NX_REGCACHE",
    "NX_REGCACHE_REGS",
    "NX_REGCACHE_FLAGS",
    "NX_REGCACHE_V",
];

/// A build version that moves with the code: the engine's version (the workspace
/// version) plus a fingerprint of this crate's source. It is the version term in the
/// `romfs.pak`, `spirv.pak` and shaders keys.
pub(super) fn build_version() -> String {
    format!(
        "{}+{}",
        env!("CARGO_PKG_VERSION"),
        env!("ACNH_CORE_FINGERPRINT")
    )
}

/// Deterministic SHA-256 hash of the recompiler inputs, so a change to the recompiler
/// invalidates `gen/`: the emitter's own source fingerprint (taken when it was built) and
/// the values of the `NX_REGCACHE*` switches. `source` is the repo root; nothing under it
/// is read now that the recompiler is the in-process `acnh_recomp` crate.
///
/// A core built without the `recomp` feature (the Android and iOS players', #778) has no
/// emitter to fingerprint, so this returns `Error::Unsupported` there.
pub fn recomp_hash(_source: &Path) -> Result<String> {
    Ok(recomp_hash_with(emitter_fingerprint()?, |name| {
        std::env::var(name).ok()
    }))
}

/// The in-process emitter's source fingerprint, taken when `acnh-recomp` was built.
#[cfg(feature = "recomp")]
fn emitter_fingerprint() -> Result<&'static str> {
    Ok(acnh_recomp::EMITTER_FINGERPRINT)
}

/// Without the `recomp` feature there is no emitter in this build.
#[cfg(not(feature = "recomp"))]
fn emitter_fingerprint() -> Result<&'static str> {
    Err(no_recompiler())
}

/// What a core without the `recomp` feature says for anything that needs the recompiler.
#[cfg(not(feature = "recomp"))]
pub(super) fn no_recompiler() -> Error {
    Error::Unsupported(
        "this build has no recompiler (acnh-core's `recomp` feature is off): \
         Prepare runs on a computer, not in the phone or tablet player"
            .into(),
    )
}

/// `recomp_hash` for a given emitter fingerprint and environment lookup.
pub fn recomp_hash_with(fingerprint: &str, env: impl Fn(&str) -> Option<String>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"rust-emitter:");
    hasher.update(fingerprint.as_bytes());
    hasher.update(b"\0");
    for name in REGCACHE_SWITCHES {
        hasher.update(name.as_bytes());
        hasher.update(b"=");
        match env(name) {
            Some(value) => {
                hasher.update(b"1");
                hasher.update(value.as_bytes());
            }
            None => hasher.update(b"0"),
        }
        hasher.update(b"\0");
    }
    format!("{:x}", hasher.finalize())
}

pub(super) fn default_jobs(requested: u32) -> u32 {
    if requested > 0 {
        return requested;
    }
    std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1)
        .max(1)
}

/// Compute `(profile, pch, warning)` for `module` using the shared `speedfix_args` lookup.
fn module_profile(
    req: &Request,
    root: &Path,
    module: &str,
    hooks: &str,
    version: &str,
    game_src: &Path,
) -> (String, Option<PathBuf>, Option<String>) {
    let (variant, warning) = speedfix_args(
        req.fan_mods.speedfix,
        module,
        version,
        game_src,
        root,
        &req.out,
        false,
    );
    let pch = variant.get(1).map(PathBuf::from);
    let mut args = Vec::new();
    if module == "main" && hooks != "-" {
        args.push("--hooks".to_owned());
        args.push(hooks.to_owned());
    }
    args.extend(variant);
    let profile = if args.is_empty() {
        "none".to_owned()
    } else {
        args.join(" ")
    };
    (profile, pch, warning)
}

/// The profile a module's `gen/<module>/profile.txt` should hold: the `--hooks` and
/// `--variant` arguments `rust_recompile` passes it, or `none`. Shared with Prepare's
/// stage-done check so a cached recompile is skipped only when its profile is the wanted one.
/// `root` is the runner's root, the same one `rust_recompile` gets, so both look for the
/// SpeedFix patch in the same `<root>/private/mods_cache/`.
pub fn wanted_profile(req: &Request, root: &Path, module: &str) -> Result<String> {
    let ver_ini = std::fs::read_to_string(req.out.join("version.ini"))
        .ok()
        .and_then(|s| Config::parse(&s).ok())
        .unwrap_or_default();
    let hooks = ver_ini.get("hooks").unwrap_or("-");
    let version = ver_ini.get("version").unwrap_or("unknown");
    let game_src = std::fs::read_to_string(req.out.join("game_source.txt"))
        .ok()
        .map(|s| PathBuf::from(s.trim()))
        .unwrap_or_else(|| req.game.root.clone());
    let (profile, _, _) = module_profile(req, root, module, hooks, version, &game_src);
    Ok(profile)
}

/// A `gen/<module>` already made in the game's source folder, taken in place of a recompile
/// when the hash Rust recorded beside it (`gen/.recomp-hash`, the file `prepare` writes) is
/// the current one and its profile is the wanted one.
pub(super) fn prepared_gen(
    out: &Path,
    module: &str,
    profile: &str,
    expected_hash: &str,
) -> Option<PathBuf> {
    let src = std::fs::read_to_string(out.join("game_source.txt")).ok()?;
    let pre = Path::new(src.trim()).join("gen");
    let same = std::fs::read_to_string(pre.join(".recomp-hash"))
        .ok()
        .is_some_and(|h| h.trim() == expected_hash);
    let prof = std::fs::read_to_string(pre.join(module).join("profile.txt")).ok()?;
    let table = pre.join(module).join("table.cpp");
    if same && prof.trim() == profile && table.is_file() {
        Some(pre.join(module))
    } else {
        None
    }
}

pub(super) fn rust_recompile(req: &Request, root: &Path, jobs: u32) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    let ver_ini = std::fs::read_to_string(req.out.join("version.ini"))
        .ok()
        .and_then(|s| Config::parse(&s).ok())
        .unwrap_or_default();
    let hooks = ver_ini.get("hooks").unwrap_or("-").to_owned();
    let version = ver_ini.get("version").unwrap_or("unknown").to_owned();
    let game_src = std::fs::read_to_string(req.out.join("game_source.txt"))
        .ok()
        .map(|s| PathBuf::from(s.trim()))
        .unwrap_or_else(|| req.game.root.clone());

    let jobs = default_jobs(jobs);
    let expected_hash = recomp_hash(root)?;
    let recorded_hash = std::fs::read_to_string(recomp_hash_file(req)).ok();
    let hash_matches = recorded_hash
        .as_deref()
        .is_some_and(|h| h.trim() == expected_hash);

    let logs = req.out.join("logs");
    std::fs::create_dir_all(&logs)?;

    for (module, base) in [
        ("sdk", 0x40_1000_0000u64),
        ("subsdk0", 0x40_1800_0000u64),
        ("main", 0x40_0000_0000u64),
    ] {
        let hooks_path = if module == "main" && hooks != "-" {
            Some(root.join(&hooks))
        } else {
            None
        };
        let (profile, pch, warning) =
            module_profile(req, root, module, &hooks, &version, &game_src);
        if let Some(warning) = warning {
            warnings.push(warning);
        }

        let gen = req.out.join("gen").join(module);
        let table = gen.join("table.cpp");
        let prof_file = gen.join("profile.txt");
        let prof_matches = std::fs::read_to_string(&prof_file)
            .ok()
            .is_some_and(|p| p.trim() == profile);
        let stale = !table.is_file()
            || !hash_matches
            || !prof_matches
            || (module == "main"
                && req.fan_mods.speedfix
                && pch.as_deref().is_some_and(|p| mtime_newer(p, &table)))
            || (module == "main" && hooks != "-" && mtime_newer(&root.join(&hooks), &table));

        if !stale {
            continue;
        }
        if let Some(pre) = prepared_gen(&req.out, module, &profile, &expected_hash) {
            copy_tree(&pre, &gen)?;
            crate::platform::atomic_write(&prof_file, format!("{profile}\n").as_bytes())?;
            continue;
        }

        let log_path = logs.join(format!("recomp_{module}.log"));
        let module_job = ModuleJob {
            nso: req.out.join("exefs").join(module),
            gen: gen.clone(),
            module,
            base,
            jobs,
            hooks: hooks_path,
            variant: pch,
        };
        recompile_module(module_job, &log_path)?;
        crate::platform::atomic_write(&prof_file, format!("{profile}\n").as_bytes())?;
    }
    Ok(warnings)
}

/// One module's recompile: what `rust_recompile` hands the in-process recompiler.
#[cfg_attr(not(feature = "recomp"), allow(dead_code))]
struct ModuleJob<'a> {
    nso: PathBuf,
    gen: PathBuf,
    module: &'a str,
    base: u64,
    jobs: u32,
    hooks: Option<PathBuf>,
    variant: Option<PathBuf>,
}

/// One module through the in-process recompiler, its output lines in `log_path`.
#[cfg(feature = "recomp")]
fn recompile_module(job: ModuleJob<'_>, log_path: &Path) -> Result<()> {
    use std::io::Write;
    let mut log_file = std::io::BufWriter::new(std::fs::File::create(log_path)?);
    let opts = acnh_recomp::RecompileOptions {
        nso: job.nso,
        out: job.gen,
        name: job.module.to_owned(),
        base: job.base,
        jobs: job.jobs as usize,
        only: None,
        hooks: job.hooks,
        variant: job.variant,
    };
    let result = acnh_recomp::recompile(&opts, &mut |line| {
        let _ = writeln!(log_file, "{line}");
    });
    let _ = log_file.flush();
    match result {
        Ok(_) => Ok(()),
        Err(err) => Err(Error::Build(format!(
            "stage recompile ({}): {err}",
            job.module
        ))),
    }
}

/// Without the `recomp` feature there is no recompiler to run, and no log is made.
#[cfg(not(feature = "recomp"))]
fn recompile_module(_job: ModuleJob<'_>, _log_path: &Path) -> Result<()> {
    Err(no_recompiler())
}

#[cfg(test)]
mod recomp_staleness_tests {
    use super::{build_version, prepared_gen, recomp_hash, recomp_hash_with};
    use std::path::Path;

    fn none(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn the_hash_changes_with_the_emitter_fingerprint() {
        assert_ne!(
            recomp_hash_with("emitter-a", none),
            recomp_hash_with("emitter-b", none)
        );
        assert_eq!(
            recomp_hash_with("emitter-a", none),
            recomp_hash_with("emitter-a", none)
        );
    }

    #[test]
    fn the_hash_changes_with_each_regcache_switch() {
        let base = recomp_hash_with("e", none);
        for switch in [
            "NX_REGCACHE",
            "NX_REGCACHE_REGS",
            "NX_REGCACHE_FLAGS",
            "NX_REGCACHE_V",
        ] {
            let set =
                |value: &'static str| move |name: &str| (name == switch).then(|| value.to_owned());
            let zero = recomp_hash_with("e", set("0"));
            assert_ne!(base, zero, "{switch} set is not seen");
            assert_ne!(
                zero,
                recomp_hash_with("e", set("1")),
                "{switch} value is not seen"
            );
        }
    }

    #[cfg(not(feature = "recomp"))]
    #[test]
    fn without_the_recompiler_the_hash_and_the_stage_say_so() {
        use super::{recompile_module, ModuleJob};
        use crate::Error;
        let dir = std::env::temp_dir().join(format!("acnh-no-recomp-{}", std::process::id()));
        let log = dir.join("recomp_main.log");
        let unsupported = |r: crate::Result<_>| match r {
            Err(Error::Unsupported(why)) => assert!(why.contains("no recompiler"), "{why}"),
            other => panic!("expected Unsupported, got {other:?}"),
        };
        unsupported(recomp_hash(Path::new("/nonexistent")).map(|_| ()));
        let job = ModuleJob {
            nso: dir.join("exefs/main"),
            gen: dir.join("gen/main"),
            module: "main",
            base: 0,
            jobs: 1,
            hooks: None,
            variant: None,
        };
        unsupported(recompile_module(job, &log));
        assert!(!log.exists(), "no log is made without a recompiler");
    }

    #[cfg(feature = "recomp")]
    #[test]
    fn the_real_hash_carries_the_built_fingerprint_and_ignores_the_source_folder() {
        let a = recomp_hash(Path::new("/nonexistent-a")).unwrap();
        let b = recomp_hash(Path::new("/nonexistent-b")).unwrap();
        assert_eq!(a, b);
        assert_eq!(acnh_recomp::EMITTER_FINGERPRINT.len(), 64);
    }

    #[test]
    fn the_build_version_is_not_the_bare_workspace_version() {
        assert_ne!(build_version(), env!("CARGO_PKG_VERSION"));
        assert!(build_version().starts_with(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn a_prepared_gen_is_taken_only_for_the_recorded_current_hash() {
        let root = std::env::temp_dir().join(format!("acnh-prepared-gen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (out, game) = (root.join("out"), root.join("game"));
        let module = game.join("gen/main");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("game_source.txt"), format!("{}\n", game.display())).unwrap();
        std::fs::write(module.join("profile.txt"), "none\n").unwrap();
        std::fs::write(module.join("table.cpp"), "").unwrap();
        std::fs::write(game.join("gen/.recomp-hash"), "abc\n").unwrap();
        assert_eq!(
            prepared_gen(&out, "main", "none", "abc"),
            Some(module.clone())
        );
        assert_eq!(prepared_gen(&out, "main", "none", "other"), None);
        assert_eq!(prepared_gen(&out, "main", "--hooks x", "abc"), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
