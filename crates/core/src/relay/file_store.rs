//! Private JSON credential-file backend for `save-relay` (`macOS` login file `#431` and
//! `Android` app-sandbox credential file `#81`).
//!
//! # Why a Private File Alongside Keychains?
//!
//! - On **macOS**, self-signed / ad-hoc builds change code hash on every update, which causes
//!   macOS Login Keychain ACLs to re-prompt on every build; storing credentials in a `0600` file
//!   inside a `0700` user-owned folder (`<data>/save-sync-login.json`) avoids recurring prompts
//!   while [`MigratingStore`] performs a one-time migration out of the keychain.
//! - On **Android**, the app's private files directory (`Context.getFilesDir()`) is kernel-isolated
//!   per UID (`#81`); [`FileStore::android_app`] reuses this exact crash-safe JSON store without
//!   duplicating serialization, locking, or atomic-rename logic in `acnh-runtime`.
//!
//! # Crash & Leak Safety
//!
//! The file stores a JSON object `{ "<account>": "<secret>", ... }`. Every mutation acquires an
//! in-process [`Mutex`], stages a fresh `0600` temporary file in the same directory via
//! [`crate::platform::atomic_write_with`], flushes to disk, and atomically renames over the target
//! so a crash leaves either the previous file or the new file — never a truncated secret. Parse or
//! I/O failures report only *what* went wrong, never echoing raw bytes, paths, or tokens.

use save_relay::creds::{CredentialStore, Secret};
use save_relay::{Error, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// Default login filename under [`crate::platform::AppDirs::data`] on desktop (`macOS`).
pub const LOGIN_FILE: &str = "save-sync-login.json";

/// Serializes concurrent in-process reads/writes (e.g. UI sign-in thread vs. background push).
static FILE_STORE_LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    FILE_STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Private JSON file implementing [`CredentialStore`].
///
/// Use [`FileStore::new`] on desktop (`kind() == "file"`, deletes the file once the last account
/// is removed) and [`FileStore::android_app`] in the Android runtime (`kind() == "android-app-file"`).
/// `Debug` prints only `path`, never stored secrets.
pub struct FileStore {
    path: PathBuf,
    kind: &'static str,
    subject: &'static str,
    remove_when_empty: bool,
}

impl std::fmt::Debug for FileStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileStore")
            .field("path", &self.path)
            .finish()
    }
}

impl FileStore {
    /// Open the desktop login store at `path` (typically `<data>/save-sync-login.json`).
    pub fn new(path: impl Into<PathBuf>) -> FileStore {
        FileStore {
            path: path.into(),
            kind: "file",
            subject: "the save sync login file",
            remove_when_empty: true,
        }
    }

    /// Open the Android app-sandbox credential store at `path`
    /// (`<files>/save-relay-credentials.json`, `kind() == "android-app-file"`).
    pub fn android_app(path: impl Into<PathBuf>) -> FileStore {
        FileStore {
            path: path.into(),
            kind: "android-app-file",
            subject: "the app's credential file",
            remove_when_empty: false,
        }
    }

    /// Path of the JSON file backing this store.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Return the secret of the lexicographically first account starting with `prefix`, if any.
    ///
    /// Used on Android when retaining a Dropbox download token across "Turn off save sync".
    pub fn first_with_prefix(&self, prefix: &str) -> Result<Option<Secret>> {
        let _one = lock();
        Ok(self
            .load()?
            .into_iter()
            .find(|(account, _)| account.starts_with(prefix))
            .map(|(_, secret)| Secret::new(secret)))
    }

    /// Keep only entries whose account name appears in `accounts`, rewriting atomically if changed.
    ///
    /// An unreadable or corrupt file returns an error without modifying disk so callers can decide
    /// whether to call [`FileStore::remove`].
    pub fn retain(&self, accounts: &[&str]) -> Result<()> {
        let _one = lock();
        let mut all = self.load()?;
        let before = all.len();
        all.retain(|account, _| accounts.contains(&account.as_str()));
        if all.len() == before {
            return Ok(());
        }
        self.write_or_clear(&all)
    }

    /// Unconditionally remove the entire credential file (treating `NotFound` as success).
    pub fn remove(&self) -> Result<()> {
        let _one = lock();
        self.remove_unlocked()
    }

    fn store_error(&self, what: &str) -> Error {
        Error::Credentials(format!("{} {what}", self.subject))
    }

    fn remove_unlocked(&self) -> Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(self.store_error("cannot be removed")),
        }
    }

    fn load(&self) -> Result<BTreeMap<String, String>> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|_| self.store_error("does not read"))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(_) => Err(self.store_error("cannot be read")),
        }
    }

    fn save(&self, all: &BTreeMap<String, String>) -> Result<()> {
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        create_private_dir(parent, self.subject)?;
        let bytes = serde_json::to_vec(all).map_err(|_| self.store_error("cannot be written"))?;
        crate::platform::atomic_write_with(&self.path, parent, |file| {
            use std::io::Write;
            file.write_all(&bytes)?;
            Ok(())
        })
        .map_err(|_| self.store_error("cannot be written"))
    }

    fn write_or_clear(&self, all: &BTreeMap<String, String>) -> Result<()> {
        if self.remove_when_empty && all.is_empty() {
            self.remove_unlocked()
        } else {
            self.save(all)
        }
    }
}

/// Ensure `dir` exists, creating missing directories with mode `0700` on Unix.
fn create_private_dir(dir: &Path, subject: &str) -> Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let err = || Error::Credentials(format!("{subject} folder cannot be made"));
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|_| err())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|_| err())?;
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
        self.write_or_clear(&all)
    }

    fn kind(&self) -> &'static str {
        self.kind
    }
}

/// Two-tier credential store that reads [`FileStore`] first and transparently migrates any
/// legacy secret found in `keychain` into the private file on first access (`#431`).
///
/// Writes go exclusively to [`FileStore`]; deletes clear both stores (ignoring keychain cleanup
/// errors once the authoritative file entry is gone).
pub struct MigratingStore<K: CredentialStore> {
    file: FileStore,
    keychain: K,
}

impl<K: CredentialStore> MigratingStore<K> {
    /// Layer `file` in front of `keychain` (OS login keychain in production, `MemoryStore` in tests).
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
