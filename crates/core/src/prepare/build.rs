//! The build stage: the runtime player, with the recompiled code in it.

use super::media::ensure_linux_media;
use super::*;

/// The folders, and the top-level files, the player is built from. `crates/` holds the
/// runtime crate and everything it depends on in the workspace; `prepare/` holds the C++
/// player and the game library's build; `third_party/` holds the libraries they link.
/// `assets/` holds the Windows player's icon, resource script and manifest.
const PLAYER_DIRS: [&str; 6] = [
    "runtime",
    "crates",
    "games",
    "prepare",
    "third_party",
    "assets",
];
const PLAYER_FILES: [&str; 3] = ["CMakeLists.txt", "Cargo.toml", "Cargo.lock"];

/// A build folder or a private folder: no input of the player, and slow to walk.
fn is_build_folder(name: &str) -> bool {
    // `relative-prepared-*`: the relative-out test in `tests/prepare_runner_ios.rs` makes and
    // removes one under `crates/core/` while other tests walk `crates/`.
    matches!(name, "target" | "private" | ".git")
        || name.starts_with("build")
        || name.starts_with("relative-prepared")
}

/// `player_hash` for an in-memory list of `(path, bytes)`: the same style as `recomp_hash_with`
/// and `crates/core/build.rs`. Paths are repo-relative with `/` separators, the bytes have
/// `\r` dropped (so CRLF and LF checkouts hash the same), the files are hashed in sorted path
/// order, and the target's key is part of the hash.
pub fn player_hash_with(files: impl IntoIterator<Item = (String, Vec<u8>)>, target: Os) -> String {
    let mut files: Vec<(String, Vec<u8>)> = files
        .into_iter()
        .map(|(path, bytes)| (path.replace('\\', "/"), bytes))
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = Sha256::new();
    hasher.update(b"player:");
    hasher.update(target.key().as_bytes());
    hasher.update(b"\0");
    for (path, bytes) in files {
        hasher.update(path.as_bytes());
        hasher.update(b"\0");
        let text: Vec<u8> = bytes.into_iter().filter(|b| *b != b'\r').collect();
        hasher.update(&text);
        hasher.update(b"\0");
    }
    format!("{:x}", hasher.finalize())
}

/// The hash of the player's inputs under `root` (the checkout Prepare builds from).
pub fn player_hash(root: &Path, target: Os) -> Result<String> {
    let mut files = Vec::new();
    for dir in PLAYER_DIRS {
        collect_player_files(&root.join(dir), root, &mut files)?;
    }
    let cmake = root.join("cmake");
    if cmake.is_dir() {
        collect_player_files(&cmake, root, &mut files)?;
    }
    for file in PLAYER_FILES {
        let path = root.join(file);
        if path.is_file() {
            push_player_file(&path, root, &mut files)?;
        }
    }
    Ok(player_hash_with(files, target))
}

fn push_player_file(path: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) -> Result<()> {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let relative = relative.to_string_lossy().replace('\\', "/");
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        // Deleted between the folder listing and the read (an editor saving, a test cleaning up).
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    out.push((relative, bytes));
    Ok(())
}

/// Walk `dir` for the player's files, skipping build outputs, `private/`, `.git/` and
/// symlinks (which are not followed).
fn collect_player_files(dir: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) -> Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            if is_build_folder(&name) {
                continue;
            }
            collect_player_files(&entry.path(), root, out)?;
        } else if file_type.is_file() {
            if name == ".DS_Store" {
                continue; // Finder rewrites it: no input, and it would rebuild the player
            }
            push_player_file(&entry.path(), root, out)?;
        }
    }
    Ok(())
}

pub(super) fn find_build_tool(root: &Path, name: &str) -> PathBuf {
    for dir in build_tool_dirs(root) {
        let fetched = dir.join(executable(Os::current(), name));
        if fetched.is_file() {
            return fetched;
        }
    }
    if let Some(on_path) = find_on_path(name) {
        return on_path;
    }
    for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let candidate = Path::new(dir).join(name);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(name)
}

pub(super) fn brew_prefix() -> String {
    let brew = find_on_path("brew").or_else(|| {
        ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"]
            .into_iter()
            .map(PathBuf::from)
            .find(|p| p.is_file())
    });
    brew.and_then(|exe| {
        Command::new(exe)
            .arg("--prefix")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    })
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| "/opt/homebrew".to_owned())
}

/// Builds `libacnh_runtime` (release, host target) into `<out>/runtime-target` and returns the
/// static library and the folder holding the `acnh_runtime.h` cbindgen generated for it.
pub(super) fn build_runtime(
    req: &Request,
    root: &Path,
    env: &[(String, String)],
    logs: &Path,
) -> Result<(PathBuf, PathBuf)> {
    let stage = Stage::Build;
    let target = req.out.join("runtime-target");
    let cargo = find_cargo(root);
    // A user's `build.build-dir` would move the build scripts' out dirs away from the target dir.
    let mut cargo_env = env.to_vec();
    cargo_env.push((
        "CARGO_BUILD_BUILD_DIR".to_owned(),
        target.display().to_string(),
    ));
    // The player links SDL: this archive's window, loop and pickers call the C++ host, which is
    // what `--cfg acnh_sdl_host` switches on (appended to any flags already set).
    cargo_env.push((
        "CARGO_ENCODED_RUSTFLAGS".to_owned(),
        encoded_rustflags_with_sdl_host(),
    ));
    run_logged(
        stage,
        &cargo,
        &[
            "build".to_owned(),
            "-p".to_owned(),
            "acnh-runtime".to_owned(),
            "--release".to_owned(),
            "--target-dir".to_owned(),
            target.display().to_string(),
        ],
        root,
        &cargo_env,
        &[],
        Some(&logs.join("runtime.log")),
    )?;
    let release = target.join("release");
    let lib = release.join(if cfg!(windows) {
        "acnh_runtime.lib"
    } else {
        "libacnh_runtime.a"
    });
    if !lib.is_file() {
        return Err(stage_err(stage, format!("{} was not built", lib.display())));
    }
    // Cargo's build-script out dir is `build/<package>/<hash>/out` (newer cargo) or
    // `build/<package>-<hash>/out` (older): search for the header under any `acnh-runtime*`
    // directory, and take the newest if there are several.
    let header = find_runtime_header(&release.join("build"));
    let include = header
        .and_then(|h| h.parent().map(Path::to_path_buf))
        .ok_or_else(|| stage_err(stage, "cbindgen did not generate acnh_runtime.h".to_owned()))?;
    Ok((lib, include))
}

/// `CARGO_ENCODED_RUSTFLAGS` (0x1f-separated): the caller's flags, from the same variable or from
/// `RUSTFLAGS`, then `--cfg acnh_sdl_host`.
fn encoded_rustflags_with_sdl_host() -> String {
    let mut flags: Vec<String> = match std::env::var("CARGO_ENCODED_RUSTFLAGS") {
        Ok(encoded) => encoded.split('\x1f').map(str::to_owned).collect(),
        Err(_) => std::env::var("RUSTFLAGS")
            .map(|f| f.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default(),
    };
    flags.retain(|f| !f.is_empty());
    flags.push("--cfg".to_owned());
    flags.push("acnh_sdl_host".to_owned());
    flags.join("\x1f")
}

/// The newest `<dir>/**/acnh-runtime*/**/out/include/acnh_runtime.h`.
pub(super) fn find_runtime_header(dir: &Path) -> Option<PathBuf> {
    fn walk(dir: &Path, depth: u32, in_runtime: bool, found: &mut Vec<PathBuf>) {
        if depth > 4 {
            return;
        }
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let runtime = in_runtime
                || entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("acnh-runtime");
            if runtime {
                let header = path.join("out/include/acnh_runtime.h");
                if header.is_file() {
                    found.push(header);
                    continue;
                }
            }
            walk(&path, depth + 1, runtime, found);
        }
    }
    let mut found = Vec::new();
    walk(dir, 0, false, &mut found);
    found
        .into_iter()
        .max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
}

/// `cargo`: the build tools' search, then the rustup home, which is not always on a GUI's PATH.
pub(super) fn find_cargo(root: &Path) -> PathBuf {
    let found = find_build_tool(root, "cargo");
    if found.is_file() {
        return found;
    }
    let name = executable(Os::current(), "cargo");
    let homes = [
        std::env::var_os("CARGO_HOME").map(PathBuf::from),
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(|h| PathBuf::from(h).join(".cargo")),
    ];
    homes
        .into_iter()
        .flatten()
        .map(|h| h.join("bin").join(&name))
        .find(|p| p.is_file())
        .unwrap_or(found)
}

/// Whether two paths name the same folder. CMake records a collapsed absolute path, while a
/// checkout's root keeps its `..`, and Rust's path comparison does not collapse those.
pub(super) fn same_folder(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (std::fs::canonicalize(a), std::fs::canonicalize(b)),
            (Ok(a), Ok(b)) if a == b
        )
}

/// The Rust build stage: configures CMake with Ninja and builds the `acnh` target.
pub fn rust_build(req: &Request, root: &Path, jobs: u32) -> Result<()> {
    let stage = Stage::Build;
    let t = root.join("private/third_party");
    let logs = req.out.join("logs");
    std::fs::create_dir_all(&logs)?;
    let cmake = find_build_tool(root, "cmake");
    let ninja = find_build_tool(root, "ninja");
    let vkh = t.join(format!("Vulkan-Headers-{VK_HEADERS}"));
    let build = req.out.join("build");
    let jobs = default_jobs(jobs);

    let cache = build.join("CMakeCache.txt");
    if let Ok(text) = std::fs::read_to_string(&cache) {
        if let Some(home) = text
            .lines()
            .find_map(|l| l.strip_prefix("CMAKE_HOME_DIRECTORY:"))
            .and_then(|rest| rest.split_once('='))
            .map(|(_, val)| val.trim())
        {
            if !same_folder(Path::new(home), root) {
                let _ = std::fs::remove_file(&cache);
                let _ = std::fs::remove_dir_all(build.join("CMakeFiles"));
            }
        }
    }

    // The x86-64 level this computer's CPU runs (`5e42bb6`, `bb18f27`): CMake builds the
    // player and the recompiled code at it, and the files beside the game folder say which
    // one it was so the launcher and the player refuse one above the CPU's.
    let host_level = level::host_level();
    let x86_level = if host_level == level::NOT_X86 {
        None
    } else {
        Some(level::build_level(host_level))
    };

    let mut cmake_args = vec![
        "-S".to_owned(),
        ".".to_owned(),
        "-B".to_owned(),
        build.display().to_string(),
        "-G".to_owned(),
        "Ninja".to_owned(),
        format!("-DCMAKE_MAKE_PROGRAM={}", ninja.display()),
        "-DNX_GAME=acnh".to_owned(),
        "-DCMAKE_BUILD_TYPE=Release".to_owned(),
        format!("-DNX_VULKAN_INCLUDE={}", vkh.join("include").display()),
        format!("-DNX_GEN_DIR={}", req.out.join("gen").display()),
    ];
    if let Some(x86_level) = x86_level {
        let name = if x86_level == level::V2 { "v2" } else { "v3" };
        cmake_args.push(format!("-DNX_X86_LEVEL={name}"));
    }

    // A Linux player builds the static libvpx/libvorbis the system lacks instead of quietly
    // getting NX_NO_VPX/NX_NO_VORBIS (#532). A bare stand-in source without the scripts (the
    // build tests) has none to build.
    let media = if req.target == Os::Linux && root.join("tools/build_libvpx.sh").is_file() {
        Some(ensure_linux_media(root, &logs)?)
    } else {
        None
    };

    let env = if cfg!(windows) {
        cmake_args.push("-DCMAKE_C_COMPILER=clang-cl".to_owned());
        cmake_args.push("-DCMAKE_CXX_COMPILER=clang-cl".to_owned());
        let sdl = t.join(format!("SDL3-{SDL3}"));
        let movie = windows_movie_libs(&t);
        cmake_args.push(format!(
            "-DCMAKE_PREFIX_PATH={};{}",
            sdl.display(),
            movie.display()
        ));
        msvc_env(stage, root, &t)?
    } else {
        if cfg!(target_os = "macos") {
            cmake_args.push(format!("-DCMAKE_PREFIX_PATH={}", brew_prefix()));
        }
        vec![
            ("CC".to_owned(), "clang".to_owned()),
            ("CXX".to_owned(), "clang++".to_owned()),
        ]
    };

    // The C++ player needs the Rust runtime (config, saves, files, kernel ...): build it for the
    // host, then hand CMake the archive and cbindgen's header, as tools/build_ios.sh does.
    let (runtime_lib, runtime_include) = build_runtime(req, root, &env, &logs)?;
    cmake_args.push(format!("-DNX_RUNTIME_ARCHIVE={}", runtime_lib.display()));
    cmake_args.push(format!(
        "-DNX_RUNTIME_INCLUDE={}",
        runtime_include.display()
    ));
    if let Some(media) = media {
        cmake_args.extend(media.cmake_args());
    }

    run_logged(
        stage,
        &cmake,
        &cmake_args,
        root,
        &env,
        &[],
        Some(&logs.join("cmake.log")),
    )?;
    run_logged(
        stage,
        &ninja,
        &[
            "-C".to_owned(),
            build.display().to_string(),
            format!("-j{jobs}"),
            "acnh".to_owned(),
        ],
        root,
        &env,
        &[],
        None,
    )?;
    // The level beside the game folder, written only once the build is in place: a folder
    // that does not say it is x86-64-v3 (the highest), never a lower one (`bb18f27`).
    if let Some(x86_level) = x86_level {
        level::write_prepared_level(&req.out, x86_level, level::REVISION)?;
    }
    Ok(())
}

#[cfg(test)]
mod player_hash_tests {
    use super::{player_hash, player_hash_with, push_player_file, Os};

    #[test]
    fn a_vanished_file_is_skipped_and_relative_prepared_folders_are_not_hashed() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut out = Vec::new();
        push_player_file(&root.join("gone.rs"), root, &mut out).unwrap();
        assert!(out.is_empty());

        std::fs::create_dir_all(root.join("crates/core")).unwrap();
        std::fs::write(root.join("crates/core/lib.rs"), "one").unwrap();
        let base = player_hash(root, Os::Linux).unwrap();
        std::fs::create_dir_all(root.join("crates/core/relative-prepared-123")).unwrap();
        std::fs::write(root.join("crates/core/relative-prepared-123/f"), "x").unwrap();
        assert_eq!(base, player_hash(root, Os::Linux).unwrap());
    }

    #[test]
    fn the_player_hash_walks_the_inputs_and_skips_outputs_and_finder_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for (path, text) in [
            ("crates/a/src/lib.rs", "one"),
            ("CMakeLists.txt", "cmake"),
            ("assets/app.rc", "rc"),
        ] {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let base = player_hash(root, Os::Linux).unwrap();
        for noise in [
            "crates/a/target/x.o",
            "crates/a/build-x/y",
            "private/z",
            "crates/.DS_Store",
        ] {
            let file = root.join(noise);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "noise").unwrap();
        }
        assert_eq!(base, player_hash(root, Os::Linux).unwrap());
        std::fs::write(root.join("assets/app.rc"), "changed").unwrap();
        assert_ne!(base, player_hash(root, Os::Linux).unwrap());
    }

    fn files() -> Vec<(String, Vec<u8>)> {
        vec![
            (
                "crates/runtime/src/lib.rs".to_owned(),
                b"pub fn main() {}\n".to_vec(),
            ),
            (
                "runtime/src/main.cpp".to_owned(),
                b"int main() { return 0; }\n".to_vec(),
            ),
        ]
    }

    #[test]
    fn the_player_hash_is_the_same_for_the_same_files() {
        assert_eq!(
            player_hash_with(files(), Os::Linux),
            player_hash_with(files(), Os::Linux)
        );
    }

    #[test]
    fn the_player_hash_sees_a_changed_byte_a_renamed_file_a_new_file_and_the_target() {
        let base = player_hash_with(files(), Os::Linux);

        let mut changed = files();
        changed[0].1 = b"pub fn main() { }\n".to_vec();
        assert_ne!(base, player_hash_with(changed, Os::Linux));

        let mut renamed = files();
        renamed[1].0 = "runtime/src/other.cpp".to_owned();
        assert_ne!(base, player_hash_with(renamed, Os::Linux));

        let mut added = files();
        added.push(("games/acnh/game.cpp".to_owned(), b"x".to_vec()));
        assert_ne!(base, player_hash_with(added, Os::Linux));

        assert_ne!(base, player_hash_with(files(), Os::Windows));
    }

    #[test]
    fn the_player_hash_drops_carriage_returns() {
        let lf = vec![("CMakeLists.txt".to_owned(), b"a\nb\n".to_vec())];
        let crlf = vec![("CMakeLists.txt".to_owned(), b"a\r\nb\r\n".to_vec())];
        assert_eq!(
            player_hash_with(lf, Os::Linux),
            player_hash_with(crlf, Os::Linux)
        );
    }

    #[test]
    fn the_player_hash_does_not_depend_on_the_order_the_files_come_in() {
        let mut reversed = files();
        reversed.reverse();
        assert_eq!(
            player_hash_with(files(), Os::Linux),
            player_hash_with(reversed, Os::Linux)
        );
    }
}
