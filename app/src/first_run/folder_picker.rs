//! Native Linux directory chooser (`kdialog` / `zenity`) and Windows drive-root enumeration for
//! the first-run folder picker (`Step::PickFolder`).
//!
//! Kept outside `vm::first_run` so the setup state machine remains pure and deterministic in
//! headless unit tests while desktop builds can still offer the OS folder dialog when available.

use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
pub(super) fn pick_folder_native(start: &Path) -> Option<PathBuf> {
    let start_str = start.to_string_lossy().into_owned();
    if let Ok(out) = std::process::Command::new("kdialog")
        .args(["--getexistingdirectory", &start_str])
        .output()
    {
        if out.status.success() {
            let picked = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if !picked.is_empty() {
                return Some(PathBuf::from(picked));
            }
        }
    }
    let zenity_start = if start_str.ends_with('/') {
        start_str
    } else {
        format!("{start_str}/")
    };
    if let Ok(out) = std::process::Command::new("zenity")
        .args([
            "--file-selection",
            "--directory",
            &format!("--filename={zenity_start}"),
        ])
        .output()
    {
        if out.status.success() {
            let picked = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if !picked.is_empty() {
                return Some(PathBuf::from(picked));
            }
        }
    }
    None
}

#[cfg(not(target_os = "linux"))]
pub(super) fn pick_folder_native(_start: &Path) -> Option<PathBuf> {
    None
}

/// The drive roots (`A:\\` to `Z:\\`) `exists` accepts: what the Windows browser lists above a
/// drive root, so it can change drive.
pub(super) fn drive_roots(exists: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    ('A'..='Z')
        .map(|letter| PathBuf::from(format!("{letter}:\\")))
        .filter(|root| exists(root))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_roots_lists_the_existing_drives() {
        let roots = drive_roots(|p| p.to_string_lossy().starts_with(['C', 'D']));
        assert_eq!(roots, vec![PathBuf::from("C:\\"), PathBuf::from("D:\\")]);
    }
}
