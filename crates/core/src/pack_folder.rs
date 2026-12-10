//! Contained app folder packing for Linux/SteamOS (#191) and Windows (#190).
//!
//! Packs `<out>/ACNH-Universal/` with the launcher binaries (`acnh-app`, `acnh-universal`,
//! `acnhrecomp.png`, and `source/`), the assembled player (`acnh` + `$ORIGIN` libraries),
//! and a read-only `game/` folder (`analysis/`, `romfs.pak`, `spirv.pak`, `fonts/`, and
//! optional `aoc/`). Nothing else is copied, and nothing is written outside `<out>/ACNH-Universal/`.

use crate::bundle::is_forbidden;
use crate::config::Config;
use crate::error::{Error, Result};
use crate::fsutil::{make_read_only_recursive, remove_tree_writable, GitTree};
use crate::platform::{AppDirs, Os, Vars};
use crate::prepare::redact;
use crate::recipe::output;
use crate::steam::assets_dir_for;
use std::fs;
use std::path::{Component, Path, PathBuf};

const APP_FOLDER: &str = "ACNH-Universal";
const PARTIAL_FOLDER: &str = ".ACNH-Universal.partial";
const OLD_FOLDER: &str = ".ACNH-Universal.old";

/// Default output parent folder for the contained app: `launcher.ini`'s `app_dir` key when
/// set and non-empty, else `<home>/Applications`.
pub fn app_out_dir(config: &Config, home: &Path) -> PathBuf {
    app_out_dir_for(Os::Linux, config, home, home)
}

/// Default output parent folder for the contained app on `os`: `launcher.ini`'s `app_dir`
/// key when set and non-empty, else `<data>/Programs` on Windows (`%LOCALAPPDATA%\Programs\`)
/// and `<home>/Applications` elsewhere.
pub fn app_out_dir_for(os: Os, config: &Config, data: &Path, home: &Path) -> PathBuf {
    match config.get("app_dir") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ if os == Os::Windows => data.join("Programs"),
        _ => home.join("Applications"),
    }
}

/// Dependencies and environment overrides for [`pack_folder_with`] (the seam tests use).
pub struct PackContext<'a> {
    pub os: Os,
    pub appdir: Option<&'a Path>,
    pub home: &'a Path,
    pub data_root: &'a Path,
    pub game_folder: Option<&'a Path>,
    pub dropbox: Option<&'a Path>,
    pub onedrive: Option<&'a Path>,
    pub ci: bool,
    pub runner_temp: Option<&'a Path>,
    pub git_in_work_tree: &'a mut dyn FnMut(&Path) -> Result<bool>,
    pub copy_file: &'a mut dyn FnMut(&Path, &Path) -> Result<()>,
}

/// Pack `<out>/ACNH-Universal/` using the host environment (`HOME`/`USERPROFILE`, `APPDIR`,
/// `OneDrive`, `CI`, `RUNNER_TEMP`, `launcher.ini`).
pub fn pack_folder(
    launcher: &Path,
    assembled: &Path,
    prepared: &Path,
    out: &Path,
) -> Result<PathBuf> {
    let os = Os::current();
    let vars = Vars::from_lookup(os, |name| std::env::var(name).ok())?;
    let dirs = AppDirs::new(&vars);
    let launcher_cfg = match fs::read_to_string(dirs.config.join("launcher.ini")) {
        Ok(text) => Config::parse(&text)?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Config::default(),
        Err(err) => return Err(err.into()),
    };
    let dropbox = launcher_cfg
        .get("dropbox")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    let onedrive = env_path("OneDrive").or_else(|| env_path("ONEDRIVE"));
    let game_folder = launcher_cfg
        .get("game_folder")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            fs::read_to_string(prepared.join("game_source.txt"))
                .ok()
                .map(|s| s.trim_end_matches(['\r', '\n']).to_owned())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        });
    let appdir = env_path("APPDIR");
    let ci = env_nonempty("CI") || env_nonempty("GITHUB_ACTIONS");
    let runner_temp = env_path("RUNNER_TEMP");
    let data_root = dirs.data_root();
    let mut git_probe = |dir: &Path| host_git_in_work_tree(dir);
    let mut copy = |from: &Path, to: &Path| host_copy_file(from, to);

    let mut ctx = PackContext {
        os,
        appdir: appdir.as_deref(),
        home: &vars.home,
        data_root: &data_root,
        game_folder: game_folder.as_deref(),
        dropbox: dropbox.as_deref(),
        onedrive: onedrive.as_deref(),
        ci,
        runner_temp: runner_temp.as_deref(),
        git_in_work_tree: &mut git_probe,
        copy_file: &mut copy,
    };
    pack_folder_with(launcher, assembled, prepared, out, &mut ctx)
}

/// Pack `<out>/ACNH-Universal/` with explicit environment and file-operation seams.
pub fn pack_folder_with(
    launcher: &Path,
    assembled: &Path,
    prepared: &Path,
    out: &Path,
    ctx: &mut PackContext<'_>,
) -> Result<PathBuf> {
    repack_if_stale(prepared, ctx)?;
    check_prepared(prepared, ctx)?;
    check_out_location(out, ctx)?;

    let launcher_files = resolve_launcher_files(launcher, ctx.appdir, ctx.os)?;
    let assembled_files = collect_assembled_files(assembled, ctx.os)?;

    let final_dir = out.join(APP_FOLDER);
    let partial_dir = out.join(PARTIAL_FOLDER);
    let old_dir = out.join(OLD_FOLDER);

    fs::create_dir_all(out)?;
    if partial_dir.exists() {
        remove_tree_writable(&partial_dir)?;
    }

    if let Err(err) = stage_folder(
        &partial_dir,
        &launcher_files,
        &assembled_files,
        prepared,
        ctx,
    ) {
        let _ = remove_tree_writable(&partial_dir);
        return Err(err);
    }

    if old_dir.exists() {
        remove_tree_writable(&old_dir)?;
    }

    if final_dir.exists() {
        fs::rename(&final_dir, &old_dir)?;
        if let Err(err) = fs::rename(&partial_dir, &final_dir) {
            let _ = fs::rename(&old_dir, &final_dir);
            let _ = remove_tree_writable(&partial_dir);
            return Err(err.into());
        }
        let _ = remove_tree_writable(&old_dir);
    } else if let Err(err) = fs::rename(&partial_dir, &final_dir) {
        let _ = remove_tree_writable(&partial_dir);
        return Err(err.into());
    }

    Ok(final_dir)
}

struct LauncherFiles {
    acnh_app: PathBuf,
    acnh_universal: PathBuf,
    icon: Option<PathBuf>,
    picture: Option<PathBuf>,
    source: Option<PathBuf>,
}

fn resolve_launcher_files(launcher: &Path, appdir: Option<&Path>, os: Os) -> Result<LauncherFiles> {
    let suffix = if os == Os::Windows { ".exe" } else { "" };
    let app_name = format!("acnh-app{suffix}");
    let cli_name = format!("acnh-universal{suffix}");

    let (acnh_app, acnh_universal, icon, picture, source) = if let Some(appdir) = appdir {
        let share = appdir.join("usr/share/acnh-universal");
        let source = share.join("source");
        if !source.is_dir() {
            return Err(Error::Build(format!(
                "AppImage mount is missing {}",
                source.display()
            )));
        }
        (
            appdir.join("usr/bin").join(&app_name),
            appdir.join("usr/bin").join(&cli_name),
            None,
            Some(share.join("acnhrecomp.png")),
            Some(source),
        )
    } else {
        let dir = launcher.parent().unwrap_or(Path::new("."));
        let assets = assets_dir_for(launcher, None);
        let source = dir.join("source");
        let ico = assets.join("acnhrecomp.ico");
        let png = assets.join("acnhrecomp.png");
        let (icon, picture) = if os == Os::Windows {
            (Some(ico), png.is_file().then_some(png))
        } else {
            (None, Some(png))
        };
        (
            dir.join(&app_name),
            dir.join(&cli_name),
            icon,
            picture,
            source.is_dir().then_some(source),
        )
    };

    for (label, path) in [
        ("acnh-app", Some(&acnh_app)),
        ("acnh-universal", Some(&acnh_universal)),
        ("acnhrecomp.ico", icon.as_ref()),
        ("acnhrecomp.png", picture.as_ref()),
    ] {
        if let Some(path) = path {
            if !path.is_file() {
                return Err(Error::Build(format!(
                    "missing launcher file {label} at {}",
                    path.display()
                )));
            }
        }
    }

    Ok(LauncherFiles {
        acnh_app,
        acnh_universal,
        icon,
        picture,
        source,
    })
}

fn collect_assembled_files(assembled: &Path, os: Os) -> Result<Vec<(String, PathBuf)>> {
    let player_name = output(os);
    if !assembled.join(player_name).is_file() {
        return Err(Error::Build(format!(
            "assembled player {player_name} is missing in {}",
            assembled.display()
        )));
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(assembled)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "mods" && entry.file_type()?.is_dir() {
            collect_mods(&path, "mods", &mut files)?;
            continue;
        }
        if !path.is_file() {
            continue;
        }
        if is_forbidden(&name) {
            continue;
        }
        files.push((name, path));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

/// Walks the assembled folder's `mods/` (the fan mods and the SpeedFix data a desktop install
/// carries) and adds each file under its `/`-separated relative name. Only real files and
/// folders count (a link is skipped), and `is_forbidden` still refuses keys, packs and the like.
fn collect_mods(dir: &Path, rel: &str, files: &mut Vec<(String, PathBuf)>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let child = format!("{rel}/{name}");
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect_mods(&entry.path(), &child, files)?;
        } else if file_type.is_file() && !is_forbidden(&child) {
            files.push((child, entry.path()));
        }
    }
    Ok(())
}

/// Rebuilds a pack whose key record is missing or stale (a killed run can leave a truncated
/// `romfs.pak` beside intact records of other stages), when the game's RomFS is at hand. A
/// no-op while the records match, and without a game folder there is nothing to rebuild from.
fn repack_if_stale(prepared: &Path, ctx: &PackContext<'_>) -> Result<()> {
    let Some(game) = ctx.game_folder else {
        return Ok(());
    };
    let Some(romfs) = [game.join("romfs"), game.join("extract").join("romfs")]
        .into_iter()
        .find(|dir| dir.is_dir())
    else {
        return Ok(());
    };
    if !prepared.is_dir() {
        return Ok(());
    }
    crate::prepare::pack_prepared(prepared, &romfs)
}

fn check_prepared(prepared: &Path, ctx: &PackContext<'_>) -> Result<()> {
    for rel in ["analysis/main.bin", "romfs.pak", "spirv.pak"] {
        if !prepared.join(rel).is_file() {
            return Err(Error::Build(format!(
                "prepared folder is missing {rel}: {}",
                redact(&prepared.display().to_string(), ctx.home)
            )));
        }
    }
    if ctx.ci {
        check_empty_decoy_tree(prepared, prepared)?;
    }
    Ok(())
}

fn check_empty_decoy_tree(root: &Path, dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            check_empty_decoy_tree(root, &path)?;
        } else if entry.metadata()?.len() > 0 {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            return Err(Error::Build(format!(
                "under CI, prepared folder must hold only empty decoy files (non-empty: {})",
                rel.display()
            )));
        }
    }
    Ok(())
}

fn check_out_location(out: &Path, ctx: &mut PackContext<'_>) -> Result<()> {
    let abs_out = normalize_abs(out)?;
    let redacted = redact(&abs_out.display().to_string(), ctx.home);

    let existing = crate::fsutil::nearest_existing_dir(&abs_out);
    if (ctx.git_in_work_tree)(existing)? {
        return Err(Error::Build(format!(
            "cannot pack into {redacted}: it is inside a git work tree"
        )));
    }

    if let Some(game) = ctx.game_folder {
        if abs_out.starts_with(normalize_abs(game)?) {
            return Err(Error::Build(format!(
                "cannot pack into {redacted}: it is inside the game folder"
            )));
        }
    }

    if abs_out.starts_with(normalize_abs(ctx.data_root)?) {
        return Err(Error::Build(format!(
            "cannot pack into {redacted}: it is inside the data root"
        )));
    }

    let dropbox = ctx
        .dropbox
        .map(Path::to_path_buf)
        .unwrap_or_else(|| ctx.home.join("Dropbox"));
    if abs_out.starts_with(normalize_abs(&dropbox)?) {
        return Err(Error::Build(format!(
            "cannot pack into {redacted}: it is inside Dropbox (a synced folder)"
        )));
    }

    let nextcloud = ctx.home.join("Nextcloud");
    if abs_out.starts_with(normalize_abs(&nextcloud)?) {
        return Err(Error::Build(format!(
            "cannot pack into {redacted}: it is inside Nextcloud (a synced folder)"
        )));
    }

    if let Some(onedrive) = ctx.onedrive {
        if abs_out.starts_with(normalize_abs(onedrive)?) {
            return Err(Error::Build(format!(
                "cannot pack into {redacted}: it is inside OneDrive (a synced folder)"
            )));
        }
    }

    if ctx.ci {
        let Some(runner_temp) = ctx.runner_temp else {
            return Err(Error::Build(format!(
                "under CI, RUNNER_TEMP must be set and contain {redacted}"
            )));
        };
        if !abs_out.starts_with(normalize_abs(runner_temp)?) {
            return Err(Error::Build(format!(
                "under CI, cannot pack into {redacted}: it is outside RUNNER_TEMP"
            )));
        }
    }

    Ok(())
}

fn stage_folder(
    partial: &Path,
    launcher: &LauncherFiles,
    assembled: &[(String, PathBuf)],
    prepared: &Path,
    ctx: &mut PackContext<'_>,
) -> Result<()> {
    fs::create_dir_all(partial)?;

    let app_dest = partial.join(
        launcher
            .acnh_app
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("acnh-app")),
    );
    (ctx.copy_file)(&launcher.acnh_app, &app_dest)?;
    set_executable(&app_dest)?;

    let cli_dest = partial.join(
        launcher
            .acnh_universal
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("acnh-universal")),
    );
    (ctx.copy_file)(&launcher.acnh_universal, &cli_dest)?;
    set_executable(&cli_dest)?;

    if let Some(icon) = &launcher.icon {
        (ctx.copy_file)(icon, &partial.join("acnhrecomp.ico"))?;
    }
    if let Some(picture) = &launcher.picture {
        (ctx.copy_file)(picture, &partial.join("acnhrecomp.png"))?;
    }

    if let Some(source) = &launcher.source {
        copy_dir_files(source, &partial.join("source"), ctx.copy_file)?;
    }

    for (name, src) in assembled {
        let dest = partial.join(name);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        (ctx.copy_file)(src, &dest)?;
        if name == "acnh" || name == "acnh.exe" {
            set_executable(&dest)?;
        }
    }

    let game_dir = partial.join("game");
    fs::create_dir_all(&game_dir)?;
    copy_dir_files(
        &prepared.join("analysis"),
        &game_dir.join("analysis"),
        ctx.copy_file,
    )?;
    (ctx.copy_file)(&prepared.join("romfs.pak"), &game_dir.join("romfs.pak"))?;
    (ctx.copy_file)(&prepared.join("spirv.pak"), &game_dir.join("spirv.pak"))?;

    let fonts = prepared.join("fonts");
    if fonts.is_dir() {
        copy_dir_files(&fonts, &game_dir.join("fonts"), ctx.copy_file)?;
    }
    let aoc = prepared.join("aoc");
    if aoc.is_dir() {
        copy_dir_files(&aoc, &game_dir.join("aoc"), ctx.copy_file)?;
    }

    make_read_only_recursive(&game_dir)?;
    Ok(())
}

fn copy_dir_files(
    from: &Path,
    to: &Path,
    copy_file: &mut dyn FnMut(&Path, &Path) -> Result<()>,
) -> Result<()> {
    copy_dir_files_inner(from, to, copy_file, &mut Vec::new())
}

fn copy_dir_files_inner(
    from: &Path,
    to: &Path,
    copy_file: &mut dyn FnMut(&Path, &Path) -> Result<()>,
    walked: &mut Vec<PathBuf>,
) -> Result<()> {
    let canonical = fs::canonicalize(from)
        .map_err(|err| Error::Build(format!("packaging cannot read {}: {err}", from.display())))?;
    if walked.contains(&canonical) {
        return Err(Error::Build(format!(
            "packaging found a symlink loop at {} (it already walked {})",
            from.display(),
            canonical.display()
        )));
    }
    walked.push(canonical);
    fs::create_dir_all(to)?;
    let mut entries: Vec<_> = fs::read_dir(from)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let src = entry.path();
        let dest = to.join(entry.file_name());
        let metadata = fs::metadata(&src).map_err(|err| {
            // A link the OS cannot resolve is missing its target or chains into a loop of links.
            if fs::symlink_metadata(&src).is_ok_and(|m| m.file_type().is_symlink()) {
                Error::Build(format!(
                    "packaging cannot follow the link at {}: its target is missing or forms a loop ({err})",
                    src.display()
                ))
            } else {
                Error::Build(format!("packaging cannot read {}: {err}", src.display()))
            }
        })?;
        if metadata.is_dir() {
            copy_dir_files_inner(&src, &dest, copy_file, walked)?;
        } else {
            copy_file(&src, &dest)?;
        }
    }
    walked.pop();
    Ok(())
}

fn host_copy_file(from: &Path, to: &Path) -> Result<()> {
    fs::copy(from, to)?;
    Ok(())
}

fn set_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn host_git_in_work_tree(existing: &Path) -> Result<bool> {
    match crate::fsutil::host_git_in_work_tree(existing) {
        GitTree::Inside => Ok(true),
        GitTree::Outside => Ok(false),
        GitTree::Unknown(detail) => Err(Error::Build(format!(
            "cannot tell whether {} is inside a git work tree (is git installed?){}",
            existing.display(),
            if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            }
        ))),
    }
}

fn normalize_abs(path: &Path) -> Result<PathBuf> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut stack = Vec::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    let lexical: PathBuf = stack.iter().collect();
    // Canonicalize the deepest existing ancestor so symlinks (e.g. /tmp -> /private/tmp)
    // compare identically on both sides.
    let mut tail = Vec::new();
    let mut cursor = lexical.as_path();
    while !cursor.exists() {
        if let Some(name) = cursor.file_name() {
            tail.push(name.to_os_string());
        }
        match cursor.parent() {
            Some(parent) => cursor = parent,
            None => break,
        }
    }
    let mut base = fs::canonicalize(cursor).unwrap_or_else(|_| cursor.to_path_buf());
    for part in tail.into_iter().rev() {
        base.push(part);
    }
    Ok(base)
}

fn env_nonempty(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

// Every test here makes symlinks, which need privileges on Windows, so the module is Unix-only.
#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;

    fn copy(from: &Path, to: &Path) -> Result<()> {
        fs::copy(from, to)?;
        Ok(())
    }

    /// The SpeedFix data under `mods/` goes into the packed folder; keys and packs do not.
    #[test]
    fn assembled_mods_tree_is_collected_and_forbidden_files_skipped() {
        let root = tempfile::tempdir().unwrap();
        let asm = root.path().join("asm");
        fs::create_dir_all(asm.join("mods/speedfix60/romfs")).unwrap();
        fs::write(asm.join(output(Os::Linux)), b"player").unwrap();
        fs::write(asm.join("mods/bundle.txt"), b"x").unwrap();
        fs::write(asm.join("mods/speedfix60/romfs/x.bin"), b"dummy").unwrap();
        fs::write(asm.join("mods/speedfix60/prod.keys"), b"k").unwrap();
        fs::write(asm.join("mods/speedfix60/data.pak"), b"p").unwrap();
        fs::create_dir_all(asm.join("other")).unwrap();
        fs::write(asm.join("other/skip.txt"), b"s").unwrap();

        let names: Vec<String> = collect_assembled_files(&asm, Os::Linux)
            .unwrap()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert!(names.contains(&"mods/bundle.txt".to_owned()), "{names:?}");
        assert!(
            names.contains(&"mods/speedfix60/romfs/x.bin".to_owned()),
            "{names:?}"
        );
        assert!(!names.iter().any(|n| n.ends_with(".keys")), "{names:?}");
        assert!(!names.iter().any(|n| n.ends_with(".pak")), "{names:?}");
        assert!(!names.iter().any(|n| n.starts_with("other")), "{names:?}");
    }

    /// Symlinks need privileges on Windows, so the symlink tests below are Unix-only.
    #[cfg(unix)]
    #[test]
    fn follows_directory_and_file_symlinks_into_real_files() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        let out = root.path().join("out");
        fs::create_dir_all(src.join("nested")).unwrap();
        fs::write(src.join("regular.txt"), b"regular").unwrap();
        fs::write(src.join("nested/inner.txt"), b"inner").unwrap();
        let linked = root.path().join("linked");
        fs::create_dir_all(linked.join("deep")).unwrap();
        fs::write(linked.join("deep/data.txt"), b"linked data").unwrap();
        let target = root.path().join("target.txt");
        fs::write(&target, b"file target").unwrap();
        std::os::unix::fs::symlink(&linked, src.join("linked")).unwrap();
        std::os::unix::fs::symlink(&target, src.join("file-link.txt")).unwrap();

        copy_dir_files(&src, &out, &mut copy).unwrap();

        assert_eq!(fs::read(out.join("regular.txt")).unwrap(), b"regular");
        assert_eq!(fs::read(out.join("nested/inner.txt")).unwrap(), b"inner");
        assert_eq!(
            fs::read(out.join("linked/deep/data.txt")).unwrap(),
            b"linked data"
        );
        assert_eq!(fs::read(out.join("file-link.txt")).unwrap(), b"file target");
        assert!(
            !fs::symlink_metadata(out.join("linked"))
                .unwrap()
                .file_type()
                .is_symlink(),
            "the linked folder must be copied as real files"
        );
        assert!(
            !fs::symlink_metadata(out.join("file-link.txt"))
                .unwrap()
                .file_type()
                .is_symlink(),
            "the linked file must be copied as its target's contents"
        );
    }

    /// Symlinks need privileges on Windows, so this loop test is Unix-only.
    #[cfg(unix)]
    #[test]
    fn symlink_loop_is_an_error_not_a_hang() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        let out = root.path().join("out");
        fs::create_dir_all(src.join("a")).unwrap();
        fs::write(src.join("a/keep.txt"), b"keep").unwrap();
        std::os::unix::fs::symlink("..", src.join("a/link")).unwrap();

        let err = copy_dir_files(&src, &out, &mut copy).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("loop"), "{message}");
        assert!(message.contains("a/link"), "{message}");
    }

    /// Two links pointing at each other never resolve: the error names the link and says loop.
    #[cfg(unix)]
    #[test]
    fn link_chain_loop_is_an_error_naming_the_path() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        let out = root.path().join("out");
        fs::create_dir_all(src.join("a")).unwrap();
        std::os::unix::fs::symlink("y", src.join("a/x")).unwrap();
        std::os::unix::fs::symlink("x", src.join("a/y")).unwrap();

        let err = copy_dir_files(&src, &out, &mut copy).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("loop"), "{message}");
        assert!(message.contains("a/x"), "{message}");
    }

    /// Symlinks need privileges on Windows, so this dangling-link test is Unix-only.
    #[cfg(unix)]
    #[test]
    fn dangling_symlink_is_an_error_naming_the_path() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        let out = root.path().join("out");
        fs::create_dir_all(&src).unwrap();
        std::os::unix::fs::symlink(root.path().join("missing"), src.join("dangling")).unwrap();

        let err = copy_dir_files(&src, &out, &mut copy).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("dangling"), "{message}");
    }
}
