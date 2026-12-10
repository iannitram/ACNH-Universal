//! Cargo build script for `acnh-app`.
//!
//! Computes the 12-character build identifier (`ACNH_BUILD_ID`) for the About page, compiles the
//! Slint UI tree (`ui/main.slint`) with debug element names enabled in test/debug profiles, and
//! embeds the Windows application icon resource when targeting Windows.

mod build_id;

use std::path::Path;
use std::process::Command;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    set_build_id();
    // Debug builds (the tests) keep the element names Slint's testing backend looks buttons
    // up by (app/tests/launcher_layout.rs); a release build leaves them out.
    let config = slint_build::CompilerConfiguration::new()
        .with_debug_info(std::env::var("PROFILE").as_deref() == Ok("debug"));
    let config = match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        // The mobile software renderer does not build Slint's runtime image decoders.
        Ok("android" | "ios") => {
            config.embed_resources(slint_build::EmbedResourcesKind::EmbedForSoftwareRenderer)
        }
        _ => config,
    };
    slint_build::compile_with_config("ui/main.slint", config)?;
    Ok(())
}

/// `ACNH_BUILD_ID` for About: the release's `ACNH_SOURCE_COMMIT`, else `git rev-parse`, else
/// `dev` (a source package has no `.git`).
fn set_build_id() {
    println!("cargo:rerun-if-env-changed=ACNH_SOURCE_COMMIT");
    let source = std::env::var("ACNH_SOURCE_COMMIT").ok();
    let head = git(&["rev-parse", "--short=12", "HEAD"]);
    if head.is_some() {
        // A new commit or a branch switch moves HEAD or the branch it names. Only files that
        // exist are watched: a missing one would rerun this script (and Slint) on every build.
        let mut watched = vec![git(&["rev-parse", "--git-path", "HEAD"])];
        if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
            watched.push(git(&["rev-parse", "--git-path", &branch]));
        }
        for path in watched.into_iter().flatten() {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
            if path.is_file() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
    let id = build_id::pick(source.as_deref(), head.as_deref());
    println!("cargo:rustc-env=ACNH_BUILD_ID={id}");
}

/// One line of git's output, run in this crate's folder; `None` when git or the checkout is
/// missing.
fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let line = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (!line.is_empty()).then_some(line)
}
