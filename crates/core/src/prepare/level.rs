//! The level files a prepare writes beside a build, and the level a build for this CPU is
//! made at. The pure rule (`library_level`, `read_level`, `level_problem`, ...), shared with
//! the player and the launcher, is in `level_rule.rs`; this module adds what only the
//! preparation uses and re-exports the rest.

use std::path::Path;

#[path = "level_rule.rs"]
mod rule;

pub use rule::*;

/// The revision written to `rev.txt` beside a build (upstream's `kRevision`, `gamelib.cpp`).
pub const REVISION: u32 = 5;

/// The message the launcher's home page shows for a folder built on a newer CPU.
pub const PREPARE_AGAIN: &str = "This game folder's code was built on a computer with a newer processor than this one. Open the ACNH Universal launcher and choose Prepare again on its home page: the game's code is built again for this computer, the rest is kept.";

/// The level a build for a CPU at `host` is made at: x86-64-v3 for a v3 CPU (and where the
/// levels do not apply), x86-64-v2 below it. A folder is played where it is prepared.
pub fn build_level(host: u8) -> u8 {
    if host == NOT_X86 || host >= V3 {
        V3
    } else {
        V2
    }
}

/// Whether a build in `folder` was made at the level `host` asks for; a folder on another
/// level (or without `cpu.txt`, which names x86-64-v3) must be prepared again.
pub fn prepared_matches(folder: &Path, host: u8) -> bool {
    host == NOT_X86 || read_level(folder) == build_level(host)
}

/// Writes `cpu.txt` (`x86-64-v2`/`x86-64-v3`) and `rev.txt` (the revision, and the level too
/// for x86-64-v2, `a5993f9`) into a prepared folder. A v3 build's `rev.txt` is the revision
/// alone.
pub fn write_prepared_level(folder: &Path, level: u8, revision: u32) -> std::io::Result<()> {
    if level == NOT_X86 {
        return Ok(());
    }
    std::fs::create_dir_all(folder)?;
    std::fs::write(folder.join("cpu.txt"), format!("{}\n", level_name(level)))?;
    let rev = if level == V2 {
        format!("{revision} x86-64-v2\n")
    } else {
        format!("{revision}\n")
    };
    std::fs::write(folder.join("rev.txt"), rev)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exactly_x86_64_v2_is_level_two() {
        assert_eq!(library_level("x86-64"), V3);
        assert_eq!(library_level(""), V3);
        assert_eq!(library_level("x86-64-v2\n"), V2);
        assert_eq!(library_level("x86-64-v3"), V3);
    }

    #[test]
    fn a_cut_short_or_unknown_name_is_never_a_lower_level() {
        assert_eq!(library_level("x86-64-v2 "), V3);
        assert_eq!(library_level("v2"), V3);
        assert_eq!(library_level("x86-64-v2\r\n"), V2);
        assert_eq!(library_level("x86-64-v2\nextra"), V3);
    }

    #[test]
    fn a_cpu_that_lacks_anything_of_v3_builds_v2() {
        assert_eq!(build_level(V3), V3);
        assert_eq!(build_level(V2), V2);
        assert_eq!(build_level(V1), V2);
        assert_eq!(build_level(NOT_X86), V3);
        assert_eq!(detect_level(true, true), V3);
        assert_eq!(detect_level(false, true), V2);
        assert_eq!(detect_level(false, false), V1);
    }

    #[test]
    fn v2_needs_rev_txt_to_say_it_too() {
        assert!(rev_says_v2("5 x86-64-v2\n"));
        assert!(rev_says_v2("12 x86-64-v2"));
        assert!(!rev_says_v2("5\n"));
        assert!(!rev_says_v2(" x86-64-v2\n"));
        assert!(!rev_says_v2("5 x86-64-v3\n"));
        assert!(!rev_says_v2("5 x86-64-v2 \n"));
        // An older build over a v2 library: cpu.txt stays, rev.txt has the revision alone.
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("cpu.txt"), "x86-64-v2\n").unwrap();
        assert_eq!(read_level(temp.path()), V3);
        std::fs::write(temp.path().join("rev.txt"), "4\n").unwrap();
        assert_eq!(read_level(temp.path()), V3);
        std::fs::write(temp.path().join("rev.txt"), "5 x86-64-v2\n").unwrap();
        assert_eq!(read_level(temp.path()), V2);
    }

    #[test]
    fn a_newer_build_is_refused_with_the_upstream_wording() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("cpu.txt"), "x86-64-v3\n").unwrap();
        let why = level_problem(temp.path(), V2).expect("a v3 build is refused on a v2 CPU");
        assert!(why.starts_with("cpu: the library is built for x86-64-v3, this processor lacks "));
        assert!(level_problem(temp.path(), V3).is_none());

        write_prepared_level(temp.path(), V2, REVISION).unwrap();
        assert!(level_problem(temp.path(), V3).is_none());
        assert!(level_problem(temp.path(), V2).is_none());
        assert!(level_problem(temp.path(), NOT_X86).is_none());
    }

    #[test]
    fn a_folder_without_a_level_is_v3_and_does_not_match_a_v2_prepare() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(read_level(temp.path()), V3);
        assert!(prepared_matches(temp.path(), V3));
        assert!(!prepared_matches(temp.path(), V2));
    }

    #[test]
    fn preparing_writes_the_level_and_the_revision_beside_it() {
        let temp = tempfile::tempdir().unwrap();
        write_prepared_level(temp.path(), V2, 5).unwrap();
        assert_eq!(
            std::fs::read_to_string(temp.path().join("cpu.txt")).unwrap(),
            "x86-64-v2\n"
        );
        assert_eq!(
            std::fs::read_to_string(temp.path().join("rev.txt")).unwrap(),
            "5 x86-64-v2\n"
        );
        assert!(prepared_matches(temp.path(), V2));

        write_prepared_level(temp.path(), V3, 5).unwrap();
        assert_eq!(
            std::fs::read_to_string(temp.path().join("cpu.txt")).unwrap(),
            "x86-64-v3\n"
        );
        assert_eq!(
            std::fs::read_to_string(temp.path().join("rev.txt")).unwrap(),
            "5\n"
        );
        assert!(prepared_matches(temp.path(), V3));
    }
}
