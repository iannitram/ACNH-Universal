//! Build identifier selection shared between `app/build.rs` and `app/src/vm/about.rs`.
//!
//! Normalizes `ACNH_SOURCE_COMMIT` or `git rev-parse HEAD` to at most 12 lowercase ASCII
//! alphanumeric characters, falling back to `"dev"` when neither source provides a valid hash.

/// How many characters of a commit the build id keeps.
pub const BUILD_ID_LEN: usize = 12;

/// The build id About shows: the release's commit (`ACNH_SOURCE_COMMIT`) when it is set,
/// else this checkout's `HEAD`, else `dev`; lowercase letters and digits, at most 12 of them.
pub fn pick(source_commit: Option<&str>, git_head: Option<&str>) -> String {
    [source_commit, git_head]
        .into_iter()
        .flatten()
        .map(|commit| {
            commit
                .trim()
                .to_ascii_lowercase()
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .take(BUILD_ID_LEN)
                .collect::<String>()
        })
        .find(|id| !id.is_empty())
        .unwrap_or_else(|| "dev".to_owned())
}
