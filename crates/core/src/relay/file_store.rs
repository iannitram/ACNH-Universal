//! The save-sync login as one private file under the launcher's data folder (macOS, issue
//! #431): the owner chose a file only their account can read over the login keychain, whose
//! item is tied to each self-signed build's code hash and so asks again after every update.
//!
//! The file is a JSON object `{ "<account>": "<secret>", ... }`. Every change writes a `0600`
//! temp file in the same folder, syncs it, and renames it over the target, so a crash leaves the
//! old file or the new one, never a half-written secret. The folder is made `0700` when it is
//! created. A file that does not read is an error that never carries its bytes.

use save_relay::creds::{CredentialStore, Secret};
use save_relay::{Error, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// The name of the login file under `AppDirs::data`.
pub const LOGIN_FILE: &str = "save-sync-login.json";

/// One change at a time within the process (the sign-in on one thread, a push on another).
static FILE_STORE_LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    FILE_STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// An error for the person, from what failed only: never the file's bytes or a secret.
fn store_error(what: &str) -> Error {
    Error::Credentials(format!("the save sync login file {what}"))
}

/// The save-relay login in one private file; the constructor takes its path, so tests pass a
/// temp path. `Debug` shows the path only.
pub struct FileStore {
    path: PathBuf,
}

impl std::fmt::Debug for FileStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileStore")
            .field("path", &self.path)
            .finish()
    }
}

impl FileStore {
    /// The store at `path` (usually `<data>/save-sync-login.json`).
    pub fn new(path: impl Into<PathBuf>) -> FileStore {
        FileStore { path: path.into() }
    }

    /// The file this store reads and writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn load(&self) -> Result<BTreeMap<String, String>> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| store_error("does not read")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(_) => Err(store_error("cannot be read")),
        }
    }

    fn save(&self, all: &BTreeMap<String, String>) -> Result<()> {
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        create_private_dir(parent)?;
        let bytes = serde_json::to_vec(all).map_err(|_| store_error("cannot be written"))?;
        crate::platform::atomic_write_with(&self.path, parent, |file| {
            use std::io::Write;
            file.write_all(&bytes)?;
            Ok(())
        })
        .map_err(|_| store_error("cannot be written"))
    }
}

/// Make `dir` if it is missing, with mode `0700` on Unix. An existing folder is left as it is.
fn create_private_dir(dir: &Path) -> Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .map_err(|_| store_error("folder cannot be made"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|_| store_error("folder cannot be made"))?;
    }
    Ok(())
}

impl CredentialStore for FileStore {
    fn get(&self, account: &str) -> Result<Option<Secret>> {
        let _one = lock();
        Ok(self.load()?.remove(account).map(Secret::new))
    }

    fn set(&self, account: &str, secret: &Secret) -> Result<()> {
        let _one = lock();
        let mut all = self.load()?;
        all.insert(account.to_owned(), secret.expose().to_owned());
        self.save(&all)
    }

    fn delete(&self, account: &str) -> Result<()> {
        let _one = lock();
        let mut all = self.load()?;
        if all.remove(account).is_none() {
            return Ok(());
        }
        if all.is_empty() {
            match std::fs::remove_file(&self.path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(_) => Err(store_error("cannot be removed")),
            }
        } else {
            self.save(&all)
        }
    }

    fn kind(&self) -> &'static str {
        "file"
    }
}

/// A file store with the old keychain behind it: reads come from the file first, and a secret
/// found only in the keychain is moved into the file once (the last keychain prompt on macOS)
/// and then deleted from the keychain. Writes go to the file only; deletes go to both, with a
/// keychain failure ignored. `kind()` is `"file"`.
pub struct MigratingStore<K: CredentialStore> {
    file: FileStore,
    keychain: K,
}

impl<K: CredentialStore> MigratingStore<K> {
    /// The file over the keychain (or, in tests, over any `CredentialStore`).
    pub fn new(file: FileStore, keychain: K) -> MigratingStore<K> {
        MigratingStore { file, keychain }
    }
}

impl<K: CredentialStore> CredentialStore for MigratingStore<K> {
    fn get(&self, account: &str) -> Result<Option<Secret>> {
        if let Some(secret) = self.file.get(account)? {
            return Ok(Some(secret));
        }
        let Some(secret) = self.keychain.get(account)? else {
            return Ok(None);
        };
        self.file.set(account, &secret)?;
        if self.keychain.delete(account).is_err() {
            // Best effort: the secret is in the file now. The value is never printed.
            log::warn!(
                "save sync: the login is now in the file, but the old keychain item could not be removed"
            );
        }
        Ok(Some(secret))
    }

    fn set(&self, account: &str, secret: &Secret) -> Result<()> {
        self.file.set(account, secret)
    }

    fn delete(&self, account: &str) -> Result<()> {
        // The keychain is best effort; the file is the store that matters now.
        let _ = self.keychain.delete(account);
        self.file.delete(account)
    }

    fn kind(&self) -> &'static str {
        "file"
    }
}
