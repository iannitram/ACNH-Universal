//! The media libraries a Linux player needs (libvpx, libvorbis and libogg): the system's when
//! it has them, else static ones built once into the toolchain cache (#532). Without them the
//! player would quietly get `NX_NO_VPX`/`NX_NO_VORBIS`: black movies and no Vorbis audio.

use super::*;

/// The stamp file inside a built library's folder: the pinned versions and host it was built
/// from, so a bumped pin rebuilds it.
const STAMP: &str = ".nx-stamp";

/// What to do for one library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MediaAction {
    /// The system has it: CMake finds it through pkg-config or its own search.
    System,
    /// A matching build is already in the toolchain cache.
    Reuse,
    /// The system lacks it and no current build is cached.
    Build,
}

/// The action for one library: a system library always wins; else a cache with a matching
/// stamp is reused; else it must be built. Pure, so the missing-system-library path is
/// testable without a network or a compiler.
pub(super) fn media_action(system_has: bool, cache_current: bool) -> MediaAction {
    if system_has {
        MediaAction::System
    } else if cache_current {
        MediaAction::Reuse
    } else {
        MediaAction::Build
    }
}

/// What the system has: a library and its headers, found the same way CMake's fallback looks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct MediaProbe {
    pub vpx: bool,
    pub vorbis: bool,
}

/// The Linux media builds Prepare may pass to CMake, each `None` when the system has it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct LinuxMedia {
    pub vpx: Option<PathBuf>,
    pub vorbis: Option<PathBuf>,
}

impl LinuxMedia {
    /// The CMake arguments that point at the static builds (none when the system has both).
    pub(super) fn cmake_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(dir) = &self.vpx {
            args.push(format!("-DNX_VPX_LINUX={}", dir.display()));
        }
        if let Some(dir) = &self.vorbis {
            args.push(format!("-DNX_VORBIS_LINUX={}", dir.display()));
        }
        args
    }
}

/// Where `tools/build_libvpx.sh linux` puts its result under the toolchain cache.
pub(super) fn vpx_dir(root: &Path) -> PathBuf {
    root.join("private/third_party/libvpx-linux")
}

/// Where `tools/build_libvorbis.sh linux` puts its result under the toolchain cache.
pub(super) fn vorbis_dir(root: &Path) -> PathBuf {
    root.join("private/third_party/libvorbis-linux")
}

fn stamp(version: impl std::fmt::Display) -> String {
    format!(
        "{version} {}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// Whether `dir` holds a build of the pinned `version` with all its `files`: a build without
/// its stamp (one a killed run left) is made again.
pub(super) fn cache_current(dir: &Path, version: &str, files: &[&str]) -> bool {
    std::fs::read_to_string(dir.join(STAMP))
        .ok()
        .is_some_and(|recorded| recorded.trim() == version)
        && files.iter().all(|file| dir.join(file).is_file())
}

fn write_stamp(dir: &Path, version: &str) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join(STAMP), format!("{version}\n"))?;
    Ok(())
}

/// The error a library that the system lacks and Prepare cannot build stops with: it names the
/// library and the log, never a silent `NX_NO_*`.
pub(super) fn media_build_error(name: &str, detail: impl std::fmt::Display) -> Error {
    Error::Build(format!(
        "{name} is missing from the system and could not be built: {detail}"
    ))
}

/// Use the system's library, reuse a current cache, or build it; `Ok(true)` when the built
/// folder is to be passed to CMake. The build is a closure so a test can fail it.
fn ensure_library(
    name: &str,
    system_has: bool,
    cache_current: bool,
    build: impl FnOnce() -> std::result::Result<(), String>,
) -> Result<bool> {
    match media_action(system_has, cache_current) {
        MediaAction::System => Ok(false),
        MediaAction::Reuse => Ok(true),
        MediaAction::Build => {
            build().map_err(|detail| media_build_error(name, detail))?;
            Ok(true)
        }
    }
}

/// Build `tools/build_libvpx.sh linux` into the toolchain cache; `Err` carries the log path.
fn build_libvpx(root: &Path, logs: &Path, third: &Path) -> std::result::Result<(), String> {
    let log = logs.join("libvpx.log");
    run_logged(
        Stage::Build,
        Path::new("bash"),
        &[
            root.join("tools/build_libvpx.sh").display().to_string(),
            "linux".to_owned(),
        ],
        root,
        &[("NX_VPX_DIR".to_owned(), third.display().to_string())],
        &[],
        Some(&log),
    )
    .map_err(|error| error.to_string())
}

/// Build `tools/build_libvorbis.sh linux` (libogg, then libvorbis) into the toolchain cache.
fn build_libvorbis(root: &Path, logs: &Path, third: &Path) -> std::result::Result<(), String> {
    let log = logs.join("libvorbis.log");
    run_logged(
        Stage::Build,
        Path::new("bash"),
        &[
            root.join("tools/build_libvorbis.sh").display().to_string(),
            "linux".to_owned(),
        ],
        root,
        &[("NX_VORBIS_DIR".to_owned(), third.display().to_string())],
        &[],
        Some(&log),
    )
    .map_err(|error| error.to_string())
}

/// Probe the system for libvpx and libvorbis/libogg, using the `PATH` prefixes and pkg-config
/// files CMake's fallback searches.
pub(super) fn probe_system_media() -> MediaProbe {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .collect();
    // A Finder- or launcher-started program may have a short PATH: the usual prefixes still count.
    for prefix in ["/usr", "/usr/local"] {
        let bin = Path::new(prefix).join("bin");
        if !dirs.contains(&bin) {
            dirs.push(bin);
        }
    }
    MediaProbe {
        vpx: system_has(&dirs, "libvpx", "vpx/vpx_decoder.h"),
        vorbis: system_has(&dirs, "libvorbis", "vorbis/codec.h")
            && system_has(&dirs, "libogg", "ogg/ogg.h"),
    }
}

/// Whether the system has a library CMake can use: its package file or shared library, and its
/// header under the same prefix. A runtime `libvpx.so` without `vpx/vpx_decoder.h` is not enough:
/// CMake then finds no include and builds with `NX_NO_VPX` (#532).
pub(super) fn system_has(dirs: &[PathBuf], package: &str, header: &str) -> bool {
    has_library(dirs, package)
        && dirs
            .iter()
            .any(|dir| prefix_of(dir).join("include").join(header).is_file())
}

/// Append what Prepare decided for one library to `logs/media.log`: system, reused or built.
fn record_decision(logs: &Path, name: &str, action: MediaAction) -> Result<()> {
    let verdict = match action {
        MediaAction::System => "system",
        MediaAction::Reuse => "reused",
        MediaAction::Build => "built",
    };
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs.join("media.log"))?;
    std::io::Write::write_all(&mut file, format!("{name}: {verdict}\n").as_bytes())?;
    Ok(())
}

/// For a Linux build: the directories of the static media libraries CMake should use. A
/// missing system library is built into the toolchain cache once (reused while its stamp
/// matches); a failed build stops Prepare with a message naming the library and its log.
pub(super) fn ensure_linux_media(root: &Path, logs: &Path) -> Result<LinuxMedia> {
    std::fs::create_dir_all(logs)?;
    let probe = probe_system_media();
    let third = root.join("private/third_party");
    let mut media = LinuxMedia::default();

    let vpx = vpx_dir(root);
    let vpx_version = stamp(format!("libvpx {LIBVPX}"));
    let current = cache_current(
        &vpx,
        &vpx_version,
        &["lib/libvpx.a", "include/vpx/vpx_decoder.h"],
    );
    let action = media_action(probe.vpx, current);
    if ensure_library("libvpx", probe.vpx, current, || {
        build_libvpx(root, logs, &third)?;
        write_stamp(&vpx, &vpx_version).map_err(|error| error.to_string())
    })? {
        media.vpx = Some(vpx);
    }
    record_decision(logs, "libvpx", action)?;

    let vorbis = vorbis_dir(root);
    let vorbis_version = stamp(format!("libogg {LIBOGG} libvorbis {LIBVORBIS}"));
    let current = cache_current(
        &vorbis,
        &vorbis_version,
        &[
            "lib/libogg.a",
            "lib/libvorbis.a",
            "include/ogg/ogg.h",
            "include/vorbis/codec.h",
        ],
    );
    let action = media_action(probe.vorbis, current);
    if ensure_library("libvorbis", probe.vorbis, current, || {
        build_libvorbis(root, logs, &third)?;
        write_stamp(&vorbis, &vorbis_version).map_err(|error| error.to_string())
    })? {
        media.vorbis = Some(vorbis);
    }
    record_decision(logs, "libvorbis", action)?;
    Ok(media)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_library_is_used_even_when_a_cache_exists() {
        assert_eq!(media_action(true, false), MediaAction::System);
        assert_eq!(media_action(true, true), MediaAction::System);
    }

    #[test]
    fn a_missing_library_is_built_once_then_reused() {
        assert_eq!(media_action(false, false), MediaAction::Build);
        assert_eq!(media_action(false, true), MediaAction::Reuse);
    }

    #[test]
    fn a_failed_build_names_the_library_and_the_log() {
        let error = ensure_library("libvpx", false, false, || {
            Err("failed (log: /logs/libvpx.log)".to_owned())
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains("libvpx"), "{error}");
        assert!(error.contains("/logs/libvpx.log"), "{error}");
    }

    #[test]
    fn a_system_library_does_not_build() {
        let built = ensure_library("libvpx", true, false, || {
            panic!("the system's libvpx is built over")
        })
        .unwrap();
        assert!(!built);
    }

    #[test]
    fn a_matching_stamp_with_all_the_files_is_reused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("lib")).unwrap();
        std::fs::write(root.join("lib/libvpx.a"), "x").unwrap();
        assert!(!cache_current(root, "libvpx v1", &["lib/libvpx.a"]));
        write_stamp(root, "libvpx v1").unwrap();
        assert!(cache_current(root, "libvpx v1", &["lib/libvpx.a"]));
        assert!(!cache_current(root, "libvpx v2", &["lib/libvpx.a"]));
        assert!(!cache_current(
            root,
            "libvpx v1",
            &["lib/libvpx.a", "lib/none.a"]
        ));
    }

    #[test]
    fn a_library_without_its_header_is_not_the_systems() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("lib")).unwrap();
        std::fs::write(dir.path().join("lib/libvpx.so"), "").unwrap();
        let dirs = vec![dir.path().join("bin")];
        assert!(!system_has(&dirs, "libvpx", "vpx/vpx_decoder.h"));
        std::fs::create_dir_all(dir.path().join("include/vpx")).unwrap();
        std::fs::write(dir.path().join("include/vpx/vpx_decoder.h"), "").unwrap();
        assert!(system_has(&dirs, "libvpx", "vpx/vpx_decoder.h"));
    }

    #[test]
    fn cmake_arguments_carry_the_built_directories() {
        let vpx = PathBuf::from("/cache/libvpx-linux");
        let vorbis = PathBuf::from("/cache/libvorbis-linux");
        let media = LinuxMedia {
            vpx: Some(vpx.clone()),
            vorbis: Some(vorbis.clone()),
        };
        assert_eq!(
            media.cmake_args(),
            vec![
                format!("-DNX_VPX_LINUX={}", vpx.display()),
                format!("-DNX_VORBIS_LINUX={}", vorbis.display()),
            ]
        );
        assert!(LinuxMedia::default().cmake_args().is_empty());
    }
}
