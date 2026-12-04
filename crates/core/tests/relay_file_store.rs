//! The save-sync login file and the one-time move out of the keychain (#431). Temp dirs only,
//! and `MemoryStore` in place of the real keychain.
#![cfg(feature = "relay")]

use acnh_core::relay::file_store::{FileStore, MigratingStore};
use save_relay::creds::{CredentialStore, MemoryStore, Secret};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn path(dir: &Path) -> PathBuf {
    dir.join("save-sync-login.json")
}

fn secret(value: &str) -> Secret {
    Secret::new(value)
}

fn text(store: &FileStore, account: &str) -> Option<String> {
    store
        .get(account)
        .unwrap()
        .map(|secret| secret.expose().to_owned())
}

#[test]
fn set_then_get_two_accounts_and_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(path(dir.path()));
    store.set("me@cloud.test", &secret("one")).unwrap();
    store.set("you@cloud.test", &secret("two")).unwrap();
    assert_eq!(text(&store, "me@cloud.test").as_deref(), Some("one"));
    assert_eq!(text(&store, "you@cloud.test").as_deref(), Some("two"));
    store.set("me@cloud.test", &secret("one-again")).unwrap();
    assert_eq!(text(&store, "me@cloud.test").as_deref(), Some("one-again"));
    assert_eq!(text(&store, "you@cloud.test").as_deref(), Some("two"));
    assert_eq!(text(&store, "nobody@cloud.test"), None);
}

#[test]
fn delete_one_keeps_the_file_and_deleting_the_last_removes_it() {
    let dir = tempfile::tempdir().unwrap();
    let file = path(dir.path());
    let store = FileStore::new(&file);
    store.set("me@cloud.test", &secret("one")).unwrap();
    store.set("you@cloud.test", &secret("two")).unwrap();
    store.delete("me@cloud.test").unwrap();
    assert!(file.is_file());
    assert_eq!(text(&store, "me@cloud.test"), None);
    assert_eq!(text(&store, "you@cloud.test").as_deref(), Some("two"));
    store.delete("you@cloud.test").unwrap();
    assert!(!file.exists());
}

#[test]
fn deleting_a_missing_account_or_file_is_ok() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(path(dir.path()));
    store.delete("missing@cloud.test").unwrap();
    store.set("me@cloud.test", &secret("one")).unwrap();
    store.delete("missing@cloud.test").unwrap();
    assert_eq!(text(&store, "missing@cloud.test"), None);
}

#[test]
fn get_on_a_missing_file_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(path(dir.path()));
    assert_eq!(text(&store, "me@cloud.test"), None);
    assert!(!path(dir.path()).exists());
}

#[test]
fn a_corrupt_file_errors_without_its_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let file = path(dir.path());
    let corrupt = "this is not json: secret-bytes-9f3a";
    std::fs::write(&file, corrupt).unwrap();
    let store = FileStore::new(&file);
    let error = store.get("me@cloud.test").unwrap_err();
    assert!(!error.to_string().contains("secret-bytes-9f3a"));
    assert!(!format!("{error:?}").contains("secret-bytes-9f3a"));
}

#[cfg(unix)]
#[test]
fn the_file_is_0600_after_set() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let file = path(dir.path());
    let store = FileStore::new(&file);
    store.set("me@cloud.test", &secret("one")).unwrap();
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[cfg(unix)]
#[test]
fn a_looser_file_is_tightened_to_0600_by_set() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let file = path(dir.path());
    std::fs::write(&file, "{}").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let store = FileStore::new(&file);
    store.set("me@cloud.test", &secret("one")).unwrap();
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// `MemoryStore` shared with the test after it moves into the `MigratingStore`.
#[derive(Clone)]
struct Shared(Arc<MemoryStore>);

impl CredentialStore for Shared {
    fn get(&self, account: &str) -> save_relay::Result<Option<Secret>> {
        self.0.get(account)
    }
    fn set(&self, account: &str, secret: &Secret) -> save_relay::Result<()> {
        self.0.set(account, secret)
    }
    fn delete(&self, account: &str) -> save_relay::Result<()> {
        self.0.delete(account)
    }
    fn kind(&self) -> &'static str {
        self.0.kind()
    }
}

#[test]
fn a_value_only_in_the_keychain_moves_to_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let keychain = Arc::new(MemoryStore::new());
    keychain
        .set("me@cloud.test", &secret("from-keychain"))
        .unwrap();
    let store = MigratingStore::new(FileStore::new(path(dir.path())), Shared(keychain.clone()));
    let got = store.get("me@cloud.test").unwrap().unwrap();
    assert_eq!(got.expose(), "from-keychain");
    assert_eq!(
        text(&FileStore::new(path(dir.path())), "me@cloud.test").as_deref(),
        Some("from-keychain")
    );
    assert!(keychain.get("me@cloud.test").unwrap().is_none());
}

#[derive(Clone, Default)]
struct CountingStore {
    gets: Arc<AtomicUsize>,
    sets: Arc<AtomicUsize>,
    deletes: Arc<AtomicUsize>,
}

impl CredentialStore for CountingStore {
    fn get(&self, _account: &str) -> save_relay::Result<Option<Secret>> {
        self.gets.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }
    fn set(&self, _account: &str, _secret: &Secret) -> save_relay::Result<()> {
        self.sets.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn delete(&self, _account: &str) -> save_relay::Result<()> {
        self.deletes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn kind(&self) -> &'static str {
        "counting"
    }
}

#[test]
fn a_value_in_the_file_is_returned_without_touching_the_keychain() {
    let dir = tempfile::tempdir().unwrap();
    FileStore::new(path(dir.path()))
        .set("me@cloud.test", &secret("from-file"))
        .unwrap();
    let counting = CountingStore::default();
    let seen = counting.clone();
    let store = MigratingStore::new(FileStore::new(path(dir.path())), counting);
    let got = store.get("me@cloud.test").unwrap().unwrap();
    assert_eq!(got.expose(), "from-file");
    assert_eq!(seen.gets.load(Ordering::SeqCst), 0);
    assert_eq!(seen.sets.load(Ordering::SeqCst), 0);
    assert_eq!(seen.deletes.load(Ordering::SeqCst), 0);
}

#[test]
fn migrating_delete_removes_both_copies() {
    let dir = tempfile::tempdir().unwrap();
    let file = FileStore::new(path(dir.path()));
    file.set("me@cloud.test", &secret("file-copy")).unwrap();
    let keychain = Arc::new(MemoryStore::new());
    keychain
        .set("me@cloud.test", &secret("keychain-copy"))
        .unwrap();
    let store = MigratingStore::new(file, Shared(keychain.clone()));
    store.delete("me@cloud.test").unwrap();
    assert_eq!(
        text(&FileStore::new(path(dir.path())), "me@cloud.test"),
        None
    );
    assert!(keychain.get("me@cloud.test").unwrap().is_none());
}

#[cfg(target_os = "macos")]
#[test]
fn the_chooser_uses_the_file_on_macos() {
    let dir = tempfile::tempdir().unwrap();
    let dirs = acnh_core::platform::AppDirs {
        config: dir.path().join("config"),
        data: dir.path().join("data"),
    };
    let creds = acnh_core::relay::system_credentials(&dirs);
    assert_eq!(creds.kind(), "file");
}
