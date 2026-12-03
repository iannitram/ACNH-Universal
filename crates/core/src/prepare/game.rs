//! The game stage: the fan mods (PT-BR, SpeedFix) and the version stage.

use super::*;
use std::collections::BTreeMap;

/// A mod's `.sarc.zs` archives as the game reads them (`sarc::fix_archives`), for every mod
/// installed in `out/mods/<name>/romfs`.
pub(super) fn fix_mod_archives(req: &Request) -> Result<()> {
    let Ok(mods) = std::fs::read_dir(req.out.join("mods")) else {
        return Ok(());
    };
    let mut romfs: Vec<PathBuf> = mods
        .filter_map(|entry| entry.ok().map(|entry| entry.path().join("romfs")))
        .filter(|path| path.is_dir())
        .collect();
    romfs.sort();
    for path in romfs {
        crate::sarc::fix_archives(&path)?;
    }
    Ok(())
}

pub(super) fn mod_component(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.ends_with([' ', '.'])
        && !name.chars().any(|c| {
            matches!(c, '\\' | '/' | ':' | '<' | '>' | '"' | '|' | '?' | '*') || c <= '\x1f'
        })
}

/// Extracts `zpath`'s `romfs/` into `<mods_root>/<name>` with pending message reflow. The
/// warnings are what the caller should show: a missing tool that leaves the reflow pending.
pub fn install_mod_archive(
    mods_root: &Path,
    name: &str,
    zpath: &Path,
    romfs: &Path,
) -> Result<Vec<String>> {
    let dst = mods_root.join(name);
    if crate::platform::is_dir_link(&dst) {
        return Err(Error::Build(
            "mod output must be a regular directory".into(),
        ));
    }
    if let (Ok(zp), Ok(dp)) = (std::fs::canonicalize(zpath), std::fs::canonicalize(&dst)) {
        if zp.starts_with(&dp) {
            return Err(Error::Build(
                "keep the source mod archive outside its prepared output".into(),
            ));
        }
    }
    std::fs::create_dir_all(mods_root)?;
    let temp = tempfile::Builder::new()
        .prefix(".prepare-mod-")
        .tempdir_in(mods_root)?;
    let ready = temp.path().join("ready");
    std::fs::create_dir_all(&ready)?;

    crate::archive::extract_mod_romfs(zpath, &ready).map_err(|e| stage_err(Stage::Game, e))?;

    std::fs::create_dir_all(ready.join(".msg-reflow-pending"))?;
    let previous = temp.path().join("previous");
    let had_previous = std::fs::symlink_metadata(&dst).is_ok();
    if had_previous {
        std::fs::rename(&dst, &previous)?;
    }
    if let Err(err) = std::fs::rename(&ready, &dst) {
        if had_previous {
            let _ = std::fs::rename(&previous, &dst);
        }
        return Err(err.into());
    }
    let out = mods_root.parent().unwrap_or(mods_root);
    crate::msg::finish_pending(romfs, out).map_err(|e| stage_err(Stage::Game, e))
}

/// Installs or removes opted-in fan mods (`ptbr`) and explicit `--mod <name>=<zip>` archives.
/// Returns the warnings for the caller to show.
pub fn install_mods(
    out: &Path,
    romfs: &Path,
    game_src: &Path,
    root: &Path,
    ptbr_enabled: bool,
    mods: &[(&str, &Path)],
) -> Result<Vec<String>> {
    let mods_root = out.join("mods");
    if crate::platform::is_dir_link(&mods_root) {
        if ptbr_enabled || !mods.is_empty() {
            return Err(Error::Build(
                "mod output must be a regular directory".into(),
            ));
        }
        return Ok(Vec::new());
    }
    let ptbr = mods_root.join("ptbr");
    let explicit_ptbr = mods.iter().any(|(name, _)| *name == "ptbr");
    let mut to_install: Vec<(String, PathBuf)> = Vec::new();
    if ptbr_enabled && !explicit_ptbr {
        let mut found = Vec::new();
        for dir in [game_src.to_path_buf(), root.join("private/translations")] {
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let name = entry.file_name().to_string_lossy().to_lowercase();
                    if name.ends_with(".zip") && name.contains("ptbr") && path.is_file() {
                        found.push(path);
                    }
                }
            }
        }
        let have = ptbr.join("romfs");
        if found.is_empty() && !have.is_dir() {
            return Err(Error::Build(
                "pt-BR is enabled but no ptbr zip was found in the game folder or private/translations"
                    .into(),
            ));
        }
        if let Some(newest) = found
            .into_iter()
            .max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
        {
            if !have.is_dir() || mtime_newer(&newest, &have) {
                to_install.push(("ptbr".to_owned(), newest));
            }
        }
    } else if !ptbr_enabled && !explicit_ptbr && std::fs::symlink_metadata(&ptbr).is_ok() {
        if crate::platform::is_dir_link(&ptbr) {
            crate::platform::unlink_dir(&ptbr)?;
        } else {
            std::fs::remove_dir_all(&ptbr)?;
        }
    }
    for (name, zpath) in mods {
        if !mod_component(name) || !zpath.is_file() {
            return Err(Error::Build("--mod wants <name>=<zip>".into()));
        }
        to_install.push(((*name).to_owned(), zpath.to_path_buf()));
    }
    let mut warnings = Vec::new();
    for (name, zpath) in to_install {
        warnings.extend(install_mod_archive(&mods_root, &name, &zpath, romfs)?);
    }
    Ok(warnings)
}

/// Finds a player-supplied SpeedFix patch without using a stale output patch after a game
/// change. The order is the game folder, `<game>/exefs/`, `<root>/private/mods_cache/` (the
/// same name), then the output folder's copy as before. A later download location goes here.
pub fn find_speedfix_patch(
    game: &Path,
    root: &Path,
    output: &Path,
    version: &str,
    source_changed: bool,
) -> Option<PathBuf> {
    let patch_name = if version == "3.0.2" {
        "speedfix_main_302.pchtxt"
    } else {
        "speedfix_main.pchtxt"
    };
    let mut candidates = Vec::new();
    if !game.as_os_str().is_empty() {
        candidates.push(game.join(patch_name));
        candidates.push(game.join("exefs").join(patch_name));
    }
    candidates.push(root.join("private/mods_cache").join(patch_name));
    let output_patch = output.join("speedfix_main.pchtxt");
    let stale_marker = output.join(".speedfix-old-patch");
    let stale = std::fs::metadata(&output_patch)
        .ok()
        .and_then(|stat| {
            let mtime = stat
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos();
            let fp = format!("{mtime} {}", stat.len());
            let recorded = std::fs::read_to_string(&stale_marker).ok()?;
            Some(recorded.trim() == fp)
        })
        .unwrap_or(false);
    if !source_changed && !stale {
        candidates.push(output_patch);
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// The `["--variant", <patch>]` arguments when SpeedFix is enabled for `main` on 3.0.2 or
/// 3.0.3, and the warning when it is on but no patch is found. A missing patch no longer
/// fails the prepare: it builds without the SpeedFix and the game runs at 30.
pub fn speedfix_args(
    enabled: bool,
    module: &str,
    version: &str,
    game: &Path,
    root: &Path,
    output: &Path,
    source_changed: bool,
) -> (Vec<String>, Option<String>) {
    if !enabled || module != "main" || !matches!(version, "3.0.2" | "3.0.3") {
        return (Vec::new(), None);
    }
    match find_speedfix_patch(game, root, output, version, source_changed) {
        Some(patch) => (
            vec!["--variant".to_owned(), patch.display().to_string()],
            None,
        ),
        None => (
            Vec::new(),
            Some(
                "SpeedFix is on but no speedfix_main.pchtxt was found (game folder, \
                 exefs/, private/mods_cache): building without it, the game will run at 30 fps"
                    .to_owned(),
            ),
        ),
    }
}

/// Happy Home Paradise's add-on index (`01006F80023273E8`): the game mounts it as `DLC01:`
/// from this index only. 0.11 and 0.12.0 prepared it as `aoc/1`, so 1 is read as this one.
pub const HAPPY_HOME_INDEX: i32 = 1000;

/// True when `dir/Model` is a folder with something in it: Happy Home Paradise needs its
/// `Model` folder directly inside, or the game takes the add-on for owned and does not find
/// its files.
fn has_model(dir: &Path) -> bool {
    std::fs::read_dir(dir.join("Model"))
        .map(|mut it| it.next().is_some())
        .unwrap_or(false)
}

/// True when both paths name the same folder and neither is a link of its own (a link is
/// replaced, never written through).
fn same_aoc_folder(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => {
            ca == cb && !crate::platform::is_dir_link(a) && !crate::platform::is_dir_link(b)
        }
        _ => false,
    }
}

/// The native spelling of `path`: `std::fs` and most Windows APIs accept `/`, but the `cmd`
/// builtin `mklink` reads a `/` inside the junction path as an option and fails (issue #500).
fn native_path(path: &Path) -> PathBuf {
    path.components().collect()
}

/// The output's whole `aoc/` link of an older preparation: removed, not written through.
fn reset_out_aoc(aoc: &Path) -> Result<()> {
    if crate::platform::is_dir_link(aoc) {
        crate::platform::unlink_dir(aoc)?;
    }
    Ok(())
}

/// Moves `dst` aside as `<name>.old`, then `.old-2`, ... so a folder that was there is kept
/// (`aoc/<n>.old` folders are not counted as add-ons).
fn keep_aside(dst: &Path) -> Result<Option<PathBuf>> {
    if std::fs::symlink_metadata(dst).is_err() {
        return Ok(None);
    }
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    let name = dst
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut old = parent.join(format!("{name}.old"));
    let mut k = 2u32;
    while std::fs::symlink_metadata(&old).is_ok() {
        old = parent.join(format!("{name}.old-{k}"));
        k += 1;
    }
    std::fs::rename(dst, &old)?;
    Ok(Some(old))
}

/// Stages the game folder's add-ons (`aoc/<n>`) into the build folder's `aoc/`, giving Happy
/// Home Paradise its index (1000): `aoc/1` and an add-on of unknown index are read as 1000.
/// Nothing in the game folder's `aoc/` is deleted (each add-on is linked, never moved), a bad
/// `aoc/1000` (no `Model/` directly inside) does not hide a good `aoc/1`, and a folder that was
/// already in the output is kept as `<n>.old`.
pub fn prepare_addons(game_aoc: &Path, out_aoc: &Path) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    if same_aoc_folder(game_aoc, out_aoc) {
        return Ok(warnings);
    }
    reset_out_aoc(out_aoc)?;
    let Ok(entries) = std::fs::read_dir(game_aoc) else {
        return Ok(warnings);
    };

    struct Source {
        path: PathBuf,
        index: Option<i32>, // `None`: unknown, read as 1000
        rank: u8,           // aoc/<n> first, then an unknown one, then aoc/1
    }
    let mut sources = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.is_empty() || name.contains(".old") {
            continue;
        }
        let numeric = name.bytes().all(|b| b.is_ascii_digit());
        let index = if numeric && name.len() <= 4 {
            name.parse::<i32>().ok().filter(|i| *i > 0)
        } else {
            None
        };
        let rank = if name == "1" {
            2
        } else if index.is_some() {
            0
        } else {
            1
        };
        // aoc/1000 comes before aoc/1, so a good 1000 wins when both exist.
        let index = index.filter(|i| *i != 1);
        sources.push(Source { path, index, rank });
    }
    sources.sort_by(|a, b| a.rank.cmp(&b.rank).then_with(|| a.path.cmp(&b.path)));

    let mut chosen: BTreeMap<i32, PathBuf> = BTreeMap::new();
    for src in sources {
        let target = src.index.unwrap_or(HAPPY_HOME_INDEX);
        if chosen.contains_key(&target) {
            continue;
        }
        if target == HAPPY_HOME_INDEX && !has_model(&src.path) {
            warnings.push(format!(
                "aoc/{}: does not hold Happy Home Paradise's Model folder directly inside; \
                 it is left out (its files are not deleted)",
                src.path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ));
            continue;
        }
        chosen.insert(target, src.path);
    }

    std::fs::create_dir_all(out_aoc)?;
    let out_aoc = native_path(out_aoc);
    for (index, src) in chosen {
        let dst = out_aoc.join(index.to_string());
        let src = native_path(&src);
        if crate::platform::is_dir_link(&dst)
            && std::fs::canonicalize(&dst).ok() == std::fs::canonicalize(&src).ok()
        {
            continue; // already in place
        }
        let old = keep_aside(&dst)?;
        if let Err(error) = crate::platform::link_dir(&src, &dst) {
            if let Some(old) = old {
                let _ = std::fs::rename(&old, &dst);
            }
            return Err(error);
        }
    }
    Ok(warnings)
}

/// The Rust game stage: links ExeFS/RomFS/AOC, extracts flat NSO images (`nso2bin`), and
/// installs/removes opted-in fan mods.
pub fn rust_game(req: &Request, root: &Path) -> Result<Vec<String>> {
    let stage = Stage::Game;
    let exefs = req.out.join("exefs");
    let romfs = req.out.join("extract/romfs");
    let aoc = req.out.join("aoc");
    let src_file = req.out.join("game_source.txt");
    let old = std::fs::read_to_string(&src_file)
        .ok()
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let real_exefs = exefs.is_dir() && !crate::platform::is_dir_link(&exefs);
    let source_changed =
        (!old.is_empty() && Path::new(&old) != req.game.root) || (old.is_empty() && real_exefs);
    if source_changed {
        if real_exefs {
            return Err(stage_err(
                stage,
                format!(
                    "{} holds a game imported into it: give the game folder its own --out folder",
                    req.out.display()
                ),
            ));
        }
        let old_patch = req.out.join("speedfix_main.pchtxt");
        if let Ok(stat) = std::fs::metadata(&old_patch) {
            if let Ok(mtime) = stat.modified().and_then(|t| {
                t.duration_since(std::time::UNIX_EPOCH)
                    .map_err(std::io::Error::other)
            }) {
                let _ = crate::platform::atomic_write(
                    &req.out.join(".speedfix-old-patch"),
                    format!("{} {}\n", mtime.as_nanos(), stat.len()).as_bytes(),
                );
            }
        }
        for d in ["analysis", "gen", "spirv", "shaders_extracted"] {
            let _ = std::fs::remove_dir_all(req.out.join(d));
        }
        let _ = std::fs::remove_file(req.out.join("version.ini"));
    }

    crate::platform::link_dir(&req.game.exefs, &exefs)?;
    crate::platform::link_dir(&req.game.romfs, &romfs)?;
    let game_aoc = req.game.root.join("aoc");
    let mut warnings = Vec::new();
    if !req.game.aoc.is_empty() && game_aoc.is_dir() {
        warnings.extend(prepare_addons(&game_aoc, &aoc)?);
    } else if crate::platform::is_dir_link(&aoc) {
        crate::platform::unlink_dir(&aoc)?;
    }
    crate::platform::atomic_write(
        &src_file,
        format!("{}\n", req.game.root.display()).as_bytes(),
    )?;

    let analysis = req.out.join("analysis");
    std::fs::create_dir_all(&analysis)?;
    for m in ["main", "sdk", "subsdk0"] {
        let nso = exefs.join(m);
        let out_bin = analysis.join(format!("{m}.bin"));
        if !out_bin.is_file() || mtime_newer(&nso, &out_bin) {
            crate::nso2bin::write(&nso, &out_bin)?;
        }
    }

    warnings.extend(install_mods(
        &req.out,
        &romfs,
        &req.game.root,
        root,
        req.fan_mods.ptbr,
        &[],
    )?);
    Ok(warnings)
}

/// The Rust version stage: reads `exefs/main`'s build id, matches `games/acnh/versions.txt`,
/// and writes `<out>/version.ini`.
pub fn rust_version(req: &Request, root: &Path) -> Result<()> {
    let exefs = req.out.join("exefs");
    let bid = crate::nso::read_build_id(&exefs.join("main"))?;
    let mut known: Option<(String, String)> = None;
    if let Ok(table) = std::fs::read_to_string(root.join("games/acnh/versions.txt")) {
        for line in table.lines() {
            let code = line.split('#').next().unwrap_or("");
            let mut parts = code.split_whitespace();
            if let (Some(id), Some(ver), Some(hooks)) = (parts.next(), parts.next(), parts.next()) {
                if id.eq_ignore_ascii_case(&bid) {
                    known = Some((ver.to_owned(), hooks.to_owned()));
                    break;
                }
            }
        }
    }
    let game_ini = std::fs::canonicalize(&exefs)
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("game.ini")))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| Config::parse(&s).ok());
    let tv = game_ini
        .as_ref()
        .filter(|c| {
            c.get("build_id")
                .is_none_or(|b| b.eq_ignore_ascii_case(&bid))
        })
        .and_then(|c| c.get("title_version"))
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(-1);

    let (version, hooks) = match known {
        Some(pair) => pair,
        None => {
            let ver = match crate::version::from_build_id(&bid) {
                Ok(v) => v.name().to_owned(),
                Err(_) if tv == 0 => "1.0.0".to_owned(),
                Err(_) if tv == (29 << 16) => "2.0.7".to_owned(),
                Err(_) if tv == (33 << 16) => "3.0.2".to_owned(),
                Err(_) if tv > 0 => format!("release {}", tv >> 16),
                Err(_) => "unknown".to_owned(),
            };
            (ver, "-".to_owned())
        }
    };

    let content = format!(
        "# Written by acnh_core::prepare: the version this folder holds and its build profile.\n\
         build_id = {bid}\n\
         version = {version}\n\
         title_version = {tv}\n\
         hooks = {hooks}\n"
    );
    crate::platform::atomic_write(&req.out.join("version.ini"), content.as_bytes())?;
    Ok(())
}
