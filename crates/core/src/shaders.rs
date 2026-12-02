//! Shader extraction (issue 1.29): the Rust replacement of the driver in
//! `tools/extract_shaders.py`. It finds one group per shader container in the game's RomFS,
//! extracts each container into its own folder, drops the groups that held no shader, and
//! adds the blocks embedded in `main` (`exefs`) and the variations only models carry
//! (`model`), so the SPIR-V harness sees the same tree and writes the same `summary.txt`.
//!
//! The Maxwell formats themselves (BNSH, FSHA, VFXB, BAHS, the sample pair) are read by the Rust
//! port in [`crate::maxwell::containers`]. The `exefs` and `model` helpers are still Python under
//! `tools/maxwell/`; this module is the stage driver, as upstream's script was, and calls them
//! with the same arguments and logs. Its per-container work is behind [`Tools`], so the grouping
//! and the cleanup can be tested without a game folder.

use crate::error::{Error, Result};
use crate::maxwell::containers;
use crate::prepare::{find_on_path, has_dotnet_10, repo_root};
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;

/// One container to extract: its group name (`shader_Park_UBER_All`, `system_GSys_...`) and
/// the file it comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub path: PathBuf,
}

/// What a run left: folders and `.code.bin` blocks under the output, and the groups that
/// failed with something other than "no shader container recognised".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub groups: usize,
    pub blocks: usize,
    pub failed: usize,
    /// What the run has to say, one line each; also written to `extract-summary.log` in the
    /// output, where a window with no console can read it.
    pub notes: Vec<String>,
}

/// Where the shader tools live: the repo root (also the output guard's repository) and the
/// Python interpreter the `exefs` and `model` helpers run with.
#[derive(Debug, Clone)]
pub struct Tools {
    pub root: PathBuf,
    pub python: String,
}

impl Default for Tools {
    fn default() -> Tools {
        Tools {
            root: repo_root(),
            python: if cfg!(windows) { "python" } else { "python3" }.to_owned(),
        }
    }
}

impl Tools {
    /// Tools rooted at `root` and run with `python`.
    pub fn new(root: PathBuf, python: String) -> Tools {
        Tools { root, python }
    }
}

/// The groups of `romfs` in upstream's order: `Shader/`, `Effect/`, everything under
/// `System/` (one group per file, named by its folder), `Swkbd/shader/*_Nx.arc.szs`,
/// `Layout/`, and, with `full`, `Model/`.
pub fn plan(romfs: &Path, full: bool) -> Result<Vec<Group>> {
    let mut groups = Vec::new();

    for path in files(&romfs.join("Shader"))? {
        groups.push(Group {
            name: format!("shader_{}", stem(&path)),
            path,
        });
    }
    for path in files(&romfs.join("Effect"))? {
        groups.push(Group {
            name: format!("effect_{}", stem(&path)),
            path,
        });
    }
    for (dir, names) in system_files(&romfs.join("System"))? {
        let folder = dir
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or_default()
            .to_owned();
        for path in names {
            groups.push(Group {
                name: format!("system_{folder}_{}", stem(&path)),
                path,
            });
        }
    }
    for path in files(&romfs.join("Swkbd").join("shader"))? {
        let wanted = path
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.ends_with("_Nx.arc.szs"));
        if wanted {
            groups.push(Group {
                name: format!("swkbd_{}", stem(&path)),
                path,
            });
        }
    }
    for path in files(&romfs.join("Layout"))? {
        groups.push(Group {
            name: format!("layout_{}", stem(&path)),
            path,
        });
    }
    if full {
        for path in files(&romfs.join("Model"))? {
            groups.push(Group {
                name: format!("model_{}", stem(&path)),
                path,
            });
        }
    }
    Ok(groups)
}

/// Extract every group of `romfs` into `out` (the `shaders_extracted` folder), then the
/// blocks in `main` (`exefs`) and the variations only models carry (`model`).
pub fn extract(romfs: &Path, main: &Path, out: &Path, jobs: u32, full: bool) -> Result<Summary> {
    extract_with(&Tools::default(), romfs, main, out, jobs, full)
}

/// [`extract`] with the container tools given (`root` and `python`).
pub fn extract_with(
    tools: &Tools,
    romfs: &Path,
    main: &Path,
    out: &Path,
    jobs: u32,
    full: bool,
) -> Result<Summary> {
    if !romfs.is_dir() {
        return Err(Error::BadGameFolder(format!(
            "no {}: import the game first",
            romfs.display()
        )));
    }
    // The `exefs` and `model` helpers still live under `tools/maxwell/`. Without them (a
    // binary installed away from its checkout) those groups would fail and the stage would
    // carry on with an empty tree: refuse with a plain message instead.
    for script in [
        "tools/maxwell/containers.py",
        "tools/maxwell/exefs_shaders.py",
        "tools/maxwell/model_shaders.py",
    ] {
        let path = tools.root.join(script);
        if !path.is_file() {
            return Err(Error::Io(format!(
                "missing {}: the shaders stage needs a checkout of the repository",
                path.display()
            )));
        }
    }
    fs::create_dir_all(out)?;

    let groups = plan(romfs, full)?;
    let container_workers = workers(jobs, groups.len());
    let next = AtomicUsize::new(0);
    let collected = Mutex::new(Vec::new());

    thread::scope(|scope| {
        for _ in 0..container_workers {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(group) = groups.get(index) else {
                    break;
                };
                let result = run_container(tools, group, out);
                collected
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push((index, group.name.clone(), result));
            });
        }
    });

    let mut results = collected
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    results.sort_by_key(|(index, _, _)| *index);

    let mut failed = 0;
    let mut notes = Vec::new();
    for (_, name, result) in results {
        match result {
            Ok(true) => {}
            Ok(false) => {
                if !log_has(
                    &out.join(format!("{name}.log")),
                    "no shader container recognised",
                ) {
                    report(&name, out, &mut failed, &mut notes);
                }
            }
            Err(error) => {
                failed += 1;
                notes.push(format!("FAIL {name}: {error}"));
            }
        }
    }

    cleanup(out)?;

    let exefs = out.join("exefs");
    let exefs_log = out.join("exefs.log");
    let exefs_args = [main.as_os_str(), OsStr::new("--extract"), exefs.as_os_str()];
    match run_script(
        tools,
        "tools/maxwell/exefs_shaders.py",
        &exefs_args,
        &exefs_log,
    ) {
        Ok(true) => {}
        Ok(false) => report("exefs", out, &mut failed, &mut notes),
        Err(error) => {
            failed += 1;
            notes.push(format!("FAIL exefs: {error}"));
        }
    }

    let model_log = out.join("model.log");
    let models = romfs.join("Model");
    let model_workers = workers(jobs, usize::MAX / 2).to_string();
    let model_args = [
        models.as_os_str(),
        out.as_os_str(),
        OsStr::new("--jobs"),
        OsStr::new(model_workers.as_str()),
    ];
    match run_script(
        tools,
        "tools/maxwell/model_shaders.py",
        &model_args,
        &model_log,
    ) {
        Ok(true) => {}
        Ok(false) => report("model", out, &mut failed, &mut notes),
        Err(error) => {
            failed += 1;
            notes.push(format!("FAIL model: {error}"));
        }
    }

    let groups = count_dirs(out)?;
    let blocks = count_blocks(out)?;
    notes.push(format!("groups: {groups}  blocks: {blocks}"));
    let mut text = notes.join("\n");
    text.push('\n');
    fs::write(out.join("extract-summary.log"), text)?;
    Ok(Summary {
        groups,
        blocks,
        failed,
        notes,
    })
}

/// Remove the groups that held no shader (an empty folder, or one with only `manifest.tsv`)
/// and the logs of groups that left no folder, as upstream's script does.
pub fn cleanup(out: &Path) -> Result<()> {
    if !out.is_dir() {
        return Ok(());
    }

    let mut dirs = Vec::new();
    let mut logs = Vec::new();
    for entry in fs::read_dir(out)? {
        let path = entry?.path();
        if path.is_dir() {
            dirs.push(path);
        } else if path.extension() == Some(OsStr::new("log")) {
            logs.push(path);
        }
    }

    for dir in dirs {
        let mut only_manifest = true;
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.file_name() != Some(OsStr::new("manifest.tsv")) {
                only_manifest = false;
                break;
            }
        }
        if only_manifest {
            fs::remove_dir_all(&dir)?;
        }
    }

    for log in logs {
        if !log.with_extension("").is_dir() {
            fs::remove_file(log)?;
        }
    }
    Ok(())
}

/// Operations used by the shader stage, injectable for tests.
pub trait Runner {
    /// Extract the shader containers.
    fn extract(
        &mut self,
        root: &Path,
        romfs: &Path,
        main: &Path,
        out: &Path,
        jobs: u32,
    ) -> Result<()>;
    /// Find a program on the runner's PATH.
    fn find_program(&self, name: &str) -> Option<PathBuf>;
    /// Whether this dotnet has a 10.x SDK.
    fn has_dotnet_10(&mut self, dotnet: &Path) -> bool;
    /// Run the harness, writing its output to the stage log.
    fn run(&mut self, args: &[String], out: &Path) -> Result<()>;
}

/// Runner using the local tools and processes.
pub struct ProcessRunner;

impl Runner for ProcessRunner {
    fn extract(
        &mut self,
        root: &Path,
        romfs: &Path,
        main: &Path,
        out: &Path,
        jobs: u32,
    ) -> Result<()> {
        let tools = Tools::new(root.to_owned(), Tools::default().python);
        let summary = extract_with(&tools, romfs, main, out, jobs, false)?;
        // A run with failures must not stand as the current result: the error keeps the
        // stage's record unwritten, so the next run extracts again.
        if summary.failed > 0 {
            return Err(Error::Build(format!(
                "{} shader group(s) failed to extract (see the FAIL lines and logs/spirv.log)",
                summary.failed
            )));
        }
        Ok(())
    }
    fn find_program(&self, name: &str) -> Option<PathBuf> {
        find_on_path(name)
    }
    fn has_dotnet_10(&mut self, dotnet: &Path) -> bool {
        has_dotnet_10(dotnet)
    }
    fn run(&mut self, args: &[String], out: &Path) -> Result<()> {
        let logs = out.join("logs");
        fs::create_dir_all(&logs)?;
        let log_path = logs.join("spirv.log");
        let (program, args) = args
            .split_first()
            .ok_or_else(|| Error::Build("the shader translator command is missing".into()))?;
        // Tiered compilation off: on macOS 27 the .NET 10 runtime segfaulted a few hundred shaders
        // into the batch in two of its tiering paths, JIT_Patchpoint (on-stack replacement) and
        // JIT_ClassProfile32 (PGO instrumentation). With it off each method is compiled once,
        // fully optimized, and neither path runs. W^X off as well: with it on, the runtime then
        // segfaulted in the garbage collector's allocation wait (2026-11-23, the SpeedFix prepare);
        // with both off the batch ran to the end.
        // One retry only: that crash is a fork/unwind race in the runtime, not a bad shader, and
        // the same batch passed when run again straight after (#537).
        let mut tries = 0;
        let mut previous: Option<std::process::ExitStatus> = None;
        let status = loop {
            tries += 1;
            let mut log = fs::File::create(&log_path)?;
            if let Some(previous) = previous {
                writeln!(
                    log,
                    "retrying after {previous} (one retry for a crash of the .NET runtime, #537)"
                )?;
            }
            let stderr = log.try_clone()?;
            let status = Command::new(program)
                .args(args)
                .env("DOTNET_TieredCompilation", "0")
                .env("DOTNET_EnableWriteXorExecute", "0")
                .stdout(Stdio::from(log))
                .stderr(Stdio::from(stderr))
                .status()
                .map_err(|error| Error::Io(format!("cannot run the shader translator: {error}")))?;
            if !retry_after(&status, tries) {
                break status;
            }
            previous = Some(status);
        };
        if !status.success() {
            return Err(Error::Build(format!(
                "the shader translator failed ({status}; log: {})",
                log_path.display()
            )));
        }
        Ok(())
    }
}

/// Whether to run the shader translator again: once, and only when it died on a signal.
fn retry_after(status: &std::process::ExitStatus, tries_so_far: u32) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        tries_so_far == 1 && status.signal().is_some()
    }
    #[cfg(not(unix))]
    {
        let _ = (status, tries_so_far);
        false
    }
}

/// Extract and translate the shaders with the harness built by the tools stage.
pub fn stage_with(
    runner: &mut impl Runner,
    root: &Path,
    romfs: &Path,
    main: &Path,
    out: &Path,
    jobs: u32,
) -> Result<()> {
    let summary = out.join("spirv/summary.txt");
    match fs::remove_file(&summary) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    runner.extract(root, romfs, main, &out.join("shaders_extracted"), jobs)?;
    let private = root
        .join("private/third_party/dotnet")
        .join(if cfg!(windows) {
            "dotnet.exe"
        } else {
            "dotnet"
        });
    let mut candidates = Vec::new();
    if let Some(dotnet) = runner.find_program("dotnet") {
        candidates.push(dotnet);
    }
    if private.is_file() {
        candidates.push(private);
    }
    let dotnet = candidates
        .into_iter()
        .find(|path| runner.has_dotnet_10(path))
        .ok_or_else(|| Error::Build(".NET 10 SDK is missing; run the tools stage".into()))?;
    let harness = [
        root.join("private/build/spirv_harness/bin/Release/net10.0/spirv_harness.dll"),
        root.join("private/build/spirv_harness/out/spirv_harness.dll"),
    ]
    .into_iter()
    .find(|path| path.is_file())
    .ok_or_else(|| Error::Build("spirv_harness.dll is missing; run the tools stage".into()))?;
    let argument = |path: &Path| {
        path.to_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::Build("the shader stage requires Unicode file paths".into()))
    };
    let mut args = vec![
        argument(&dotnet)?,
        argument(&harness)?,
        "--batch".into(),
        argument(&out.join("shaders_extracted"))?,
        "--out".into(),
        argument(&out.join("spirv"))?,
        "--jobs".into(),
        workers(jobs, usize::MAX / 2).to_string(),
    ];
    if let Some(val) = runner.find_program("spirv-val") {
        args.extend(["--spirv-val".into(), argument(&val)?]);
    } else {
        args.push("--no-val".into());
    }
    if let Err(error) = runner.run(&args, out) {
        let _ = fs::remove_file(&summary);
        return Err(error);
    }
    let blocks = fs::read_to_string(&summary).ok().and_then(|text| {
        let mut fields = text.lines().next()?.split_whitespace();
        (fields.next()? == "blocks").then_some(())?;
        fields.next()?.parse::<usize>().ok()
    });
    if blocks.is_some_and(|count| count > 0) {
        return Ok(());
    }
    if summary.is_file() {
        fs::remove_file(&summary)?;
    }
    let message = match blocks {
        Some(0) => "no shader was extracted: the build would draw nothing (see logs/spirv.log)",
        _ => "the shader translator wrote no valid summary (see logs/spirv.log)",
    };
    Err(Error::Build(message.into()))
}

fn run_container(tools: &Tools, group: &Group, out: &Path) -> Result<bool> {
    let log_path = out.join(format!("{}.log", group.name));
    let mut log = fs::File::create(&log_path)?;
    let name = group
        .path
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_default();
    let outdir = out.join(&group.name);
    let result = crate::sarc::read(&group.path)
        .and_then(|data| containers::extract_in(&tools.root, &data, name, &outdir, true));
    match result {
        Ok(files) => {
            writeln!(log, "extracted {files} files to {}", outdir.display())?;
            Ok(true)
        }
        Err(error) => {
            writeln!(log, "{error}")?;
            Ok(false)
        }
    }
}

fn run_script(tools: &Tools, script: &str, args: &[&OsStr], log_path: &Path) -> Result<bool> {
    let log = fs::File::create(log_path)?;
    let stderr = log.try_clone().ok();
    let mut command = Command::new(&tools.python);
    command
        .arg(tools.root.join(script))
        .args(args)
        .stdout(Stdio::from(log));
    if let Some(stderr) = stderr {
        command.stderr(Stdio::from(stderr));
    }
    let status = command
        .status()
        .map_err(|error| Error::Io(format!("cannot run {}: {error}", tools.python)))?;
    Ok(status.success())
}

fn report(name: &str, out: &Path, failed: &mut usize, notes: &mut Vec<String>) {
    *failed += 1;
    notes.push(format!("FAIL {name}"));
    if *failed > 3 {
        return;
    }
    let Ok(text) = fs::read_to_string(out.join(format!("{name}.log"))) else {
        return;
    };
    let text = text.trim();
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(6);
    for line in &lines[start..] {
        notes.push(format!("    {line}"));
    }
}

fn log_has(path: &Path, needle: &str) -> bool {
    fs::read_to_string(path)
        .map(|text| text.contains(needle))
        .unwrap_or(false)
}

fn workers(jobs: u32, groups: usize) -> usize {
    let wanted = if jobs > 0 {
        jobs as usize
    } else {
        thread::available_parallelism()
            .map(|count| count.get() / 2)
            .unwrap_or(1)
            .max(1)
    };
    wanted.max(1).min(groups.max(1))
}

fn count_dirs(out: &Path) -> Result<usize> {
    let mut count = 0;
    for entry in fs::read_dir(out)? {
        if entry?.path().is_dir() {
            count += 1;
        }
    }
    Ok(count)
}

fn count_blocks(dir: &Path) -> Result<usize> {
    let mut count = 0;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            count += count_blocks(&path)?;
        } else if let Some(name) = path.file_name().and_then(OsStr::to_str) {
            if name.ends_with(".code.bin") || (name.starts_with("code_") && name.ends_with(".bin"))
            {
                count += 1;
            }
        }
    }
    Ok(count)
}

fn files(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        paths.push(entry?.path());
    }
    paths.sort();
    Ok(paths)
}

fn system_files(dir: &Path) -> Result<Vec<(PathBuf, Vec<PathBuf>)>> {
    let mut dirs = Vec::new();
    collect_system(dir, &mut dirs)?;
    dirs.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(dirs)
}

fn collect_system(dir: &Path, out: &mut Vec<(PathBuf, Vec<PathBuf>)>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_system(&path, out)?;
        } else {
            names.push(path);
        }
    }
    names.sort();
    out.push((dir.to_path_buf(), names));
    Ok(())
}

fn stem(path: &Path) -> String {
    path.file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .split('.')
        .next()
        .unwrap_or_default()
        .to_owned()
}

#[cfg(all(test, unix))]
mod retry_tests {
    use super::retry_after;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    #[test]
    fn signal_on_the_first_try_retries() {
        assert!(retry_after(&ExitStatus::from_raw(11), 1));
    }

    #[test]
    fn signal_on_the_second_try_does_not_retry() {
        assert!(!retry_after(&ExitStatus::from_raw(11), 2));
    }

    #[test]
    fn normal_failure_on_the_first_try_does_not_retry() {
        assert!(!retry_after(&ExitStatus::from_raw(1 << 8), 1));
    }

    #[test]
    fn success_does_not_retry() {
        assert!(!retry_after(&ExitStatus::from_raw(0), 1));
    }
}
