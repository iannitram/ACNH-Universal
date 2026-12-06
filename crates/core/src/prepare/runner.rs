//! The runner of a prepare: `ScriptRunner`, the real `ProcessRunner` and the pre-flight checks.

use super::*;
use crate::fsutil::GitTree;

/// Runs the script of a stage. `Err` holds the log lines of a failed run; a line
/// `== <stage>` in them names the stage the script was in (`Stage::from_line`).
pub trait ScriptRunner {
    /// Run the script command `args` for `stage`, and come back when that stage of it is over.
    /// `run_script` calls it for the delivery scripts (`build_ios.sh`, `package_*.sh`,
    /// `build_android.sh`) and `bundle_mods_optional` for `bundle_mods.sh`.
    fn run(&mut self, stage: Stage, args: &[String]) -> std::result::Result<(), Vec<String>>;

    /// The Rust tools stage. The default runs it (`rust_tools`).
    fn tools(&mut self, req: &Request) -> Result<()> {
        rust_tools(req, &self.root())
    }

    /// The Rust game stage. The default runs it (`rust_game`).
    fn game(&mut self, req: &Request) -> Result<()> {
        for warning in rust_game(req, &self.root())? {
            self.warn(&warning);
        }
        Ok(())
    }

    /// A warning a stage wants shown: the build goes on. The default drops it; the process
    /// runner keeps it for `prepare_with_warnings`.
    fn warn(&mut self, _message: &str) {}

    /// The Rust version stage. The default runs it (`rust_version`).
    fn version(&mut self, req: &Request) -> Result<()> {
        rust_version(req, &self.root())
    }

    /// The Rust recompile stage. The default runs it (`rust_recompile`).
    fn recompile(&mut self, req: &Request) -> Result<()> {
        for warning in rust_recompile(req, &self.root(), 0)? {
            self.warn(&warning);
        }
        Ok(())
    }

    /// Wait for any first-pass setup child before shaders inspect its output.
    fn before_shaders(&mut self) -> std::result::Result<(), Vec<String>> {
        Ok(())
    }

    /// The Rust part of the shaders stage. The default runs it (`rust_shaders`); a test runner
    /// may stand in for it, as no translator is installed on a test machine.
    fn shaders(&mut self, req: &Request) -> Result<()> {
        rust_shaders(req, &self.root())
    }

    /// Whether the tools the Tools stage leaves under the source folder are all there and
    /// current. A test runner has no tools to look for, so the default says yes; the process
    /// runner looks (`tools_current`).
    fn tools_current(&self) -> bool {
        true
    }

    /// The Rust fonts stage. The default runs it (`rust_fonts`).
    fn fonts(&mut self, req: &Request) -> Result<()> {
        for warning in rust_fonts(req)? {
            self.warn(&warning);
        }
        Ok(())
    }

    /// The Rust build stage. The default runs it (`rust_build`).
    fn build(&mut self, req: &Request) -> Result<()> {
        rust_build(req, &self.root(), 0)
    }

    /// The source folder the tools are built under (what `set_root` last gave). The default
    /// is the checkout this was built from.
    fn root(&self) -> PathBuf {
        repo_root()
    }

    /// No stage is left to ask for: wait for what `run` left running. A runner whose `run`
    /// leaves nothing running has nothing to do.
    fn finish(&mut self) -> std::result::Result<(), Vec<String>> {
        Ok(())
    }

    /// The source folder the script runs in (`prepare` sets it before the first stage). A
    /// runner that starts the script itself uses it; a test runner may record it. The
    /// default does nothing.
    fn set_root(&mut self, _root: &Path) {}

    /// Assemble the Mac's contained app from `build` in `install` (1.22b): the app's path. A
    /// test runner stands in for the machine's tools.
    fn assemble(&mut self, build: &Path, install: &Path) -> Result<PathBuf> {
        assemble(Os::Mac, build, install)
    }

    /// Run `program` with `args` and say whether it succeeded and what it wrote to standard
    /// error; `None` when it cannot be started. The pre-flight asks it only to tell a folder
    /// that is not a git repository from a git that failed.
    fn probe_stderr(&mut self, program: &str, args: &[&str]) -> Option<(bool, String)> {
        let output = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .output()
            .ok()?;
        Some((
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ))
    }

    /// Run `program` with `args` for its output, as the pre-flight checks of the `ios` target
    /// do (`xcrun`, `cargo`, `rustup`): `Some(stdout)` when it ran and succeeded, else `None`.
    /// A test runner stands in for the machine's tools.
    fn probe(&mut self, program: &str, args: &[&str]) -> Option<String> {
        let output = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// `path` made absolute against the working folder (it need not exist).
pub(super) fn absolute(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path)
        .map_err(|e| Error::Io(format!("cannot make {} absolute: {e}", path.display())))
}

/// The folders a Finder-launched app's minimal `PATH` misses: cargo's, then Homebrew's.
pub(super) fn tool_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(cargo_home) = std::env::var_os("CARGO_HOME").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(cargo_home).join("bin"));
    }
    dirs.push(home.join(".cargo/bin"));
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    dirs
}

/// `program` as `runner.probe` finds it: on the `PATH`, else in one of `tool_dirs`. The
/// output, and the folder when it was not on the `PATH`.
pub(super) fn probe_tool(
    runner: &mut dyn ScriptRunner,
    home: &Path,
    program: &str,
    args: &[&str],
) -> Option<(String, Option<PathBuf>)> {
    if let Some(output) = runner.probe(program, args) {
        return Some((output, None));
    }
    tool_dirs(home).into_iter().find_map(|dir| {
        let found = dir.join(program);
        runner
            .probe(&found.display().to_string(), args)
            .map(|output| (output, Some(dir)))
    })
}

/// The folder `cargo` is in when the `PATH` does not have it (to put first on the `PATH` of
/// the build script, which calls cargo).
pub(super) fn cargo_dir(runner: &mut dyn ScriptRunner, home: &Path) -> Option<PathBuf> {
    probe_tool(runner, home, "cargo", &["--version"]).and_then(|(_, dir)| dir)
}

/// The checks before a prepare starts, which stop it before its first stage. Every target:
/// a prepared folder outside any git work tree (`check_outside_git`, SPEC M14), whichever way
/// the folder was chosen (`build --out`, the default `prepared/` folder, the app's or the
/// hub's request), since every prepare comes through here. The `mac` target also checks the
/// delivery folder (`check_delivery`); `android` its delivery folder; `ios` the delivery folder
/// and Xcode's `iphoneos` SDK (the command-line tools alone do not have it), `cargo` and the
/// `aarch64-apple-ios` Rust target. `Error::Build` naming what is missing; the tools are found
/// with `runner.probe`. The work-tree check runs last for the Apple and Android targets, so a
/// missing delivery folder or tool is named first, as before.
pub fn preflight(req: &Request, runner: &mut dyn ScriptRunner, home: &Path) -> Result<()> {
    if !matches!(req.target, Os::Ios | Os::Mac | Os::Android) {
        return check_outside_git(req, runner, home);
    }
    let delivery = req.delivery.as_deref().ok_or_else(|| {
        Error::Env("the delivery folder is not set (the `dropbox` key in launcher.ini)".into())
    })?;
    if req.target == Os::Android {
        check_android_delivery(delivery, home)?;
    } else {
        check_delivery(delivery, home)?;
    }
    if req.target == Os::Ios {
        check_ios_tools(runner, home)?;
    }
    check_outside_git(req, runner, home)
}

/// The iPhone build's tools: Xcode's SDK, `cargo` and the Rust target.
pub(super) fn check_ios_tools(runner: &mut dyn ScriptRunner, home: &Path) -> Result<()> {
    let sdk = runner.probe("xcrun", &["--sdk", "iphoneos", "--show-sdk-path"]);
    if !sdk.is_some_and(|path| !path.trim().is_empty()) {
        return Err(Error::Build(
            "building for iPhone and iPad needs Xcode with its iphoneos SDK (the command-line \
             tools alone do not have it): install Xcode from the App Store, open it once, then \
             run `sudo xcode-select -s /Applications/Xcode.app`"
                .to_owned(),
        ));
    }
    if probe_tool(runner, home, "cargo", &["--version"]).is_none() {
        return Err(Error::Build(
            "building for iPhone and iPad needs cargo: install Rust from rustup.rs".to_owned(),
        ));
    }
    let targets = probe_tool(runner, home, "rustup", &["target", "list", "--installed"]);
    if !targets.is_some_and(|(list, _)| list.lines().any(|line| line.trim() == "aarch64-apple-ios"))
    {
        return Err(Error::Build(
            "the Rust target for iPhone and iPad is not installed: run \
             `rustup target add aarch64-apple-ios`"
                .to_owned(),
        ));
    }
    Ok(())
}

/// Stop unless the prepared folder is outside every git work tree: for every target it holds
/// the recompiled game (`gen/`, the linked RomFS, `analysis/`), which SPEC M14 keeps out of
/// every repository. A git that cannot answer stops the prepare too (it fails closed).
pub(super) fn check_outside_git(
    req: &Request,
    runner: &mut dyn ScriptRunner,
    home: &Path,
) -> Result<()> {
    // A relative `out` is taken from the working folder.
    let out = absolute(&req.out)?;
    let existing = crate::fsutil::nearest_existing_dir(&out);
    let mut ask = |args: &[&str]| match runner.probe("git", args) {
        Some(answer) => Some((true, answer, String::new())),
        None => runner
            .probe_stderr("git", args)
            .filter(|(ok, _)| !ok)
            .map(|(ok, error)| (ok, String::new(), error)),
    };
    match crate::fsutil::git_in_work_tree(existing, &mut ask) {
        GitTree::Inside => Err(Error::Build(format!(
            "the prepared folder {} is inside a git work tree: the builds hold the \
             recompiled game and must not be made there. Use a folder outside it.",
            redact(&out.display().to_string(), home)
        ))),
        GitTree::Outside => Ok(()),
        GitTree::Unknown(_) => Err(Error::Build(format!(
            "cannot tell whether {} is inside a git work tree (is git installed?): the \
             builds hold the recompiled game and must not be made in one",
            redact(&out.display().to_string(), home)
        ))),
    }
}

/// The real runner: a command as a child process in the source folder, run to its end. A
/// failed run's log holds what it wrote to standard output, then to standard error.
pub struct ProcessRunner {
    root: PathBuf,
    jobs: u32,
    warnings: Vec<String>,
}

impl ProcessRunner {
    /// A runner for commands in `root` (the source folder). `jobs` above 0 is passed on as
    /// `JOBS`.
    pub fn new(root: PathBuf, jobs: u32) -> ProcessRunner {
        ProcessRunner {
            root,
            jobs,
            warnings: Vec::new(),
        }
    }

    /// The warnings the stages raised so far, in order; the runner forgets them.
    pub fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }
}

impl ScriptRunner for ProcessRunner {
    fn warn(&mut self, message: &str) {
        self.warnings.push(message.to_owned());
    }

    fn run(&mut self, _stage: Stage, args: &[String]) -> std::result::Result<(), Vec<String>> {
        let Some((first, rest)) = args.split_first() else {
            return Err(vec!["no command".to_owned()]);
        };
        // A `.sh` is not a program Windows can start, and `env` is a Unix tool: there the
        // script runs under bash with the assignments as its environment.
        #[cfg(target_os = "windows")]
        let (program, rest, envs) = windows_script_command(first, rest);
        #[cfg(not(target_os = "windows"))]
        let (program, rest, envs): (&str, &[String], Vec<(String, String)>) =
            (first.as_str(), rest, Vec::new());
        // No input. `FORCE` does not pass: it redoes work that is there.
        #[cfg(target_os = "windows")]
        let (mut command, executable) = if program.ends_with(".sh") {
            let bash = resolve_git_bash().map_err(|msg| vec![msg])?;
            let executable = bash.display().to_string();
            let mut command = Command::new(&bash);
            command.arg(&program).args(&rest);
            (command, executable)
        } else {
            let mut command = Command::new(&program);
            command.args(&rest);
            (command, program.clone())
        };
        #[cfg(not(target_os = "windows"))]
        let (mut command, executable) = {
            let mut command = Command::new(program);
            command.args(rest);
            (command, program.to_owned())
        };
        for (name, value) in envs {
            command.env(name, value);
        }
        command
            .current_dir(&self.root)
            .env_remove("FORCE")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if self.jobs > 0 {
            command.env("JOBS", self.jobs.to_string());
        }
        let mut child = command
            .spawn()
            .map_err(|e| vec![format!("cannot run {executable}: {e}")])?;
        // Standard error is read on its own thread, so a command that fills it never blocks.
        let stderr = child.stderr.take().map(|pipe| {
            let mut pipe = BufReader::new(pipe);
            std::thread::spawn(move || {
                std::iter::from_fn(|| next_line(&mut pipe)).collect::<Vec<String>>()
            })
        });
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(vec![format!("cannot read the output of {program}")]);
        };
        let mut stdout = BufReader::new(stdout);
        let mut log: Vec<String> = std::iter::from_fn(|| next_line(&mut stdout)).collect();
        let status = child.wait();
        if let Some(stderr) = stderr {
            log.extend(stderr.join().unwrap_or_default());
        }
        match status {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => {
                if log.is_empty() {
                    log.push(format!("{}: {status}", args.join(" ")));
                }
                Err(log)
            }
            Err(e) => {
                log.push(format!("cannot wait for {}: {e}", args.join(" ")));
                Err(log)
            }
        }
    }

    fn recompile(&mut self, req: &Request) -> Result<()> {
        for warning in rust_recompile(req, &self.root, self.jobs)? {
            self.warn(&warning);
        }
        Ok(())
    }

    fn build(&mut self, req: &Request) -> Result<()> {
        rust_build(req, &self.root, self.jobs)
    }

    fn tools_current(&self) -> bool {
        tools_current(&self.root)
    }

    fn root(&self) -> PathBuf {
        self.root.clone()
    }

    fn set_root(&mut self, root: &Path) {
        self.root = root.to_owned();
    }
}

/// On Windows, `env NAME=value tools/x.sh args` becomes the script and its arguments with
/// `NAME` in the environment, so `run` can start the `.sh` through bash.
#[cfg(target_os = "windows")]
fn windows_script_command(
    program: &str,
    rest: &[String],
) -> (String, Vec<String>, Vec<(String, String)>) {
    let mut envs = Vec::new();
    let mut rest = rest;
    let mut program = program.to_owned();
    if program == "env" {
        while let Some((first, tail)) = rest.split_first() {
            let Some((name, value)) = first.split_once('=') else {
                break;
            };
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                break;
            }
            envs.push((name.to_owned(), value.to_owned()));
            rest = tail;
        }
        if let Some((next, tail)) = rest.split_first() {
            program = next.clone();
            rest = tail;
        }
    }
    (program, rest.to_vec(), envs)
}

/// The next line of `pipe` without its line end, bytes that are not UTF-8 replaced; `None`
/// at its end.
pub(super) fn next_line(pipe: &mut impl BufRead) -> Option<String> {
    let mut bytes = Vec::new();
    match pipe.read_until(b'\n', &mut bytes) {
        Ok(read) if read > 0 => Some(
            String::from_utf8_lossy(&bytes)
                .trim_end_matches(['\n', '\r'])
                .to_owned(),
        ),
        _ => None,
    }
}

#[cfg(any(target_os = "windows", test))]
const GIT_BASH_NOT_FOUND: &str =
    "Git Bash was not found (set ACNH_BASH to its bash.exe); WSL's bash cannot run the build scripts";

#[cfg(target_os = "windows")]
fn resolve_git_bash() -> std::result::Result<PathBuf, String> {
    let acnh_bash = std::env::var_os("ACNH_BASH").map(PathBuf::from);
    let path_entries: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let program_w6432 = std::env::var_os("ProgramW6432").map(PathBuf::from);
    let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
    select_git_bash(
        acnh_bash.as_deref(),
        &path_entries,
        program_w6432.as_deref(),
        program_files.as_deref(),
        |path| path.is_file(),
    )
}

/// Returns `true` if `path` is under Windows's `System32`, `SysWOW64`, `Sysnative`, or
/// `WindowsApps` directories, where WSL's `bash.exe` shim lives rather than Git Bash.
#[cfg(any(target_os = "windows", test))]
fn is_wsl_bash_dir(path: &Path) -> bool {
    path.components().any(|component| {
        let std::path::Component::Normal(part) = component else {
            return false;
        };
        part.to_str().is_some_and(|name| {
            name.eq_ignore_ascii_case("system32")
                || name.eq_ignore_ascii_case("syswow64")
                || name.eq_ignore_ascii_case("sysnative")
                || name.eq_ignore_ascii_case("windowsapps")
        })
    })
}

/// Picks the first usable Git Bash `bash.exe` from `ACNH_BASH`, `git.exe` on `PATH` (trying
/// `..\{bin,usr\bin}\bash.exe` and `..\..\{bin,usr\bin}\bash.exe` for `mingw64\bin`),
/// `%ProgramW6432%\Git\{bin,usr\bin}\bash.exe`, or `%ProgramFiles%\Git\{bin,usr\bin}\bash.exe`,
/// skipping any path under `System32`, `SysWOW64`, `Sysnative`, or `WindowsApps`.
///
/// If `ACNH_BASH` is set to a non-empty, non-WSL path that does not exist, fails immediately
/// instead of falling through.
#[cfg(any(target_os = "windows", test))]
fn select_git_bash(
    acnh_bash: Option<&Path>,
    path_entries: &[PathBuf],
    program_w6432: Option<&Path>,
    program_files: Option<&Path>,
    exists: impl Fn(&Path) -> bool,
) -> std::result::Result<PathBuf, String> {
    if let Some(bash) = acnh_bash.filter(|p| !p.as_os_str().is_empty()) {
        if !is_wsl_bash_dir(bash) {
            return if exists(bash) {
                Ok(bash.to_path_buf())
            } else {
                Err(format!(
                    "ACNH_BASH points to {}, which does not exist",
                    bash.display()
                ))
            };
        }
    }

    let mut candidates = Vec::new();
    for dir in path_entries.iter().filter(|p| !p.as_os_str().is_empty()) {
        if exists(&dir.join("git.exe")) {
            for root in [dir.parent(), dir.parent().and_then(Path::parent)]
                .into_iter()
                .flatten()
            {
                candidates.push(root.join("bin").join("bash.exe"));
                candidates.push(root.join("usr").join("bin").join("bash.exe"));
            }
        }
    }
    for pf in [program_w6432, program_files]
        .into_iter()
        .flatten()
        .filter(|p| !p.as_os_str().is_empty())
    {
        let git_dir = pf.join("Git");
        candidates.push(git_dir.join("bin").join("bash.exe"));
        candidates.push(git_dir.join("usr").join("bin").join("bash.exe"));
    }
    candidates
        .into_iter()
        .find(|candidate| !is_wsl_bash_dir(candidate) && exists(candidate))
        .ok_or_else(|| GIT_BASH_NOT_FOUND.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn has(paths: &[&Path]) -> impl Fn(&Path) -> bool {
        let set: HashSet<PathBuf> = paths.iter().map(|p| p.to_path_buf()).collect();
        move |path| set.contains(path)
    }

    #[test]
    fn select_git_bash_respects_priority_and_rejects_wsl_shims() {
        let acnh = PathBuf::from("/custom/bash.exe");
        let wsl_sys32 = PathBuf::from("/Windows/System32/bash.exe");
        let wsl_syswow64 = PathBuf::from("/Windows/SysWOW64/bash.exe");
        let wsl_sysnative = PathBuf::from("/Windows/Sysnative/bash.exe");
        let wsl_apps = PathBuf::from("/Users/u/AppData/Local/Microsoft/WindowsApps/bash.exe");
        let git_cmd = PathBuf::from("/PortableGit/cmd");
        let git_cmd_exe = git_cmd.join("git.exe");
        let git_bin = PathBuf::from("/PortableGit/bin");
        let git_bin_exe = git_bin.join("git.exe");
        let git_mingw_bin = PathBuf::from("/PortableGit/mingw64/bin");
        let git_mingw_exe = git_mingw_bin.join("git.exe");
        let git_bin_bash = PathBuf::from("/PortableGit/bin/bash.exe");
        let git_usr_bash = PathBuf::from("/PortableGit/usr/bin/bash.exe");
        let pw64 = PathBuf::from("/ProgramW6432");
        let pw64_bin_bash = pw64.join("Git").join("bin").join("bash.exe");
        let pw64_usr_bash = pw64.join("Git").join("usr").join("bin").join("bash.exe");
        let pf = PathBuf::from("/Program Files");
        let pf_bin_bash = pf.join("Git").join("bin").join("bash.exe");
        let pf_usr_bash = pf.join("Git").join("usr").join("bin").join("bash.exe");

        // 1. ACNH_BASH wins when valid; empty ACNH_BASH is ignored.
        assert_eq!(
            select_git_bash(
                Some(&acnh),
                std::slice::from_ref(&git_cmd),
                Some(&pw64),
                Some(&pf),
                has(&[&acnh, &git_cmd_exe, &git_bin_bash, &pf_bin_bash]),
            ),
            Ok(acnh.clone())
        );
        assert_eq!(
            select_git_bash(
                Some(Path::new("")),
                std::slice::from_ref(&git_cmd),
                None,
                Some(&pf),
                has(&[&git_cmd_exe, &git_bin_bash, &pf_bin_bash]),
            ),
            Ok(git_bin_bash.clone())
        );

        // 2. Non-existent ACNH_BASH fails immediately without falling through.
        let missing = PathBuf::from("/missing/bash.exe");
        assert_eq!(
            select_git_bash(
                Some(&missing),
                std::slice::from_ref(&git_cmd),
                Some(&pw64),
                Some(&pf),
                has(&[&git_cmd_exe, &git_bin_bash, &pw64_bin_bash, &pf_bin_bash]),
            ),
            Err("ACNH_BASH points to /missing/bash.exe, which does not exist".to_owned())
        );

        // 3. System32, SysWOW64, Sysnative, and WindowsApps are rejected even if passed via
        //    ACNH_BASH, falling through to git.exe on PATH (bin\bash.exe before usr\bin\bash.exe).
        for wsl in [&wsl_sys32, &wsl_syswow64, &wsl_sysnative, &wsl_apps] {
            assert_eq!(
                select_git_bash(
                    Some(wsl),
                    std::slice::from_ref(&git_cmd),
                    None,
                    Some(&pf),
                    has(&[wsl, &git_cmd_exe, &git_usr_bash, &pf_bin_bash]),
                ),
                Ok(git_usr_bash.clone())
            );
        }

        // 4. git.exe on PATH works across cmd\, bin\, and mingw64\bin\ layouts.
        assert_eq!(
            select_git_bash(
                None,
                std::slice::from_ref(&git_cmd),
                None,
                None,
                has(&[&git_cmd_exe, &git_bin_bash, &git_usr_bash]),
            ),
            Ok(git_bin_bash.clone())
        );
        assert_eq!(
            select_git_bash(
                None,
                std::slice::from_ref(&git_bin),
                None,
                None,
                has(&[&git_bin_exe, &git_usr_bash]),
            ),
            Ok(git_usr_bash.clone())
        );
        assert_eq!(
            select_git_bash(
                None,
                std::slice::from_ref(&git_mingw_bin),
                None,
                None,
                has(&[&git_mingw_exe, &git_bin_bash]),
            ),
            Ok(git_bin_bash)
        );

        // 5. Empty PATH entries are skipped (do not stat git.exe in cwd).
        assert_eq!(
            select_git_bash(
                None,
                &[PathBuf::from("")],
                None,
                Some(&pf),
                has(&[
                    &PathBuf::from("git.exe"),
                    &PathBuf::from("bin/bash.exe"),
                    &pf_bin_bash,
                ]),
            ),
            Ok(pf_bin_bash.clone())
        );

        // 6. Without git.exe on PATH, checks ProgramW6432 before ProgramFiles.
        assert_eq!(
            select_git_bash(
                None,
                &[git_cmd],
                Some(&pw64),
                Some(&pf),
                has(&[&pw64_usr_bash, &pf_bin_bash]),
            ),
            Ok(pw64_usr_bash)
        );
        assert_eq!(
            select_git_bash(
                None,
                &[],
                Some(&pw64),
                Some(&pf),
                has(&[&pw64_bin_bash, &pf_bin_bash]),
            ),
            Ok(pw64_bin_bash)
        );
        assert_eq!(
            select_git_bash(
                None,
                &[],
                None,
                Some(&pf),
                has(&[&pf_bin_bash, &pf_usr_bash]),
            ),
            Ok(pf_bin_bash)
        );

        // 7. Only WSL shims present -> GIT_BASH_NOT_FOUND.
        assert_eq!(
            select_git_bash(
                None,
                &[
                    PathBuf::from("/Windows/System32"),
                    PathBuf::from("/Windows/SysWOW64"),
                    PathBuf::from("/Windows/Sysnative"),
                    PathBuf::from("/Users/u/AppData/Local/Microsoft/WindowsApps"),
                ],
                None,
                None,
                has(&[
                    &wsl_sys32,
                    &wsl_syswow64,
                    &wsl_sysnative,
                    &wsl_apps,
                    &PathBuf::from("/Windows/System32/git.exe"),
                    &PathBuf::from("/Windows/SysWOW64/git.exe"),
                    &PathBuf::from("/Windows/Sysnative/git.exe"),
                ]),
            ),
            Err(GIT_BASH_NOT_FOUND.to_owned())
        );
    }
}
