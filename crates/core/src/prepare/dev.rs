//! Maintainer & developer build-tooling commands (`acnh-universal dev`, `SPEC.md` M13).
//!
//! Pure-Rust replacements for legacy developer shell scripts: fetching and trimming the
//! pinned Zig cross-compiler (`fetch-zig`), verifying third-party SPDX notices and license
//! templates, and inspecting prepared build trees. Emits structured [`DevNote`] events rather than
//! writing to stdout/stderr directly (`tests/no_prints.rs`).

use super::*;
use crate::archive;
use crate::archive::Kind;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// A message a dev command raises for its caller to show: the library never prints.
pub enum DevNote {
    /// A line of progress, printed as it is.
    Line(String),
    /// A warning the user must act on, printed as `WARNING: <text>`.
    Warning(String),
    /// A GitHub Actions annotation, printed as `::warning::<text>` only under GITHUB_ACTIONS.
    Annotation(String),
}

/// The zig the preparation compiles the game's libraries with (`dev fetch-zig`'s pin).
pub const ZIG_VERSION: &str = "0.17.0";

const ZIG_HOSTS: [&str; 4] = [
    "x86_64-linux",
    "aarch64-linux",
    "x86_64-windows",
    "aarch64-macos",
];

/// `lib/libc/include`: the folders the targets' headers come from (gamelib.cpp).
const ZIG_KEEP_INCLUDE: [&str; 11] = [
    "aarch64-linux-any",
    "aarch64-linux-gnu",
    "aarch64-linux-musl",
    "x86-linux-any",
    "x86-linux-gnu",
    "x86_64-linux-musl",
    "any-linux-any",
    "any-windows-any",
    "any-darwin-any",
    "generic-glibc",
    "generic-musl",
];
const ZIG_DROP: [&str; 7] = [
    "doc",
    "lib/docs",
    "lib/libtsan",
    "lib/libc/wasi",
    "lib/libc/freebsd",
    "lib/libc/netbsd",
    "lib/libc/openbsd",
];
/// `--android`: android-arm64 alone (gamelib.cpp: aarch64-linux-musl, -nostdlib), without
/// Windows', macOS' and glibc's headers.
const ZIG_ANDROID_KEEP_INCLUDE: [&str; 4] = [
    "aarch64-linux-any",
    "aarch64-linux-musl",
    "any-linux-any",
    "generic-musl",
];
const ZIG_ANDROID_DROP: [&str; 3] = ["lib/libc/mingw", "lib/libc/darwin", "lib/libc/glibc"];

const DEFAULT_PACKAGES: [&str; 1] = ["acnh-runtime"];
const MIT_HOLDER: &str = "<year> <copyright holders>";
const TEMPLATE_FILES: [(&str, &str); 3] = [
    ("MIT", "MIT.txt"),
    ("Apache-2.0", "Apache-2.0.txt"),
    ("BSL-1.0", "BSL-1.0.txt"),
];
const OPERATORS: [&str; 3] = ["OR", "AND", "WITH"];

fn absolute_path(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn remove_dir_all_if_exists(path: &Path) -> Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn zig_ext(host: &str) -> Result<&'static str> {
    match host {
        "x86_64-windows" => Ok("zip"),
        "x86_64-linux" | "aarch64-linux" | "aarch64-macos" => Ok("tar.xz"),
        _ => Err(Error::Build(format!(
            "unknown host {host}: one of {}",
            ZIG_HOSTS.join(", ")
        ))),
    }
}

/// Fetch the zig of `host` into `dest`, trimmed and with its `sizes.txt`: what
/// `dev fetch-zig <host> <dest> [--android]` does.
pub fn dev_fetch_zig(host: &str, dest: &Path, android: bool) -> Result<()> {
    let ext = zig_ext(host)?;
    let base = format!("zig-{host}-{ZIG_VERSION}");
    let url = format!("https://ziglang.org/download/{ZIG_VERSION}/{base}.{ext}");
    let dest = absolute_path(dest)?;
    let archive_path = PathBuf::from(format!("{}.archive", dest.display()));
    if let Some(parent) = archive_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let kind = Kind::of(&url);
    let result = (|| -> Result<()> {
        super::tools::download_file(Stage::Tools, &url, &archive_path)?;
        install_zig_archive(&archive_path, kind, &dest, &base, android)
    })();
    let _ = std::fs::remove_file(&archive_path);
    result
}

/// Unpack a zig archive (the top folder `base`) into `dest`, trim it and write `sizes.txt`.
fn install_zig_archive(
    archive_path: &Path,
    kind: Kind,
    dest: &Path,
    base: &str,
    android: bool,
) -> Result<()> {
    let tmp = PathBuf::from(format!("{}.tmp", dest.display()));
    remove_dir_all_if_exists(&tmp)?;
    std::fs::create_dir_all(&tmp)?;
    archive::extract(kind, archive_path, &tmp, false)?;
    remove_dir_all_if_exists(dest)?;
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let unpacked = tmp.join(base);
    if !unpacked.is_dir() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(Error::Build(format!(
            "{}: no {base} folder in the archive",
            archive_path.display()
        )));
    }
    std::fs::rename(&unpacked, dest)?;
    let _ = std::fs::remove_dir_all(&tmp);
    trim_zig(dest, android)
}

/// Remove what no target uses, narrow `lib/libc/include` (all of it, or android alone), and
/// write `sizes.txt` beside it. The same choices as the old tool's `--trim` mode.
pub fn trim_zig(root: &Path, android: bool) -> Result<()> {
    let android_drop: &[&str] = if android { &ZIG_ANDROID_DROP } else { &[] };
    for rel in ZIG_DROP.iter().chain(android_drop.iter()) {
        remove_dir_all_if_exists(&root.join(rel))?;
    }
    let keep: &[&str] = if android {
        &ZIG_ANDROID_KEEP_INCLUDE
    } else {
        &ZIG_KEEP_INCLUDE
    };
    let include = root.join("lib/libc/include");
    for entry in std::fs::read_dir(&include)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if keep.iter().any(|kept| *kept == name) {
            continue;
        }
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    write_sizes(root)
}

/// Write `sizes.txt` again for an already unpacked zig (after its executable was signed):
/// what `dev fetch-zig --sizes <zig folder>` does.
pub fn dev_fetch_zig_sizes(root: &Path) -> Result<()> {
    write_sizes(&absolute_path(root)?)
}

/// `sizes.txt`: `"<size>\t<path>"` for every file (relative, '/' separated), sorted by path;
/// `sizes.txt` itself left out. The preparation's `check_toolchain` reads it.
fn write_sizes(root: &Path) -> Result<()> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, u64)>) -> Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                walk(root, &path, out)?;
            } else {
                let rel = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                if rel != "sizes.txt" {
                    out.push((rel, std::fs::metadata(&path)?.len()));
                }
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    files.sort_by(|left, right| left.0.cmp(&right.0));
    let mut text = format!(
        "# zig {ZIG_VERSION}, trimmed by acnh-universal dev fetch-zig: the size of each file\n"
    );
    for (rel, size) in files {
        text.push_str(&format!("{size}\t{rel}\n"));
    }
    std::fs::write(root.join("sizes.txt"), text)?;
    Ok(())
}

/// Build `spirv_harness` for `rid` into `dest`, reusing the tools stage's Ryubing fetch and
/// pin. Its messages go to `notes`.
pub fn dev_shader_tool(rid: &str, dest: &Path, notes: &mut dyn FnMut(DevNote)) -> Result<()> {
    let root = repo_root();
    let dest = absolute_path(dest)?;
    fetch_ryubing(&root, notes)?;
    let out = root
        .join("private/build")
        .join(format!("shader-tool-{rid}"));
    let project = root.join("tools/maxwell/spirv_harness/SpirvHarness.csproj");
    let mut args = vec![
        "publish".to_owned(),
        project.display().to_string(),
        "-c".to_owned(),
        "Release".to_owned(),
        "-r".to_owned(),
        rid.to_owned(),
        "-p:PublishAot=true".to_owned(),
        "-p:InvariantGlobalization=true".to_owned(),
        "-p:DebugType=none".to_owned(),
        "-p:StripSymbols=true".to_owned(),
        "-o".to_owned(),
        out.display().to_string(),
    ];
    if rid.contains("bionic") {
        args.push("-p:DisableUnsupportedError=true".to_owned());
        args.push("-p:PublishAotUsingRuntimePack=true".to_owned());
    }
    let dotnet = find_on_path("dotnet").ok_or_else(|| {
        Error::Build("the .NET 10 SDK is missing (dotnet is not on the PATH)".into())
    })?;
    let mut command = Command::new(dotnet);
    command.args(&args);
    // MSBuild takes environment variables as properties, names in any case: a release
    // workflow's VERSION (v0.11.0) became the packages' Version, which NuGet refused.
    for (key, _) in std::env::vars_os() {
        if let Some(key) = key.to_str() {
            let upper = key.to_ascii_uppercase();
            if matches!(
                upper.as_str(),
                "VERSION"
                    | "VERSIONPREFIX"
                    | "VERSIONSUFFIX"
                    | "PACKAGEVERSION"
                    | "CONFIGURATION"
                    | "PLATFORM"
            ) {
                command.env_remove(key);
            }
        }
    }
    command.env("DOTNET_CLI_TELEMETRY_OPTOUT", "1");
    let status = command
        .status()
        .map_err(|error| Error::Build(format!("cannot run dotnet: {error}")))?;
    if !status.success() {
        return Err(Error::Build(format!("dotnet publish failed ({status})")));
    }
    let exe = if rid.starts_with("win") {
        "spirv_harness.exe"
    } else {
        "spirv_harness"
    };
    let built = out.join(exe);
    if !built.is_file() {
        return Err(Error::Build(format!(
            "the shader translator was built but {exe} is missing ({})",
            built.display()
        )));
    }
    std::fs::create_dir_all(&dest)?;
    let target = dest.join(exe);
    std::fs::copy(&built, &target)?;
    copy_dotnet_notices(&root, rid, &dest, notes)?;
    Ok(())
}

/// The licence and third-party notices of .NET's NativeAOT runtime, compiled into the tool:
/// from the NuGet package ILC's response file says it was taken from
/// (`microsoft.netcore.app.runtime.nativeaot.<rid>/<version>`).
fn copy_dotnet_notices(
    repo: &Path,
    rid: &str,
    dest: &Path,
    notes: &mut dyn FnMut(DevNote),
) -> Result<()> {
    let rsp = repo
        .join("private/build/spirv_harness/obj/SpirvHarness/Release/net10.0")
        .join(rid)
        .join("native/spirv_harness.ilc.rsp");
    let packs = if rsp.is_file() {
        runtime_packs(&read_utf8_bom(&rsp)?)
    } else {
        BTreeSet::new()
    };
    let mut missing = Vec::new();
    if packs.len() != 1 {
        missing.push(format!(
            "one runtime package in {} ({} found)",
            rsp.display(),
            packs.len()
        ));
    }
    if missing.is_empty() {
        for pack in &packs {
            for (name, to) in [
                ("LICENSE.TXT", "LICENSE-dotnet.txt"),
                ("THIRD-PARTY-NOTICES.TXT", "THIRD-PARTY-NOTICES-dotnet.txt"),
            ] {
                let src = Path::new(pack).join(name);
                if src.is_file() {
                    std::fs::copy(&src, dest.join(to))?;
                    notes(DevNote::Line(format!("licence of .NET: {}", src.display())));
                } else {
                    missing.push(src.display().to_string());
                }
            }
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    if rid.starts_with("linux") {
        return Err(Error::Io(format!(
            "ERROR: .NET's licence texts were not found: {}",
            missing.join(", ")
        )));
    }
    notes(DevNote::Annotation(
        "the shader tool is packaged without .NET's licence texts".to_owned(),
    ));
    notes(DevNote::Warning(format!(
        ".NET's licence texts were not found, add them before a release: {}",
        missing.join(", ")
    )));
    Ok(())
}

/// Read a UTF-8 file, dropping the leading byte-order mark that `utf-8-sig` decoding strips.
fn read_utf8_bom(path: &Path) -> Result<String> {
    let text = std::fs::read_to_string(path)?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned())
}

/// The `microsoft.netcore.app.runtime.nativeaot.<rid>/<version>` folders named by `-r` or
/// `--reference` lines of an ILC response file: the same matches as the old tool's regex.
fn runtime_packs(text: &str) -> BTreeSet<String> {
    const MARKER: &str = "microsoft.netcore.app.runtime.nativeaot.";
    let mut packs = BTreeSet::new();
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        let rest = if lower.starts_with("--reference") {
            &line["--reference".len()..]
        } else if lower.starts_with("-r") {
            &line["-r".len()..]
        } else {
            continue;
        };
        let body = match rest.as_bytes() {
            [separator, ..] if *separator == b':' || *separator == b' ' => &rest[1..],
            _ => continue,
        };
        let body = body.strip_prefix('"').unwrap_or(body);
        if let Some(pack) = runtime_pack_in(body, MARKER) {
            packs.insert(pack);
        }
    }
    packs
}

/// The folder captured by the old regex from one response line's value, if any.
fn runtime_pack_in(body: &str, marker: &str) -> Option<String> {
    let lower = body.to_ascii_lowercase();
    let bytes = body.as_bytes();
    for (at, _) in lower.match_indices(marker) {
        if at < 2 || !matches!(bytes[at - 1], b'/' | b'\\') {
            continue;
        }
        let mut end = at + marker.len();
        let rid_start = end;
        while end < bytes.len() && !matches!(bytes[end], b'/' | b'\\') {
            end += 1;
        }
        if end == rid_start || end >= bytes.len() {
            continue;
        }
        end += 1;
        let version_start = end;
        while end < bytes.len() && !matches!(bytes[end], b'/' | b'\\') {
            end += 1;
        }
        if end == version_start || end >= bytes.len() {
            continue;
        }
        return Some(body[..end].to_owned());
    }
    None
}

/// Run `fetch` up to three times, reporting its error to `notes` and waiting 10 s then 20 s
/// between attempts. The wait is injected so tests do not sleep.
fn retry<T>(
    url: &str,
    mut fetch: impl FnMut() -> Result<T>,
    mut wait: impl FnMut(u64),
    notes: &mut dyn FnMut(DevNote),
) -> Result<T> {
    let mut attempt = 0u64;
    loop {
        match fetch() {
            Ok(value) => return Ok(value),
            Err(error) if attempt < 2 => {
                notes(DevNote::Line(format!("{url}: {error}, trying again")));
                attempt += 1;
                wait(10 * attempt);
            }
            Err(error) => return Err(error),
        }
    }
}

fn fetch_ryubing(root: &Path, notes: &mut dyn FnMut(DevNote)) -> Result<()> {
    let dest = root.join("private/third_party/ryubing");
    if dest.join("Ryujinx.sln").exists() {
        return Ok(());
    }
    let url = format!("https://codeberg.org/Software_arch/Ryubing/archive/{RYUBING}.tar.gz");
    std::fs::create_dir_all(&dest)?;
    let tmp = PathBuf::from(format!("{}.download", dest.display()));
    let result = retry(
        &url,
        || super::tools::download_file(Stage::Tools, &url, &tmp),
        |seconds| std::thread::sleep(std::time::Duration::from_secs(seconds)),
        notes,
    );
    let result = result.and_then(|()| {
        crate::archive::extract(crate::archive::Kind::of(&url), &tmp, &dest, true)
            .map_err(|error| super::tools::stage_err(Stage::Tools, error))
    });
    let _ = std::fs::remove_file(&tmp);
    result
}

/// The licence notices of the Rust crates linked into `packages` for `target`, in `out`: the
/// `dev rust-licenses` command, byte-identical to the old script's output.
pub fn dev_rust_licenses(out: &Path, target: &str, packages: &[String]) -> Result<()> {
    let roots = if packages.is_empty() {
        DEFAULT_PACKAGES
            .iter()
            .map(|name| (*name).to_owned())
            .collect()
    } else {
        packages.to_vec()
    };
    let root = repo_root();
    let mut tree = String::new();
    for package in &roots {
        tree.push_str(&run_cargo(
            &root,
            &[
                "tree",
                "-p",
                package,
                "--target",
                target,
                "-e",
                "normal",
                "--prefix",
                "none",
                "--format",
                "{p}",
                "--offline",
            ],
        )?);
    }
    let meta = run_cargo(&root, &["metadata", "--offline", "--format-version", "1"])?;
    let meta: Value = serde_json::from_str(&meta)
        .map_err(|error| Error::Build(format!("cargo metadata: {error}")))?;
    write_licences(
        out,
        target,
        &roots,
        &tree,
        &meta,
        &root.join("tools/licence-templates"),
    )
}

fn run_cargo(root: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("cargo")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|error| Error::Build(format!("cannot run cargo: {error}")))?;
    if !output.status.success() {
        return Err(Error::Build(format!(
            "cargo {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Write the notice folder and list from `cargo tree`'s crates (`tree`) and `cargo metadata`'s
/// packages, using the licence `templates`.
fn write_licences(
    out: &Path,
    target: &str,
    roots: &[String],
    tree: &str,
    meta: &Value,
    templates: &Path,
) -> Result<()> {
    let mut wanted = BTreeSet::new();
    for line in tree.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 && parts[1].starts_with('v') {
            wanted.insert((parts[0].to_owned(), parts[1][1..].to_owned()));
        }
    }
    if wanted.is_empty() {
        return Err(Error::Build(
            "rust_licenses: cargo tree listed no crates".into(),
        ));
    }
    let packages = meta
        .get("packages")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Build("rust_licenses: cargo metadata has no packages".into()))?;
    let mut by_id: BTreeMap<(String, String), &Value> = BTreeMap::new();
    for package in packages {
        let name = package
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let version = package
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        by_id.entry((name, version)).or_insert(package);
    }
    std::fs::create_dir_all(out.join("rust"))?;
    let mut lines = vec![
        format!(
            "The Rust crates linked into this build ({target}: {}), with their licences.",
            roots.join(", ")
        ),
        "Each crate's licence texts are in rust/<crate>-<version>/.".to_owned(),
        String::new(),
    ];
    let mut missing = Vec::new();
    for (name, version) in &wanted {
        let Some(package) = by_id.get(&(name.clone(), version.clone())) else {
            missing.push(format!("{name} {version} (not in cargo metadata)"));
            continue;
        };
        let expression = package
            .get("license")
            .and_then(Value::as_str)
            .unwrap_or_default();
        lines.push(format!(
            "{name} {version} {}",
            if expression.is_empty() {
                "(see its licence file)"
            } else {
                expression
            }
        ));
        if name.starts_with("acnh-") {
            continue;
        }
        let manifest = package
            .get("manifest_path")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let folder = Path::new(manifest)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        let dest = out.join("rust").join(format!("{name}-{version}"));
        if copy_texts(package, folder, &dest)? {
            continue;
        }
        let all = terms(expression);
        let chosen: Vec<&str> = all
            .iter()
            .copied()
            .filter(|term| template_file(term).is_some())
            .collect();
        let choice = expression.contains(" OR ") || expression.contains('/');
        if !chosen.is_empty() && (choice || chosen.len() == all.len()) {
            write_template_texts(package, &chosen, &dest, templates)?;
            continue;
        }
        if !expression.is_empty() && all.iter().any(|term| term.starts_with("LicenseRef-Slint")) {
            continue;
        }
        missing.push(format!("{name} {version}"));
    }
    let mut text = String::new();
    for line in &lines {
        text.push_str(line);
        text.push('\n');
    }
    write_text(&out.join("rust-crates.txt"), &text)?;
    if !missing.is_empty() {
        return Err(Error::Build(format!(
            "rust_licenses: no licence text for: {}",
            missing.join(", ")
        )));
    }
    Ok(())
}

fn copy_texts(package: &Value, folder: &Path, dest: &Path) -> Result<bool> {
    let mut found: BTreeMap<String, PathBuf> = BTreeMap::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if is_notice(&name) && is_file(&path) {
            found.entry(name).or_insert(path);
        }
    }
    if let Some(license_file) = package.get("license_file").and_then(Value::as_str) {
        let extra = folder.join(license_file);
        if is_file(&extra) {
            let name = extra
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            found.entry(name).or_insert(extra);
        }
    }
    let reuse = folder.join("LICENSES");
    if reuse.is_dir() {
        for entry in std::fs::read_dir(&reuse)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if is_file(&path) {
                found.entry(format!("LICENSES-{name}")).or_insert(path);
            }
        }
    }
    if found.is_empty() {
        return Ok(false);
    }
    std::fs::create_dir_all(dest)?;
    for (name, source) in &found {
        let target = if name.ends_with(".txt") {
            name.clone()
        } else {
            format!("{name}.txt")
        };
        std::fs::copy(source, dest.join(target))?;
    }
    Ok(true)
}

fn write_template_texts(
    package: &Value,
    chosen: &[&str],
    dest: &Path,
    templates: &Path,
) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    for term in chosen {
        let term = *term;
        let file = template_file(term).unwrap_or_default();
        let mut text = read_text(&templates.join(file))?;
        if term == "MIT" {
            text = text.replace(MIT_HOLDER, &holders(package));
        }
        write_text(&dest.join(format!("LICENSE-{term}.txt")), &text)?;
    }
    Ok(())
}

fn template_file(term: &str) -> Option<&'static str> {
    TEMPLATE_FILES
        .iter()
        .find_map(|(name, file)| (*name == term).then_some(*file))
}

fn is_notice(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.starts_with("LICENSE")
        || upper.starts_with("LICENCE")
        || upper.starts_with("COPYING")
        || upper.starts_with("NOTICE")
        || upper.starts_with("UNLICENSE")
}

fn is_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.is_file())
        .unwrap_or(false)
}

/// The licence identifiers in an expression (`MIT OR Apache-2.0`, `MIT/Apache-2.0`, ...).
fn terms(expression: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut start = None;
    for (index, ch) in expression.char_indices() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '+' | '-') {
            start.get_or_insert(index);
        } else if let Some(begin) = start.take() {
            found.push(&expression[begin..index]);
        }
    }
    if let Some(begin) = start {
        found.push(&expression[begin..]);
    }
    found
        .into_iter()
        .filter(|term| !OPERATORS.contains(term))
        .collect()
}

/// The MIT text's copyright holders: the Cargo.toml authors' names, without their e-mail.
fn holders(package: &Value) -> String {
    let mut names = Vec::new();
    if let Some(authors) = package.get("authors").and_then(Value::as_array) {
        for author in authors {
            if let Some(author) = author.as_str() {
                let name = without_angle(author);
                let name = name.trim();
                if !name.is_empty() {
                    names.push(name.to_owned());
                }
            }
        }
    }
    if names.is_empty() {
        let name = package
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        format!("the authors of {name}")
    } else {
        names.join(", ")
    }
}

fn without_angle(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        if let Some(offset) = rest[start..].find('>') {
            out.push_str(&rest[..start]);
            rest = &rest[start + offset + 1..];
        } else {
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Text read as UTF-8 with universal newlines: CRLF and CR read as LF.
fn read_text(path: &Path) -> Result<String> {
    let text = std::fs::read_to_string(path)?;
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

/// Text written as UTF-8, but writes LF on every OS:
/// release files are LF everywhere, so no platform newline is ever substituted.
fn write_text(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("acnh-dev-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tar_xz(entries: &[(String, &'static [u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (name, data) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, name, *data).unwrap();
        }
        let raw = builder.into_inner().unwrap();
        let mut xz = Vec::new();
        lzma_rs::xz_compress(&mut std::io::Cursor::new(&raw[..]), &mut xz).unwrap();
        xz
    }

    fn include_names(root: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(root.join("lib/libc/include"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_zig_archive_is_trimmed_to_the_android_and_full_sets() {
        let dir = temp("zig");
        let base = "zig-x86_64-linux-0.17.0";
        let entry = |path: &str| format!("{base}/{path}");
        let entries: Vec<(String, &'static [u8])> = vec![
            (entry("zig"), b"exe"),
            (entry("LICENSE"), b"mit"),
            (entry("doc/drop.txt"), b"d"),
            (entry("lib/docs/drop.txt"), b"d"),
            (entry("lib/libtsan/drop.txt"), b"d"),
            (entry("lib/libc/wasi/drop.txt"), b"d"),
            (entry("lib/libc/mingw/keep.h"), b"m"),
            (entry("lib/libc/darwin/keep.h"), b"d"),
            (entry("lib/libc/glibc/keep.h"), b"g"),
            (entry("lib/libc/include/aarch64-linux-any/keep.h"), b"a"),
            (entry("lib/libc/include/aarch64-linux-musl/keep.h"), b"m"),
            (entry("lib/libc/include/any-linux-any/keep.h"), b"l"),
            (entry("lib/libc/include/generic-musl/keep.h"), b"g"),
            (entry("lib/libc/include/generic-glibc/keep.h"), b"g"),
            (entry("lib/libc/include/x86_64-linux-musl/keep.h"), b"x"),
            (entry("lib/libc/include/x86_64-linux-gnu/drop.h"), b"x"),
        ];
        let archive_path = dir.join("fake.tar.xz");
        std::fs::write(&archive_path, tar_xz(&entries)).unwrap();

        let android = dir.join("android");
        install_zig_archive(&archive_path, Kind::TarXz, &android, base, true).unwrap();
        assert!(android.join("zig").is_file());
        assert!(android.join("LICENSE").is_file());
        for gone in [
            "doc",
            "lib/docs",
            "lib/libtsan",
            "lib/libc/wasi",
            "lib/libc/mingw",
            "lib/libc/darwin",
            "lib/libc/glibc",
        ] {
            assert!(!android.join(gone).exists(), "{gone} should be dropped");
        }
        assert_eq!(
            include_names(&android),
            vec![
                "aarch64-linux-any",
                "aarch64-linux-musl",
                "any-linux-any",
                "generic-musl",
            ]
        );
        let sizes = std::fs::read_to_string(android.join("sizes.txt")).unwrap();
        assert!(sizes.starts_with(&format!(
            "# zig {ZIG_VERSION}, trimmed by acnh-universal dev fetch-zig: the size of each file\n"
        )));
        let lines: Vec<&str> = sizes.lines().skip(1).collect();
        let relations: Vec<&str> = lines
            .iter()
            .map(|line| line.split_once('\t').unwrap().1)
            .collect();
        assert_eq!(
            relations,
            vec![
                "LICENSE",
                "lib/libc/include/aarch64-linux-any/keep.h",
                "lib/libc/include/aarch64-linux-musl/keep.h",
                "lib/libc/include/any-linux-any/keep.h",
                "lib/libc/include/generic-musl/keep.h",
                "zig",
            ]
        );
        for line in &lines {
            let (size, rel) = line.split_once('\t').unwrap();
            assert_eq!(
                size,
                std::fs::metadata(android.join(rel))
                    .unwrap()
                    .len()
                    .to_string(),
                "{rel}"
            );
        }
        assert!(!sizes.lines().any(|line| line.ends_with("\tsizes.txt")));

        let full = dir.join("full");
        install_zig_archive(&archive_path, Kind::TarXz, &full, base, false).unwrap();
        let names = include_names(&full);
        assert!(names.contains(&"generic-glibc".to_owned()));
        assert!(names.contains(&"x86_64-linux-musl".to_owned()));
        assert!(!names.contains(&"x86_64-linux-gnu".to_owned()));
        assert!(full.join("lib/libc/mingw/keep.h").is_file());
        assert!(full.join("lib/libc/darwin/keep.h").is_file());
        assert!(full.join("lib/libc/glibc/keep.h").is_file());
        assert!(!full.join("lib/libc/wasi").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_zig_sizes_can_be_written_again() {
        let dir = temp("zig-sizes");
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join("zig"), b"exe").unwrap();
        std::fs::write(dir.join("lib/a.txt"), b"abc").unwrap();
        dev_fetch_zig_sizes(&dir).unwrap();
        let sizes = std::fs::read_to_string(dir.join("sizes.txt")).unwrap();
        assert!(sizes.starts_with(&format!(
            "# zig {ZIG_VERSION}, trimmed by acnh-universal dev fetch-zig: the size of each file\n"
        )));
        assert_eq!(
            sizes.lines().skip(1).collect::<Vec<_>>(),
            vec!["3\tlib/a.txt", "3\tzig"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn dotnet_rsp(repo: &Path, rid: &str) -> PathBuf {
        let native = repo
            .join("private/build/spirv_harness/obj/SpirvHarness/Release/net10.0")
            .join(rid)
            .join("native");
        std::fs::create_dir_all(&native).unwrap();
        native.join("spirv_harness.ilc.rsp")
    }

    fn runtime_package(dir: &Path, version: &str) -> PathBuf {
        let pack = dir.join(format!(
            "packages/microsoft.netcore.app.runtime.nativeaot.linux-x64/{version}"
        ));
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::write(pack.join("LICENSE.TXT"), "dotnet licence\n").unwrap();
        std::fs::write(pack.join("THIRD-PARTY-NOTICES.TXT"), "dotnet notices\n").unwrap();
        pack
    }

    #[test]
    fn the_dotnet_notices_come_from_the_one_runtime_package() {
        let dir = temp("dotnet-one");
        let repo = dir.join("repo");
        let rid = "linux-x64";
        let pack = runtime_package(&dir, "10.0.0");
        let rsp = dotnet_rsp(&repo, rid);
        std::fs::write(
            &rsp,
            format!(
                "\u{feff}--reference \"{}/runtimes/linux-x64/native/\"\n\
                 -r:/opt/dotnet/packs/Microsoft.NETCore.App.Runtime.linux-x64/9.9.9/\n",
                pack.display()
            ),
        )
        .unwrap();
        let dest = dir.join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        copy_dotnet_notices(&repo, rid, &dest, &mut |_| {}).unwrap();
        assert_eq!(
            std::fs::read_to_string(dest.join("LICENSE-dotnet.txt")).unwrap(),
            "dotnet licence\n"
        );
        assert_eq!(
            std::fs::read_to_string(dest.join("THIRD-PARTY-NOTICES-dotnet.txt")).unwrap(),
            "dotnet notices\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_runtime_package_fails_on_linux() {
        let dir = temp("dotnet-none");
        let repo = dir.join("repo");
        let rid = "linux-x64";
        let rsp = dotnet_rsp(&repo, rid);
        std::fs::write(
            &rsp,
            "-r:/opt/dotnet/packs/Microsoft.NETCore.App.Runtime.linux-x64/9.9.9/\n",
        )
        .unwrap();
        let dest = dir.join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        let error = copy_dotnet_notices(&repo, rid, &dest, &mut |_| {}).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("ERROR: .NET's licence texts were not found:"),
            "{message}"
        );
        assert!(message.contains("(0 found)"), "{message}");
        assert!(!dest.join("LICENSE-dotnet.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_runtime_packages_fail_on_linux_and_warn_elsewhere() {
        let dir = temp("dotnet-two");
        let repo = dir.join("repo");
        let first = runtime_package(&dir, "10.0.0");
        let second = runtime_package(&dir, "10.0.1");
        let linux = dotnet_rsp(&repo, "linux-x64");
        std::fs::write(
            &linux,
            format!(
                "-r:\"{}/runtimes/linux-x64/native/\"\n-r:\"{}/runtimes/linux-x64/native/\"\n",
                first.display(),
                second.display()
            ),
        )
        .unwrap();
        let dest = dir.join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        let error = copy_dotnet_notices(&repo, "linux-x64", &dest, &mut |_| {}).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("(2 found)"), "{message}");
        assert!(!dest.join("LICENSE-dotnet.txt").exists());

        let windows = dotnet_rsp(&repo, "win-x64");
        std::fs::write(
            &windows,
            format!(
                "-r:\"{}/runtimes/linux-x64/native/\"\n-r:\"{}/runtimes/linux-x64/native/\"\n",
                first.display(),
                second.display()
            ),
        )
        .unwrap();
        let mut warned = Vec::new();
        copy_dotnet_notices(&repo, "win-x64", &dest, &mut |note| {
            if let DevNote::Warning(text) = note {
                warned.push(text);
            }
        })
        .unwrap();
        assert!(!dest.join("LICENSE-dotnet.txt").exists());
        assert!(
            warned
                .iter()
                .any(|text| text.contains("licence texts were not found")),
            "{warned:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_ryubing_download_retries_twice_then_succeeds() {
        let mut calls = 0;
        let mut waits = Vec::new();
        let mut retried = Vec::new();
        let value = retry(
            "https://example.invalid/ryubing.tar.gz",
            || {
                calls += 1;
                if calls < 3 {
                    Err(Error::Io(format!("attempt {calls} failed")))
                } else {
                    Ok("downloaded")
                }
            },
            |seconds| waits.push(seconds),
            &mut |note| {
                if let DevNote::Line(text) = note {
                    retried.push(text);
                }
            },
        )
        .unwrap();
        assert_eq!(value, "downloaded");
        assert_eq!(calls, 3);
        assert_eq!(waits, vec![10, 20]);
        assert!(
            retried.iter().any(|text| text.ends_with(", trying again")),
            "{retried:?}"
        );
    }

    #[test]
    fn the_licence_list_and_texts_follow_the_scripts_format() {
        let dir = temp("licences");
        let templates = dir.join("templates");
        std::fs::create_dir_all(&templates).unwrap();
        std::fs::write(
            templates.join("MIT.txt"),
            "MIT\n<year> <copyright holders>\n",
        )
        .unwrap();
        std::fs::write(templates.join("Apache-2.0.txt"), "Apache\n").unwrap();
        std::fs::write(templates.join("BSL-1.0.txt"), "BSL\n").unwrap();

        let with_text = dir.join("crates/with-text");
        std::fs::create_dir_all(&with_text).unwrap();
        std::fs::write(with_text.join("LICENSE"), "its own text\n").unwrap();
        std::fs::write(with_text.join("NOTICE.md"), "notice\n").unwrap();
        let templated = dir.join("crates/templated");
        std::fs::create_dir_all(&templated).unwrap();
        let own = dir.join("crates/acnh-core");
        std::fs::create_dir_all(&own).unwrap();

        let meta = serde_json::json!({
            "packages": [
                {
                    "name": "with-text",
                    "version": "1.2.3",
                    "license": "MIT",
                    "authors": ["Someone <someone@example.invalid>"],
                    "manifest_path": with_text.join("Cargo.toml").to_string_lossy(),
                },
                {
                    "name": "templated",
                    "version": "0.4.0",
                    "license": "MIT OR Apache-2.0",
                    "authors": ["Jane Doe <jane@example.invalid>", "<nobody@example.invalid>"],
                    "manifest_path": templated.join("Cargo.toml").to_string_lossy(),
                },
                {
                    "name": "acnh-core",
                    "version": "0.1.0",
                    "license": "MIT",
                    "authors": [],
                    "manifest_path": own.join("Cargo.toml").to_string_lossy(),
                },
            ],
        });
        let tree = "with-text v1.2.3\ntemplated v0.4.0\nacnh-core v0.1.0\n";
        let out = dir.join("out");
        write_licences(
            &out,
            "x86_64-unknown-linux-gnu",
            &["acnh-app".to_owned()],
            tree,
            &meta,
            &templates,
        )
        .unwrap();

        let list = std::fs::read_to_string(out.join("rust-crates.txt")).unwrap();
        let expected = concat!(
            "The Rust crates linked into this build (x86_64-unknown-linux-gnu: acnh-app), with their licences.\n",
            "Each crate's licence texts are in rust/<crate>-<version>/.\n",
            "\n",
            "acnh-core 0.1.0 MIT\n",
            "templated 0.4.0 MIT OR Apache-2.0\n",
            "with-text 1.2.3 MIT\n",
        );
        assert_eq!(list, expected);

        let copied = out.join("rust/with-text-1.2.3");
        assert_eq!(
            std::fs::read_to_string(copied.join("LICENSE.txt")).unwrap(),
            "its own text\n"
        );
        assert_eq!(
            std::fs::read_to_string(copied.join("NOTICE.md.txt")).unwrap(),
            "notice\n"
        );
        assert_eq!(
            std::fs::read_to_string(out.join("rust/templated-0.4.0/LICENSE-MIT.txt")).unwrap(),
            "MIT\nJane Doe\n"
        );
        assert_eq!(
            std::fs::read_to_string(out.join("rust/templated-0.4.0/LICENSE-Apache-2.0.txt"))
                .unwrap(),
            "Apache\n"
        );
        assert!(!out.join("rust/acnh-core-0.1.0").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn written_text_is_lf_on_every_os() {
        let dir = temp("lf");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("LICENSE.txt");
        write_text(&path, "first\nsecond\n").unwrap();
        let raw = std::fs::read(&path).unwrap();
        assert_eq!(raw, b"first\nsecond\n");
        assert!(!raw.contains(&b'\r'), "CRLF in release text: {raw:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_crate_without_a_text_fails_after_the_list_is_written() {
        let dir = temp("missing");
        let templates = dir.join("templates");
        std::fs::create_dir_all(&templates).unwrap();
        let crate_dir = dir.join("crates/closed");
        std::fs::create_dir_all(&crate_dir).unwrap();
        let meta = serde_json::json!({
            "packages": [{
                "name": "closed",
                "version": "9.9.9",
                "license": "Proprietary",
                "authors": [],
                "manifest_path": crate_dir.join("Cargo.toml").to_string_lossy(),
            }],
        });
        let out = dir.join("out");
        let failed = write_licences(
            &out,
            "x86_64-unknown-linux-gnu",
            &["acnh-app".to_owned()],
            "closed v9.9.9\n",
            &meta,
            &templates,
        );
        assert!(failed.is_err());
        assert!(std::fs::read_to_string(out.join("rust-crates.txt"))
            .unwrap()
            .contains("closed 9.9.9 Proprietary"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_tree_is_an_error() {
        let dir = temp("empty");
        let meta = serde_json::json!({ "packages": [] });
        let failed = write_licences(
            &dir.join("out"),
            "aarch64-linux-android",
            &["acnh-runtime".to_owned()],
            "",
            &meta,
            &dir,
        );
        assert!(failed.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn licence_terms_split_every_expression_form() {
        assert_eq!(terms("MIT OR Apache-2.0"), vec!["MIT", "Apache-2.0"]);
        assert_eq!(terms("MIT/Apache-2.0"), vec!["MIT", "Apache-2.0"]);
        assert_eq!(
            terms("LicenseRef-Slint-Royalty-free-2.0"),
            vec!["LicenseRef-Slint-Royalty-free-2.0"]
        );
        assert_eq!(terms(""), Vec::<&str>::new());
    }
}
