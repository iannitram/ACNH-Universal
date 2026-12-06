use acnh_core::platform::{AppDirs, Os, Vars};
use std::path::{Path, PathBuf};

pub(super) fn add_steam(vars: &Vars, dirs: &AppDirs, folder: &Path) -> acnh_core::Result<()> {
    use acnh_core::steam;
    if Os::current() != Os::Linux {
        return Err(acnh_core::Error::Steam(
            "Steam setup is available on Linux devices".into(),
        ));
    }
    let exe = std::env::current_exe()?;
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    steam::add_launcher(
        vars,
        dirs,
        &exe,
        appimage.as_deref(),
        "Animal Crossing: New Horizons",
        Some(folder),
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
