//! `acnh-universal`: thin binary entry point delegating command parsing and exit codes to [`acnh_cli`].

#![forbid(unsafe_code)]

/// Forward command-line arguments (after `argv[0]`) to [`acnh_cli::run_process`] and exit with its
/// status code (`0` ok, `1` runtime/game error, `2` usage, `3..=6` save-sync conflict/lock/offline).
fn main() {
    std::process::exit(acnh_cli::run_process(std::env::args().skip(1).collect()));
}
