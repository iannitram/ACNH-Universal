//! The file/folder pickers and `open_path`, as #509 left them: one request at a time, each answer
//! belongs to the request's id, and a screen never takes another's answer.

use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::Mutex;

use super::sys::*;
use crate::ffi::cstr_or_empty;
use crate::sync::LockExt;

/// The bookkeeping, with no SDL in it: the latest request's id, and its one answer.
struct PickBook {
    current: u32,
    done: bool,
    path: String,
}

impl PickBook {
    const fn new() -> Self {
        Self {
            current: 0,
            done: false,
            path: String::new(),
        }
    }

    /// A new request: the previous one is replaced, and the new id is never 0.
    fn begin(&mut self) -> u32 {
        self.done = false;
        loop {
            self.current = self.current.wrapping_add(1);
            if self.current != 0 {
                return self.current;
            }
        }
    }

    /// The answer to `id`, if that is still the request in flight; an older dialog's late answer
    /// is ignored.
    fn complete(&mut self, id: u32, path: String) {
        if id == self.current {
            self.done = true;
            self.path = path;
        }
    }

    /// `Some(path)` when `id` is over (an id that was replaced is over with nothing), `None` while
    /// it is still open. A ready answer is taken once.
    fn result(&mut self, id: u32) -> Option<String> {
        if id != self.current {
            return Some(String::new());
        }
        if !self.done {
            return None;
        }
        self.done = false;
        Some(self.path.clone())
    }
}

static PICK: Mutex<PickBook> = Mutex::new(PickBook::new());

fn file_url(path: &str) -> String {
    let p = std::path::Path::new(path);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    };
    let s = abs.to_string_lossy().replace('\\', "/");
    // A Windows drive letter needs the third slash (`file:///C:/...`); a Unix path already has it.
    if s.len() > 1 && s.as_bytes()[1] == b':' {
        format!("file:///{s}")
    } else {
        format!("file://{s}")
    }
}

/// The ZIP filter the folder picker offers; SDL keeps the pointer until its callback.
static ZIP_FILTER: SdlDialogFileFilter = SdlDialogFileFilter {
    name: c"ZIP".as_ptr(),
    pattern: c"zip".as_ptr(),
};

/// A per-extension filter, kept alive (SDL reads it after `pick_file` returns).
#[allow(dead_code)]
struct KeptFilter {
    _name: CString,
    _pattern: CString,
    filter: SdlDialogFileFilter,
}

// The boxes keep each filter at one address while the list grows: SDL holds the pointer until its callback.
#[allow(clippy::vec_box)]
static KEPT_FILTERS: Mutex<Vec<Box<KeptFilter>>> = Mutex::new(Vec::new());

fn keep_filter(extension: &str) -> *mut c_void {
    let name = CString::new(extension).unwrap_or_default();
    let pattern = CString::new(extension).unwrap_or_default();
    let filter = SdlDialogFileFilter {
        name: name.as_ptr(),
        pattern: pattern.as_ptr(),
    };
    // The CString buffers stay where they are when the struct moves; the box keeps both alive and
    // gives the filter a stable address for SDL.
    let mut kept = KEPT_FILTERS.lock_or_recover();
    // One filter for each extension, as the C++ kept: asking again reuses it.
    if let Some(found) = kept
        .iter()
        .find(|k| k._name.to_bytes() == extension.as_bytes())
    {
        return &found.filter as *const SdlDialogFileFilter as *mut c_void;
    }
    kept.push(Box::new(KeptFilter {
        _name: name,
        _pattern: pattern,
        filter,
    }));
    let last = kept.last().expect("just pushed");
    &last.filter as *const SdlDialogFileFilter as *mut c_void
}

fn show(kind: i32, title: &str, filter: *mut c_void, id: u32) {
    let title = CString::new(title).unwrap_or_default();
    let win = super::window::window();
    // SAFETY: a fresh properties id; the strings and filter outlive the call (the filter is kept
    // alive, the title is only read by SDL while the dialog is set up).
    let props = unsafe { SDL_CreateProperties() };
    // SAFETY: `props` is valid; pointers are null or valid as SDL documents.
    unsafe {
        SDL_SetPointerProperty(
            props,
            SDL_PROP_FILE_DIALOG_WINDOW_POINTER.as_ptr().cast(),
            win as *mut c_void,
        );
        SDL_SetStringProperty(
            props,
            SDL_PROP_FILE_DIALOG_TITLE_STRING.as_ptr().cast(),
            title.as_ptr(),
        );
        if !filter.is_null() {
            SDL_SetPointerProperty(
                props,
                SDL_PROP_FILE_DIALOG_FILTERS_POINTER.as_ptr().cast(),
                filter,
            );
            SDL_SetNumberProperty(
                props,
                SDL_PROP_FILE_DIALOG_NFILTERS_NUMBER.as_ptr().cast(),
                1,
            );
        }
        SDL_ShowFileDialogWithProperties(kind, Some(picked), id as usize as *mut c_void, props);
        SDL_DestroyProperties(props);
    }
}

/// SDL calls this with the request's id (as the userdata pointer) and the chosen path, if any.
extern "C" fn picked(userdata: *mut c_void, list: *const *const c_char, _filter: i32) {
    let id = userdata as usize as u32;
    let path = if list.is_null() {
        String::new()
    } else {
        // SAFETY: SDL passes a null-terminated array; only the first entry is read.
        let first = unsafe { *list };
        if first.is_null() {
            String::new()
        } else {
            // SAFETY: non-null and NUL-terminated; copied immediately.
            unsafe { CStr::from_ptr(first) }
                .to_string_lossy()
                .into_owned()
        }
    };
    PICK.lock_or_recover().complete(id, path);
}

/// Asks the player for a folder, or a `.zip` when `zip`: the answer arrives later, polled with
/// `pick_result` and this request's id.
#[no_mangle]
pub extern "C" fn acnh_platform_pick_path(zip: bool, title: *const c_char) -> u32 {
    let id = PICK.lock_or_recover().begin();
    let title = cstr_or_empty(title).to_string();
    super::run_on_main(move || {
        let filter = if zip {
            &ZIP_FILTER as *const SdlDialogFileFilter as *mut c_void
        } else {
            std::ptr::null_mut()
        };
        let kind = if zip {
            SDL_FILEDIALOG_OPENFILE
        } else {
            SDL_FILEDIALOG_OPENFOLDER
        };
        show(kind, &title, filter, id);
    });
    id
}

/// Asks the player for a single file with the given extension (e.g. an Amiibo `.bin`).
#[no_mangle]
pub extern "C" fn acnh_platform_pick_file(title: *const c_char, extension: *const c_char) -> u32 {
    let id = PICK.lock_or_recover().begin();
    let title = cstr_or_empty(title).to_string();
    let extension = cstr_or_empty(extension).to_string();
    super::run_on_main(move || {
        let filter = keep_filter(&extension);
        show(SDL_FILEDIALOG_OPENFILE, &title, filter, id);
    });
    id
}

/// Take the answer to request `id`, if it is over: true with `out` set to the path ("" when
/// cancelled or replaced by a later request). False while it is still open.
///
/// # Safety
/// `out` must be null or writable for `cap` bytes; `out_len` must be null or a writable size.
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_pick_result(
    id: u32,
    out: *mut c_char,
    cap: usize,
    out_len: *mut usize,
) -> bool {
    let Some(path) = PICK.lock_or_recover().result(id) else {
        return false;
    };
    let len = crate::platform::copy_str_to_buf(&path, out, cap);
    if !out_len.is_null() {
        // SAFETY: the caller passes a writable size pointer per the contract.
        unsafe { *out_len = len };
    }
    true
}

/// Shows `path` in the file manager.
///
/// # Safety
/// `path` must be null or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn acnh_platform_open_path(path: *const c_char) {
    let path = cstr_or_empty(path);
    let url = file_url(path);
    super::run_on_main(move || {
        let url = CString::new(url).unwrap_or_default();
        // SAFETY: `url` is NUL-terminated and lives for the call.
        unsafe { SDL_OpenURL(url.as_ptr()) };
    });
}

#[cfg(test)]
mod tests {
    use super::PickBook;

    #[test]
    fn picker_gives_one_answer_per_request() {
        let mut book = PickBook::new();
        let id = book.begin();
        assert!(id != 0);
        assert_eq!(book.result(id), None);
        book.complete(id, "/tmp/island".to_string());
        assert_eq!(book.result(id), Some("/tmp/island".to_string()));
        // Taken once: nothing more, and a second answer is ignored.
        assert_eq!(book.result(id), None);
        book.complete(id, "/tmp/again".to_string());
        assert_eq!(book.result(id), Some("/tmp/again".to_string()));
    }

    #[test]
    fn picker_ignores_an_unknown_id() {
        let mut book = PickBook::new();
        let id = book.begin();
        // Completing another id does nothing; asking about it says it is over with nothing.
        book.complete(id + 7, "/tmp/wrong".to_string());
        assert_eq!(book.result(id + 7), Some(String::new()));
        assert_eq!(book.result(id), None);
        book.complete(id, "/tmp/right".to_string());
        assert_eq!(book.result(id), Some("/tmp/right".to_string()));
    }

    #[test]
    fn picker_a_later_request_replaces_the_older() {
        let mut book = PickBook::new();
        let first = book.begin();
        let second = book.begin();
        assert_ne!(first, second);
        // The older dialog's late answer is dropped.
        book.complete(first, "/tmp/old".to_string());
        assert_eq!(book.result(first), Some(String::new()));
        assert_eq!(book.result(second), None);
        book.complete(second, "/tmp/new".to_string());
        assert_eq!(book.result(second), Some("/tmp/new".to_string()));
    }
}
