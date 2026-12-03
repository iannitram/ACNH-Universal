//! Setting the process environment for both Rust (`std::env`) and the C++ runtime (`getenv`).
//!
//! On Windows `std::env::set_var` only calls `SetEnvironmentVariableW`: the CRT's `getenv`,
//! which the C++ runtime reads (`nvn_queue.cpp`, `nvn_framegen.cpp`, ...), keeps its own copy
//! and does not see it. `_putenv_s` updates both, as the C++ `config.cpp` did before the port.

#[cfg(windows)]
use std::ffi::{c_char, c_int, CString};

#[cfg(windows)]
extern "C" {
    fn _putenv_s(name: *const c_char, value: *const c_char) -> c_int;
}

/// Set `name` to `value` for Rust and for the C++ runtime's `getenv`.
pub fn set(name: &str, value: &str) {
    std::env::set_var(name, value);
    #[cfg(windows)]
    if let (Ok(name), Ok(value)) = (CString::new(name), CString::new(value)) {
        // SAFETY: both are NUL-terminated strings; `_putenv_s` copies them.
        unsafe {
            _putenv_s(name.as_ptr(), value.as_ptr());
        }
    }
}

/// Remove `name` from Rust's and from the C++ runtime's environment.
pub fn remove(name: &str) {
    std::env::remove_var(name);
    #[cfg(windows)]
    if let Ok(name) = CString::new(name) {
        // SAFETY: `name` is a NUL-terminated string; an empty value removes the variable.
        unsafe {
            _putenv_s(name.as_ptr(), c"".as_ptr());
        }
    }
}
