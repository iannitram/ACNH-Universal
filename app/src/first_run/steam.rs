//! Add to Steam: the first run's step 6 and Settings' Add to Steam row write the same shortcut
//! with artwork through this one call.

use acnh_core::platform::{AppDirs, Os, Vars};
use std::path::{Path, PathBuf};

/// Write the launcher's Steam shortcut with artwork (`steam::add_launcher`), the artwork from
/// the game folder's icon when `folder` has one. Linux (SteamOS included) and Windows only;
/// Steam must be closed (`steam::CLOSE_STEAM` otherwise).
pub(crate) fn add_steam(
    vars: &Vars,
    dirs: &AppDirs,
    folder: Option<&Path>,
) -> acnh_core::Result<()> {
    use acnh_core::steam;
    if !matches!(Os::current(), Os::Linux | Os::Windows) {
        return Err(acnh_core::Error::Steam(
            "Steam setup is available on Linux and Windows devices".into(),
        ));
    }
    let exe = std::env::current_exe()?;
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    steam::add_launcher(
        vars,
        dirs,
        &exe,
        appimage.as_deref(),
        crate::vm::settings::STEAM_NAME,
        folder,
        &steam::steam_running,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn steam_artwork_uses_the_size_for_each_library_slot() {
        let root = tempfile::tempdir().unwrap();
        // A generated icon keeps the test independent of where the executable lives.
        image::RgbaImage::from_pixel(64, 64, image::Rgba([10, 120, 200, 255]))
            .save(root.path().join("icon.png"))
            .unwrap();
        let images =
            acnh_core::artwork::build(Some(root.path()), &root.path().join("none.png")).unwrap();
        assert_eq!(images.len(), acnh_core::artwork::ALL.len());
        for (art, bytes) in images {
            let image =
                image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap();
            assert_eq!(
                (image.width(), image.height()),
                acnh_core::artwork::size(art)
            );
        }
    }
}
