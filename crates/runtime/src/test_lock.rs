//! One crate-wide lock for the tests that read or write process environment variables or the
//! config state, so tests in different modules cannot see each other's globals.

use std::sync::{Mutex, MutexGuard, OnceLock};

static TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// Serialises every test that touches the process environment or the config state.
pub(crate) fn lock() -> MutexGuard<'static, ()> {
    TEST_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}
