// The launcher's build id, picked by `build.rs` and tested from `src/vm/about.rs`.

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
